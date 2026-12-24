//! Hidden terminal input for login commands.

use std::io::{self, Read, Write};
use std::process::{Command, Stdio};

use crate::LoginError;

fn terminal_error() -> LoginError {
    LoginError::Failed("cannot read a single hidden line from the terminal".into())
}

fn stty(args: &[&str]) -> Result<String, LoginError> {
    let output = Command::new("/bin/stty")
        .args(args)
        .stdin(Stdio::inherit())
        .output()
        .map_err(|_| terminal_error())?;
    if !output.status.success() {
        return Err(terminal_error());
    }
    String::from_utf8(output.stdout).map_err(|_| terminal_error())
}

struct Restore(String);

impl Drop for Restore {
    fn drop(&mut self) {
        if stty(&[self.0.trim()]).is_err() {
            eprintln!("terminal restore failed; run `stty sane`");
        }
        eprintln!();
    }
}

/// Shows `prompt` and reads one pasted line without echoing it.
pub(crate) fn hidden_line(prompt: &str) -> Result<String, LoginError> {
    let _restore = Restore(stty(&["-g"])?);
    // Read control bytes directly so Ctrl-C also unwinds through Restore. Avoid
    // canonical-mode truncation of long lines on macOS.
    stty(&[
        "-echo", "-icanon", "-isig", "-iexten", "min", "1", "time", "0",
    ])?;
    eprint!("{prompt}");
    io::stderr().flush().map_err(|_| terminal_error())?;
    let mut line = Vec::new();
    let mut buffer = [0; 4096];
    let mut input = io::stdin().lock();
    loop {
        let n = input.read(&mut buffer).map_err(|_| terminal_error())?;
        if n == 0 || line.len() + n > 65536 {
            return Err(terminal_error());
        }
        line.extend_from_slice(&buffer[..n]);
        if buffer[..n].contains(&b'\n') {
            // Drain a multi-line paste while echo is still off. Never leave a
            // second line queued for the shell when the login command returns.
            stty(&["min", "0", "time", "1"])?;
            let mut extra = false;
            while input.read(&mut buffer).map_err(|_| terminal_error())? != 0 {
                extra = true;
            }
            if extra || line.last() != Some(&b'\n') {
                return Err(terminal_error());
            }
            line.pop();
            if line.iter().any(u8::is_ascii_control) {
                return Err(terminal_error());
            }
            return String::from_utf8(line).map_err(|_| terminal_error());
        }
        if buffer[..n].iter().any(u8::is_ascii_control) {
            return Err(terminal_error());
        }
    }
}
