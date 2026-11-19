use std::env;
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::ptr;

/// Manages the pseudo-terminal (PTY) master file descriptor and child shell process.
pub struct Pty {
    master: File,
    child_pid: libc::pid_t,
    home_dir: Option<String>,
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
        // Prepare all CStrings and environment arrays BEFORE fork() so the child
        // performs zero heap allocations and never mutates global `environ`.
        let prog_c = CString::new(program).unwrap_or_else(|_| c"/bin/sh".to_owned());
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

        let env_cstrings = build_child_env();
        let mut envp: Vec<*const libc::c_char> = Vec::with_capacity(env_cstrings.len() + 1);
        for entry in &env_cstrings {
            envp.push(entry.as_ptr());
        }
        envp.push(ptr::null());

        let winsize = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        let mut master_raw: libc::c_int = -1;
        let mut slave_raw: libc::c_int = -1;

        // SAFETY: `master_raw`, `slave_raw`, and `winsize` are valid stack pointers;
        // `name` and `termp` may be null per POSIX `openpty(3)`.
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

        // SAFETY: Process is single-threaded at PTY spawn time, and the child branch
        // invokes only async-signal-safe syscalls before `execvpe` / `_exit`.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let err = io::Error::last_os_error();
            // SAFETY: Both descriptors were just created by `openpty` above.
            unsafe {
                libc::close(master_raw);
                libc::close(slave_raw);
            }
            return Err(err);
        }

        if pid == 0 {
            // SAFETY: Child process executes strictly async-signal-safe POSIX/Linux calls
            // using pre-allocated `prog_c`, `argv`, and `envp` pointers.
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

                // Close all inherited descriptors >= 3 (Wayland socket, epoll, etc.).
                let first_fd: libc::c_uint = 3;
                let flags: libc::c_uint = 0;
                let _ = libc::syscall(
                    libc::SYS_close_range,
                    first_fd,
                    libc::c_uint::MAX,
                    flags,
                );

                libc::signal(libc::SIGINT, libc::SIG_DFL);
                libc::signal(libc::SIGQUIT, libc::SIG_DFL);
                libc::signal(libc::SIGTSTP, libc::SIG_DFL);
                libc::signal(libc::SIGCHLD, libc::SIG_DFL);
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);

                libc::execvpe(prog_c.as_ptr(), argv.as_ptr(), envp.as_ptr());
                libc::_exit(1);
            }
        }

        // SAFETY: Parent closes unused `slave_raw` and configures `master_raw` flags before
        // transferring sole ownership of `master_raw` into `OwnedFd`.
        let master_fd = unsafe {
            libc::close(slave_raw);

            let fd_flags = libc::fcntl(master_raw, libc::F_GETFD);
            if fd_flags >= 0 {
                libc::fcntl(master_raw, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
            }

            let status_flags = libc::fcntl(master_raw, libc::F_GETFL);
            if status_flags >= 0 {
                libc::fcntl(master_raw, libc::F_SETFL, status_flags | libc::O_NONBLOCK);
            }

            OwnedFd::from_raw_fd(master_raw)
        };

        let poll_fd = master_fd.try_clone()?;
        let home_dir = env::var("HOME")
            .ok()
            .map(|h| h.trim_end_matches('/').to_string())
            .filter(|h| !h.is_empty());

        Ok((
            Self {
                master: File::from(master_fd),
                child_pid: pid,
                home_dir,
            },
            poll_fd,
        ))
    }

    /// Reads available bytes from the PTY master without blocking.
    /// Returns `Ok(None)` when the shell closes the PTY (`EOF` or Linux `EIO`).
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
        // SAFETY: `self.master` is a valid open PTY master FD and `winsize` is initialized.
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &winsize);
        }
    }

    /// Captures both the active foreground command (if any) and sanitized working directory
    /// using a single `tcgetpgrp` syscall and session-verified `/proc` reads.
    pub fn foreground_snapshot(&self) -> (Option<String>, Option<String>) {
        // SAFETY: `tcgetpgrp` reads the foreground process group ID of our valid PTY master FD.
        let fg_pgrp = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };

        let (cmd, cwd_pid) = if fg_pgrp > 0 && fg_pgrp != self.child_pid {
            if let Some(comm) = read_session_comm(fg_pgrp, self.child_pid) {
                (Some(comm), fg_pgrp)
            } else if let Some((pid, comm)) = find_process_in_pgrp(fg_pgrp, self.child_pid) {
                (Some(comm), pid)
            } else {
                (None, self.child_pid)
            }
        } else {
            (None, self.child_pid)
        };

        let cwd = self.read_display_cwd(cwd_pid).or_else(|| {
            if cwd_pid != self.child_pid {
                self.read_display_cwd(self.child_pid)
            } else {
                None
            }
        });

        (cmd, cwd)
    }

    /// Returns the sanitized working directory of the foreground process (or login shell),
    /// with `$HOME` shortened to `~`.
    pub fn working_directory(&self) -> Option<String> {
        self.foreground_snapshot().1
    }

    #[cfg(test)]
    pub fn foreground_command(&self) -> Option<String> {
        self.foreground_snapshot().0
    }

    fn read_display_cwd(&self, pid: libc::pid_t) -> Option<String> {
        let path = fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        let raw = path.to_string_lossy();
        let formatted = format_display_cwd(&raw, self.home_dir.as_deref());
        if formatted.is_empty() {
            None
        } else {
            Some(formatted)
        }
    }
}

