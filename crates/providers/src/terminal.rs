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
    let mut input = io::stdin().lock();
    let line = read_line(&mut input);
    // Drain what is left of the paste while echo is still off, above all when the line was
    // refused: it may be a secret, and the shell would show it, run it and keep it in its history.
    stty(&["min", "0", "time", "1"])?;
    let mut buffer = [0; 4096];
    let mut extra = false;
    while input.read(&mut buffer).map_err(|_| terminal_error())? != 0 {
        extra = true;
    }
    let line = line?;
    if extra {
        return Err(terminal_error());
    }
    String::from_utf8(line).map_err(|_| terminal_error())
}

/// Reads up to a newline that must end what was read, and refuses any other control byte.
fn read_line(input: &mut impl Read) -> Result<Vec<u8>, LoginError> {
    let mut line = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let n = input.read(&mut buffer).map_err(|_| terminal_error())?;
        if n == 0 || line.len() + n > 65536 {
            return Err(terminal_error());
        }
        let (text, ended) = match buffer[..n].strip_suffix(b"\n") {
            Some(text) => (text, true),
            None => (&buffer[..n], false),
        };
        if text.iter().any(u8::is_ascii_control) {
            return Err(terminal_error());
        }
        line.extend_from_slice(text);
        if ended {
            return Ok(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_plain_line_is_read() {
        // `chain` hands the two parts over in separate reads, as a long paste arrives.
        let read = |first: &[u8], rest: &[u8]| read_line(&mut first.chain(rest)).ok();
        let long = [b'x'; 9000];
        assert_eq!(read(b"ab", b"cd\n").unwrap(), b"abcd");
        assert_eq!(read(&long, b"\n").unwrap(), long);
        for (first, rest) in [
            (&b"a\tb"[..], &b"c\n"[..]),
            (b"a\nb\n", b""),
            (b"\x03ab\n", b""),
            (b"ab", b""),
            (&[b'x'; 70_000], b"\n"),
        ] {
            assert_eq!(read(first, rest), None);
        }
    }
}
