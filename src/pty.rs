use std::env;
use std::ffi::CString;
use std::fs::{self, File};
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
        let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        Self::spawn_program(&shell, &[], cols, rows)
    }

    /// Spawns a specific program and arguments attached to a new pseudo-terminal.
    pub fn spawn_program(
        program: &str,
        extra_args: &[&str],
        cols: u16,
        rows: u16,
    ) -> io::Result<(Self, OwnedFd)> {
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

                libc::signal(libc::SIGINT, libc::SIG_DFL);
                libc::signal(libc::SIGQUIT, libc::SIG_DFL);
                libc::signal(libc::SIGTSTP, libc::SIG_DFL);
                libc::signal(libc::SIGCHLD, libc::SIG_DFL);
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);

                env::set_var("TERM", "xterm-256color");
                env::set_var("COLORTERM", "truecolor");
            }

            let prog_c =
                CString::new(program).unwrap_or_else(|_| CString::new("/bin/sh").unwrap());
            let arg_cstrings: Vec<CString> = extra_args
                .iter()
                .filter_map(|a| CString::new(*a).ok())
                .collect();
            let mut argv: Vec<*const libc::c_char> = Vec::with_capacity(2 + arg_cstrings.len());
            argv.push(prog_c.as_ptr());
            for arg in &arg_cstrings {
                argv.push(arg.as_ptr());
            }
            argv.push(ptr::null());

            unsafe {
                libc::execvp(prog_c.as_ptr(), argv.as_ptr());
                libc::_exit(1);
            }
        }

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

    pub fn read(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        match (&self.master).read(buf) {
            Ok(0) => Ok(None),
            Ok(n) => Ok(Some(n)),
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(None),
            Err(e) => Err(e),
        }
    }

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

    pub fn foreground_command(&self) -> Option<String> {
        let fg_pgrp = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        if fg_pgrp <= 0 || fg_pgrp == self.child_pid {
            return None;
        }

        if let Ok(comm) = fs::read_to_string(format!("/proc/{fg_pgrp}/comm")) {
            let trimmed = comm.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }

        find_process_in_pgrp(fg_pgrp)
    }
}

fn find_process_in_pgrp(target_pgrp: libc::pid_t) -> Option<String> {
    let entries = fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid_str}/stat")) else {
            continue;
        };
        let Some(close_paren) = stat.rfind(')') else {
            continue;
        };
        let open_paren = stat.find('(')?;
        let after = stat.get(close_paren + 2..)?;
        let mut fields = after.split_whitespace();
        let _state = fields.next()?;
        let _ppid = fields.next()?;
        let pgrp: libc::pid_t = fields.next()?.parse().ok()?;
        if pgrp == target_pgrp {
            let comm = &stat[open_paren + 1..close_paren];
            if !comm.is_empty() {
                return Some(comm.to_string());
            }
        }
    }
    None
}

impl Drop for Pty {
    fn drop(&mut self) {
        unsafe {
            libc::kill(self.child_pid, libc::SIGHUP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn detects_foreground_job_and_returns_to_idle() {
        let (pty, _poll_fd) =
            Pty::spawn_program("/bin/sh", &["-i", "-m"], 80, 24).expect("spawn pty");
        let mut drain = [0u8; 1024];

        thread::sleep(Duration::from_millis(100));
        let _ = pty.read(&mut drain);
        assert_eq!(pty.foreground_command(), None);

        pty.write_all(b"sleep 0.35\n");
        thread::sleep(Duration::from_millis(120));
        let _ = pty.read(&mut drain);
        assert_eq!(pty.foreground_command().as_deref(), Some("sleep"));

        thread::sleep(Duration::from_millis(320));
        let _ = pty.read(&mut drain);
        assert_eq!(pty.foreground_command(), None);
    }
}
