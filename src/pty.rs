use std::env;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;

/// Manages the pseudo-terminal (PTY) master file descriptor and child shell process.
pub struct Pty {
    master: File,
    child_pid: libc::pid_t,
}

impl Pty {
    /// Spawns `$SHELL` (or `/bin/sh`) attached to a new pseudo-terminal.
    pub fn spawn(cols: u16, rows: u16) -> io::Result<(Self, OwnedFd)> {
        let winsize = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        let mut master_raw: libc::c_int = -1;
        let mut slave_raw: libc::c_int = -1;

        let rc = unsafe {
            libc::openpty(
                &mut master_raw,
                &mut slave_raw,
                ptr::null_mut(),
                ptr::null_mut(),
                &winsize,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                libc::close(master_raw);
                libc::close(slave_raw);
            }
            return Err(err);
        }

        if pid == 0 {
            // Child process: detach session, make slave PTY the controlling terminal, and exec shell.
            unsafe {
                libc::close(master_raw);
                libc::setsid();
                libc::ioctl(slave_raw, libc::TIOCSCTTY, 0);

                libc::dup2(slave_raw, libc::STDIN_FILENO);
                libc::dup2(slave_raw, libc::STDOUT_FILENO);
                libc::dup2(slave_raw, libc::STDERR_FILENO);
                if slave_raw > libc::STDERR_FILENO {
                    libc::close(slave_raw);
                }

                // Restore default signal dispositions for the interactive shell.
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                libc::signal(libc::SIGQUIT, libc::SIG_DFL);
                libc::signal(libc::SIGTSTP, libc::SIG_DFL);
                libc::signal(libc::SIGCHLD, libc::SIG_DFL);
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            }

            // Advertise standard 256-color + truecolor capabilities.
            unsafe {
                env::set_var("TERM", "xterm-256color");
                env::set_var("COLORTERM", "truecolor");
            }

            let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
            let shell_c = CString::new(shell).unwrap_or_else(|_| CString::new("/bin/sh").unwrap());
            let args = [shell_c.as_ptr(), ptr::null()];

            unsafe {
                libc::execvp(shell_c.as_ptr(), args.as_ptr());
                libc::_exit(1);
            }
        }

        // Parent process: close slave side and configure master FD as non-blocking + cloexec.
        unsafe {
            libc::close(slave_raw);

            let fd_flags = libc::fcntl(master_raw, libc::F_GETFD);
            if fd_flags >= 0 {
                libc::fcntl(master_raw, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
            }

            let status_flags = libc::fcntl(master_raw, libc::F_GETFL);
            if status_flags >= 0 {
                libc::fcntl(master_raw, libc::F_SETFL, status_flags | libc::O_NONBLOCK);
            }
        }

        let master_fd = unsafe { OwnedFd::from_raw_fd(master_raw) };
        let poll_fd = master_fd.try_clone()?;

        Ok((
            Self {
                master: File::from(master_fd),
                child_pid: pid,
            },
            poll_fd,
        ))
    }

    /// Reads available bytes from the PTY master without blocking.
    /// Returns `Ok(None)` when the shell process closes the PTY (`EOF` or Linux `EIO`).
    pub fn read(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        match (&self.master).read(buf) {
            Ok(0) => Ok(None),
            Ok(n) => Ok(Some(n)),
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Writes user input or terminal status replies to the shell.
    pub fn write_all(&self, mut data: &[u8]) {
        while !data.is_empty() {
            match (&self.master).write(data) {
                Ok(0) => break,
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    /// Notifies the kernel & child shell (`SIGWINCH`) of the new terminal grid dimensions.
    pub fn resize(&self, cols: u16, rows: u16, width_px: u16, height_px: u16) {
        let winsize = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: width_px,
            ws_ypixel: height_px,
        };
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &winsize);
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        unsafe {
            libc::kill(self.child_pid, libc::SIGHUP);
        }
    }
}
