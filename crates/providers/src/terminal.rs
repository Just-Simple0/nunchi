//! Hidden terminal input for login commands.

use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use rustix::io::{ioctl_fionread, retry_on_intr};
use rustix::termios::{
    LocalModes, OptionalActions, QueueSelector, SpecialCodeIndex, Termios, tcflush, tcgetattr,
    tcsetattr,
};

use crate::LoginError;

fn terminal_error() -> LoginError {
    LoginError::Failed("cannot read a single hidden line from the terminal".into())
}

/// Whether input is waiting after a tenth of a second. An error means the terminal is gone.
/// This does not use `poll`: on macOS it reports `/dev/tty` as invalid at once.
fn more_arrives(terminal: BorrowedFd) -> bool {
    std::thread::sleep(Duration::from_millis(100));
    ioctl_fionread(terminal).is_ok_and(|waiting| waiting > 0)
}

#[derive(Clone, Copy)]
struct Terminal<'a> {
    fd: BorrowedFd<'a>,
    /// Gives a paste time to go on, then tells whether it did.
    more: &'a dyn Fn() -> bool,
}

impl Terminal<'_> {
    /// Makes a read return once `min` bytes arrived, or after `time` tenths of a second without any.
    fn set_read(self, mode: &mut Termios, min: u8, time: u8) -> Result<(), LoginError> {
        mode.special_codes[SpecialCodeIndex::VMIN] = min;
        mode.special_codes[SpecialCodeIndex::VTIME] = time;
        tcsetattr(self.fd, OptionalActions::Now, mode).map_err(|_| terminal_error())
    }

    /// Throws input away until no more arrives. A terminal queues only about a kilobyte, so the
    /// end of a long paste keeps arriving after a single flush.
    fn discard_input(self) {
        while retry_on_intr(|| tcflush(self.fd, QueueSelector::IFlush)).is_ok() && (self.more)() {}
    }

    /// Reads one pasted line from `input`, which reads this terminal, without echoing it.
    fn read_hidden(self, input: &mut impl Read, prompt: &str) -> Result<String, LoginError> {
        let mut mode = tcgetattr(self.fd).map_err(|_| terminal_error())?;
        let _restore = Restore(self, mode.clone());
        // Read control bytes directly so Ctrl-C also unwinds through Restore. Avoid
        // canonical-mode truncation of long lines on macOS.
        mode.local_modes
            .remove(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG | LocalModes::IEXTEN);
        self.set_read(&mut mode, 1, 0)?;
        eprint!("{prompt}");
        io::stderr().flush().map_err(|_| terminal_error())?;
        let line = read_line(input);
        // Drain what is left of the paste while echo is still off, above all when the line was
        // refused: it may be a secret, and the shell would show it, run it and keep it in its history.
        self.set_read(&mut mode, 0, 1)?;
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
}

struct Restore<'a>(Terminal<'a>, Termios);

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let Self(terminal, mode) = self;
        // Whatever failed, echo comes back only once the paste has stopped arriving.
        terminal.discard_input();
        if retry_on_intr(|| tcsetattr(terminal.fd, OptionalActions::Flush, mode)).is_err() {
            eprintln!("terminal restore failed; run `stty sane`");
        }
        eprintln!();
    }
}

/// Shows `prompt` and reads one pasted line without echoing it.
pub(crate) fn hidden_line(prompt: &str) -> Result<String, LoginError> {
    let stdin = io::stdin();
    let terminal = Terminal {
        fd: stdin.as_fd(),
        more: &|| more_arrives(stdin.as_fd()),
    };
    terminal.read_hidden(&mut stdin.lock(), prompt)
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
mod tests;
