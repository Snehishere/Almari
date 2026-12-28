//! Safe subprocess execution.
//!
//! Every external command is executed directly (never through a shell), with a
//! strict timeout and a stable `C` locale so output parsers are deterministic.
//! The [`CommandRunner`] trait allows unit tests to inject fixture output.

use std::env;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

/// Default timeout for discovery commands (package manager queries, etc.).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout for uninstall operations, which can legitimately take minutes.
pub const UNINSTALL_TIMEOUT: Duration = Duration::from_secs(300);
/// Timeout for uninstall simulation (dry-run) commands.
pub const DRY_RUN_TIMEOUT: Duration = Duration::from_secs(90);

/// Captured output of a finished command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub program: String,
    pub args: Vec<String>,
    /// Exit code, or `None` when terminated by a signal.
    pub exit_code: Option<i32>,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    /// stdout followed by stderr, useful for parser input and previews.
    pub fn combined(&self) -> String {
        let mut out = self.stdout.clone();
        if !self.stderr.trim().is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&self.stderr);
        }
        out
    }

    /// A short human-readable error line for status reports.
    pub fn error_summary(&self) -> String {
        let text = if !self.stderr.trim().is_empty() {
            self.stderr.trim()
        } else {
            self.stdout.trim()
        };
        let first_line = text.lines().next().unwrap_or("command failed");
        if first_line.chars().count() > 180 {
            let truncated: String = first_line.chars().take(177).collect();
            format!("{truncated}...")
        } else {
            first_line.to_string()
        }
    }
}

#[derive(Debug, Error)]
pub enum ExecError {
    #[error("program `{program}` was not found")]
    NotFound { program: String },
    #[error("failed to start `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("`{program}` timed out after {seconds} seconds")]
    Timeout { program: String, seconds: u64 },
    #[error("failed reading output of `{program}`: {message}")]
    Io { program: String, message: String },
}

/// Abstraction over subprocess execution. Tests implement this to return
/// canned fixture output without spawning anything.
pub trait CommandRunner: Send + Sync {
    fn run(&self, argv: &[String], timeout: Duration) -> Result<CommandOutput, ExecError>;
}

/// The production runner backed by `std::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, argv: &[String], timeout: Duration) -> Result<CommandOutput, ExecError> {
        run_system(argv, timeout)
    }
}

/// Build an argv vector from a program and string arguments.
pub fn argv(program: &str, args: &[&str]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 1);
    out.push(program.to_string());
    out.extend(args.iter().map(|s| (*s).to_string()));
    out
}

/// Convenience helper for running `program args...` through a runner.
pub fn run_program(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<CommandOutput, ExecError> {
    runner.run(&argv(program, args), timeout)
}

/// Execute `argv` directly with piped stdout/stderr and a hard timeout.
pub fn run_system(argv: &[String], timeout: Duration) -> Result<CommandOutput, ExecError> {
    let Some((program, args)) = argv.split_first() else {
        return Err(ExecError::NotFound {
            program: String::new(),
        });
    };

    let resolved = resolve_program(program).ok_or_else(|| ExecError::NotFound {
        program: program.clone(),
    })?;

    let mut command = Command::new(&resolved);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Stable output for parsers; package names/summaries are not localized
        // by default, only warnings/headers are.
        .env("LC_ALL", "C")
        .env_remove("LANGUAGE")
        .env("NO_COLOR", "1")
        .env("CLICOLOR", "0");

    let mut child = command.spawn().map_err(|source| ExecError::Spawn {
        program: program.clone(),
        source,
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_reader = thread::spawn(move || read_all(stdout_pipe));
    let stderr_reader = thread::spawn(move || read_all(stderr_pipe));

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().ok();
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                break child.wait().ok();
            }
        }
    };

    let stdout = stdout_reader
        .join()
        .map_err(|_| ExecError::Io {
            program: program.clone(),
            message: "stdout reader thread panicked".to_string(),
        })?
        .map_err(|message| ExecError::Io {
            program: program.clone(),
            message,
        })?;
    let stderr = stderr_reader
        .join()
        .map_err(|_| ExecError::Io {
            program: program.clone(),
            message: "stderr reader thread panicked".to_string(),
        })?
        .map_err(|message| ExecError::Io {
            program: program.clone(),
            message,
        })?;

    if timed_out {
        return Err(ExecError::Timeout {
            program: program.clone(),
            seconds: timeout.as_secs(),
        });
    }

    Ok(CommandOutput {
        program: program.clone(),
        args: args.to_vec(),
        exit_code: status.and_then(|s| s.code()),
        success: status.map(|s| s.success()).unwrap_or(false),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

fn read_all<R: Read>(pipe: Option<R>) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    if let Some(mut reader) = pipe {
        reader
            .read_to_end(&mut buf)
            .map_err(|err| err.to_string())?;
    }
    Ok(buf)
}

/// Resolve a bare command name using `PATH`, or validate a path directly.
pub fn resolve_program(program: &str) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    if program.contains('/') {
        let path = PathBuf::from(program);
        return is_executable_file(&path).then_some(path);
    }
    find_in_path(program)
}

/// Find an executable in `$PATH`.
pub fn find_in_path(program: &str) -> Option<PathBuf> {
    if program.is_empty() || program.contains('/') {
        return resolve_program(program);
    }
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Find an executable in `$PATH`, falling back to explicit paths.
pub fn find_program(program: &str, fallbacks: &[&str]) -> Option<PathBuf> {
    if let Some(found) = find_in_path(program) {
        return Some(found);
    }
    for fallback in fallbacks {
        let path = Path::new(fallback);
        if is_executable_file(path) {
            return Some(path.to_path_buf());
        }
    }
    None
}

pub fn command_exists(program: &str) -> bool {
    find_in_path(program).is_some()
}

/// True for a regular file (after following symlinks) with an execute bit set.
pub fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() && meta.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

/// Format a program path for display without leaking a huge path.
pub fn lossy(path: impl AsRef<OsStr>) -> String {
    Path::new(path.as_ref()).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_command_and_captures_stdout() {
        let out = run_system(&argv("echo", &["hello"]), DEFAULT_TIMEOUT).unwrap();
        assert!(out.success);
        assert_eq!(out.stdout.trim(), "hello");
        assert_eq!(out.exit_code, Some(0));
    }

    #[test]
    fn missing_program_is_not_found() {
        let err = run_system(
            &argv("definitely-not-a-real-program-xyz", &[]),
            DEFAULT_TIMEOUT,
        )
        .unwrap_err();
        assert!(matches!(err, ExecError::NotFound { .. }));
    }

    #[test]
    fn enforces_timeout() {
        let err = run_system(&argv("sh", &["-c", "sleep 5"]), Duration::from_millis(120))
            .unwrap_err();
        assert!(matches!(err, ExecError::Timeout { .. }));
    }

    #[test]
    fn captures_nonzero_exit() {
        let out = run_system(&argv("sh", &["-c", "echo oops >&2; exit 3"]), DEFAULT_TIMEOUT).unwrap();
        assert!(!out.success);
        assert_eq!(out.exit_code, Some(3));
        assert_eq!(out.stderr.trim(), "oops");
    }
}