/// Replaces a matching `$HOME` directory prefix with `~` and strips control/Bidi characters.
pub fn format_display_cwd(raw_path: &str, home_dir: Option<&str>) -> String {
    const MAX_PATH_CHARS: usize = 256;
    let trimmed = raw_path.trim();
    let (prefix_tilde, rest) = match home_dir {
        Some(home) if trimmed == home => (true, ""),
        Some(home) => match trimmed.strip_prefix(home) {
            Some(tail) if tail.starts_with('/') => (true, tail),
            _ => (false, trimmed),
        },
        None => (false, trimmed),
    };

    let mut out = String::with_capacity((usize::from(prefix_tilde) + rest.len()).min(MAX_PATH_CHARS));
    let mut count = 0usize;
    if prefix_tilde {
        out.push('~');
        count += 1;
    }
    for c in rest.chars() {
        if count >= MAX_PATH_CHARS {
            break;
        }
        if !c.is_control() && !is_bidi_override(c) {
            out.push(c);
            count += 1;
        }
    }
    out
}

/// Sanitizes untrusted process or terminal labels by stripping control & Unicode Bidi characters.
pub fn sanitize_label(raw: &str) -> String {
    const MAX_LABEL_CHARS: usize = 64;
    raw.trim()
        .chars()
        .filter(|&c| !c.is_control() && !is_bidi_override(c))
        .take(MAX_LABEL_CHARS)
        .collect()
}

const fn is_bidi_override(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
    )
}

fn build_child_env() -> Vec<CString> {
    let mut vars: Vec<CString> = Vec::new();
    for (k, v) in env::vars_os() {
        if k == OsStr::new("TERM") || k == OsStr::new("COLORTERM") {
            continue;
        }
        let mut buf = Vec::with_capacity(k.len() + 1 + v.len());
        buf.extend_from_slice(k.as_bytes());
        buf.push(b'=');
        buf.extend_from_slice(v.as_bytes());
        if let Ok(cs) = CString::new(buf) {
            vars.push(cs);
        }
    }
    vars.push(c"TERM=xterm-256color".to_owned());
    vars.push(c"COLORTERM=truecolor".to_owned());
    vars
}

