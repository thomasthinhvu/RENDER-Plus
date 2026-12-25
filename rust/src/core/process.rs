//! Silent subprocess builder: on Windows every child gets `CREATE_NO_WINDOW` so no console flashes.
use std::ffi::OsStr;
use std::process::{Command, Stdio};

/// `CREATE_NO_WINDOW` process creation flag (Windows).
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Build a `Command` that never opens a console window and has piped stdio.
pub fn silent<S: AsRef<OsStr>>(program: S) -> Command {
    let mut cmd = Command::new(program);
    apply_silent(&mut cmd);
    cmd
}

/// Apply the no-window flag to an existing command.
pub fn apply_silent(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = &cmd;
    }
}

/// Run a short command silently and return its trimmed stdout (None on failure).
pub fn run_text<S: AsRef<OsStr>>(program: S, args: &[&str]) -> Option<String> {
    let out = silent(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_value_is_win32_constant() {
        assert_eq!(CREATE_NO_WINDOW, 134_217_728);
    }

    #[test]
    fn missing_program_returns_none() {
        assert!(run_text("definitely-not-a-real-binary-xyz", &[]).is_none());
    }
}
