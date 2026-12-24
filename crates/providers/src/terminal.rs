//! Hidden terminal input for login commands.

use std::io::{self, ErrorKind, Read, Write};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, retry_on_intr};
use rustix::termios::{
    LocalModes, OptionalActions, QueueSelector, SpecialCodeIndex, Termios, tcflush, tcgetattr,
    tcsetattr,
};

use crate::LoginError;

fn terminal_error() -> LoginError {
    LoginError::Failed("cannot read a single hidden line from the terminal".into())
}

/// Makes a read return once `min` bytes arrived, or after `time` tenths of a second without any.
fn set_read(mode: &mut Termios, min: u8, time: u8) -> Result<(), LoginError> {
    mode.special_codes[SpecialCodeIndex::VMIN] = min;
    mode.special_codes[SpecialCodeIndex::VTIME] = time;
    tcsetattr(io::stdin(), OptionalActions::Now, mode).map_err(|_| terminal_error())
}

/// Throws input away until none arrives for a tenth of a second. A terminal queues only about a
/// kilobyte, so the end of a long paste keeps arriving after a single flush.
fn discard_input() {
    let stdin = io::stdin();
    let quiet = Timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    while retry_on_intr(|| tcflush(&stdin, QueueSelector::IFlush)).is_ok() {
        let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
        match poll(&mut fds, Some(&quiet)) {
            // Anything besides `IN` means the terminal is gone.
            Ok(1..) if fds[0].revents() == PollFlags::IN => {}
            Err(Errno::INTR) => {}
            _ => return,
        }
    }
}

struct Restore(Termios);

impl Drop for Restore {
    fn drop(&mut self) {
        // Whatever failed, echo comes back only once the paste has stopped arriving.
        discard_input();
        if retry_on_intr(|| tcsetattr(io::stdin(), OptionalActions::Flush, &self.0)).is_err() {
            eprintln!("terminal restore failed; run `stty sane`");
        }
        eprintln!();
    }
}

/// Shows `prompt` and reads one pasted line without echoing it.
pub(crate) fn hidden_line(prompt: &str) -> Result<String, LoginError> {
    let mut mode = tcgetattr(io::stdin()).map_err(|_| terminal_error())?;
    let _restore = Restore(mode.clone());
    // Read control bytes directly so Ctrl-C also unwinds through Restore. Avoid
    // canonical-mode truncation of long lines on macOS.
    mode.local_modes
        .remove(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG | LocalModes::IEXTEN);
    set_read(&mut mode, 1, 0)?;
    eprint!("{prompt}");
    io::stderr().flush().map_err(|_| terminal_error())?;
    let mut input = io::stdin().lock();
    let line = read_line(&mut input);
    // Drain what is left of the paste while echo is still off, above all when the line was
    // refused: it may be a secret, and the shell would show it, run it and keep it in its history.
    set_read(&mut mode, 0, 1)?;
    let mut buffer = [0; 4096];
    let mut extra = false;
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => extra = true,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return Err(terminal_error()),
        }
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