/// Parses `/proc/<pid>/stat` (`pid (comm) state ppid pgrp session ...`) safely even when
/// `comm` contains spaces or nested parentheses.
fn parse_proc_stat(stat: &str) -> Option<(&str, libc::pid_t, libc::pid_t)> {
    let open_paren = stat.find('(')?;
    let close_paren = stat.rfind(')')?;
    if close_paren <= open_paren {
        return None;
    }
    let comm = &stat[open_paren + 1..close_paren];
    let after = stat.get(close_paren + 2..)?;
    let mut fields = after.split_whitespace();
    let _state = fields.next()?;
    let _ppid = fields.next()?;
    let pgrp: libc::pid_t = fields.next()?.parse().ok()?;
    let sid: libc::pid_t = fields.next()?.parse().ok()?;
    Some((comm, pgrp, sid))
}

/// Reads `comm` for `pid` only if it belongs to `expected_sid` (prevents PID-reuse spoofing).
fn read_session_comm(pid: libc::pid_t, expected_sid: libc::pid_t) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (comm, _pgrp, sid) = parse_proc_stat(&stat)?;
    if sid != expected_sid {
        return None;
    }
    let clean = sanitize_label(comm);
    if clean.is_empty() { None } else { Some(clean) }
}

fn find_process_in_pgrp(
    target_pgrp: libc::pid_t,
    session_id: libc::pid_t,
) -> Option<(libc::pid_t, String)> {
    let entries = fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<libc::pid_t>() else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid_str}/stat")) else {
            continue;
        };
        let Some((comm, pgrp, sid)) = parse_proc_stat(&stat) else {
            continue;
        };
        if pgrp == target_pgrp && sid == session_id {
            let clean = sanitize_label(comm);
            if !clean.is_empty() {
                return Some((pid, clean));
            }
        }
    }
    None
}

impl Drop for Pty {
    fn drop(&mut self) {
        // SAFETY: `waitpid` with `WNOHANG` checks whether our direct child `self.child_pid`
        // is still un-reaped before delivering `SIGHUP`, preventing PID-reuse races.
        unsafe {
            let mut status: libc::c_int = 0;
            let waited = libc::waitpid(self.child_pid, &mut status, libc::WNOHANG);
            if waited == 0 {
                libc::kill(self.child_pid, libc::SIGHUP);
                let _ = libc::waitpid(self.child_pid, &mut status, libc::WNOHANG);
            }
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

    #[test]
    fn strips_control_and_bidi_override_characters() {
        let spoofed = " \x1b]0;evil\x07\u{202E}mivn\r\n ";
        assert_eq!(sanitize_label(spoofed), "]0;evilmivn");
    }

    #[test]
    fn formats_cwd_with_tilde_and_boundary_safety() {
        assert_eq!(format_display_cwd("/home/ungaro", Some("/home/ungaro")), "~");
        assert_eq!(
            format_display_cwd("/home/ungaro/Projects/niri-term", Some("/home/ungaro")),
            "~/Projects/niri-term"
        );
        // Must not strip prefix when directory name merely starts with home string.
        assert_eq!(
            format_display_cwd("/home/ungaro2/work", Some("/home/ungaro")),
            "/home/ungaro2/work"
        );
    }

    #[test]
    fn tracks_shell_working_directory_changes() {
        let (pty, _poll_fd) =
            Pty::spawn_program("/bin/sh", &["-i", "-m"], 80, 24).expect("spawn pty");
        let mut drain = [0u8; 1024];

        thread::sleep(Duration::from_millis(80));
        let _ = pty.read(&mut drain);
        pty.write_all(b"cd /tmp\n");
        thread::sleep(Duration::from_millis(100));
        let _ = pty.read(&mut drain);

        assert_eq!(pty.working_directory().as_deref(), Some("/tmp"));
    }

    #[test]
    fn parses_proc_stat_with_spaces_and_parentheses() {
        let stat = "1234 (Web (Content)) S 1000 1234 999 0 -1";
        assert_eq!(parse_proc_stat(stat), Some(("Web (Content)", 1234, 999)));
        assert_eq!(parse_proc_stat("malformed"), None);
    }
}
