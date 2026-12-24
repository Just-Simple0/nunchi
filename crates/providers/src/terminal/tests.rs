//! `hidden_line` on real pseudo-terminals. A paste counts as over when its writer has finished,
//! never because some time went by, so a slow machine cannot fail a correct implementation.

use std::cell::Cell;
use std::ffi::OsStr;
use std::fs::File;
use std::io::PipeReader;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{ioctl_tiocsctty, setsid};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

use super::*;

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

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

/// Opens a terminal: the emulator's side and the program's side.
fn open_terminal() -> (File, File) {
    let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
    let master = openpt(flags).unwrap();
    fcntl_setfd(&master, FdFlags::CLOEXEC).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = File::options()
        .read(true)
        .write(true)
        .custom_flags(i32::try_from(OpenptFlags::NOCTTY.bits()).unwrap())
        .open(OsStr::from_bytes(name.as_bytes()))
        .unwrap();
    (master.into(), slave)
}

/// The terminal settings, without the bit macOS sets for a moment on return to canonical mode.
fn settings(terminal: &File) -> String {
    let mut mode = tcgetattr(terminal).unwrap();
    mode.local_modes.remove(LocalModes::PENDIN);
    format!("{mode:?}")
}

/// Waits until the terminal holds input or the paste is over; tells whether it holds input.
fn arrived(slave: &File, over: &PipeReader) -> bool {
    let limit = Timespec::try_from(LIMIT).unwrap();
    let mut fds = [
        PollFd::new(slave, PollFlags::IN),
        PollFd::new(over, PollFlags::IN),
    ];
    let ready = retry_on_intr(|| poll(&mut fds, Some(&limit))).unwrap();
    assert!(ready > 0, "the paste neither went on nor ended");
    ioctl_fionread(slave).unwrap() > 0
}

/// Reads the terminal while a thread pastes into it from the first read on, when echo is off.
struct Paste<'a> {
    slave: &'a File,
    over: &'a PipeReader,
    writer: Option<Box<dyn FnOnce() + Send>>,
    /// Bytes of the first line still to read. It is handed over alone, without what follows it.
    first_line: usize,
    drain_fails: bool,
}

impl Read for Paste<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Some(writer) = self.writer.take() {
            thread::spawn(writer);
        }
        let draining = tcgetattr(self.slave)?.special_codes[SpecialCodeIndex::VMIN] == 0;
        if draining && self.drain_fails {
            return Err(io::Error::other("injected"));
        }
        let most = match self.first_line {
            0 => buffer.len(),
            left => left.min(buffer.len()),
        };
        let n = self.slave.read(&mut buffer[..most])?;
        self.first_line = self.first_line.saturating_sub(n);
        // The drain gives up after a tenth of a second, so let the writer catch up first.
        arrived(self.slave, self.over);
        Ok(n)
    }
}

/// Pastes `text` at the prompt and returns the line read. Whatever the outcome, nothing may be
/// left unread or echoed, and the terminal must be back in its old mode.
fn paste(text: &[u8], drain_fails: bool) -> Option<String> {
    let (master, mut slave) = open_terminal();
    let before = settings(&slave);
    let (over, unfinished) = io::pipe().unwrap();
    let (mut keyboard, typed) = (master.try_clone().unwrap(), text.to_vec());
    let mut input = Paste {
        slave: &slave,
        over: &over,
        writer: Some(Box::new(move || {
            keyboard.write_all(&typed).unwrap();
            drop(unfinished);
        })),
        first_line: text.iter().position(|&b| b == b'\n').unwrap() + 1,
        drain_fails,
    };
    let terminal = Terminal {
        fd: slave.as_fd(),
        more: &|| arrived(&slave, &over),
    };
    let line = terminal.read_hidden(&mut input, "").ok();

    assert_eq!(settings(&slave), before);
    let unread = unread(&mut slave, &over);
    assert_eq!((unread, echoed(&master)), (0, 0), "(unread, echoed)");
    line
}

/// Counts what a shell would read next, up to the end of the paste.
fn unread(slave: &mut File, over: &PipeReader) -> usize {
    let mut mode = tcgetattr(&*slave).unwrap();
    mode.local_modes
        .remove(LocalModes::ECHO | LocalModes::ICANON);
    tcsetattr(&*slave, OptionalActions::Now, &mode).unwrap();
    let mut count = 0;
    while arrived(slave, over) {
        count += slave.read(&mut [0; 4096]).unwrap();
    }
    count
}

/// Counts what the terminal showed.
fn echoed(mut master: &File) -> usize {
    let mut count = 0;
    while poll(
        &mut [PollFd::new(master, PollFlags::IN)],
        Some(&Timespec::default()),
    )
    .unwrap()
        > 0
    {
        count += master.read(&mut [0; 4096]).unwrap();
    }
    count
}

/// Pastes that must be refused, each longer than a terminal's input queue.
fn refused() -> [Vec<u8>; 3] {
    let long = |start: &[u8], len| [start, &vec![b'x'; len], b"\n"].concat();
    [
        long(b"name\t", 9000),
        long(b"abc\n", 9000),
        long(b"", 70_000),
    ]
}

#[test]
fn a_refused_paste_is_neither_echoed_nor_left_for_the_shell() {
    for text in refused() {
        assert_eq!(paste(&text, false), None);
    }
}

#[test]
fn a_paste_stays_hidden_when_draining_it_fails() {
    for text in refused() {
        assert_eq!(paste(&text, true), None);
    }
}

#[test]
fn a_single_line_comes_back_unchanged() {
    for len in [1, 57, 60_000] {
        let line: String = ('a'..='z').cycle().take(len).collect();
        assert_eq!(paste(format!("{line}\n").as_bytes(), false), Some(line));
    }
}

#[test]
fn input_arriving_just_before_echo_returns_is_discarded() {
    let (master, mut slave) = open_terminal();
    let terminal = Terminal {
        fd: slave.as_fd(),
        more: &|| {
            (&master).write_all(b"late\n").unwrap();
            false
        },
    };
    assert!(terminal.read_hidden(&mut &b"\t"[..], "").is_err());
    let (over, _) = io::pipe().unwrap();
    assert_eq!((unread(&mut slave, &over), echoed(&master)), (0, 0));
}

/// Closes the terminal once part of a line was read.
struct HangUp<'a>(&'a File, &'a Cell<Option<File>>);

impl Read for HangUp<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some(mut master) = self.1.take() else {
            return self.0.read(buffer);
        };
        master.write_all(b"half a line")?;
        self.0.read(buffer)
    }
}

#[test]
fn closing_the_terminal_during_a_paste_ends_the_call() {
    for while_discarding in [false, true] {
        let (done, ended) = mpsc::channel();
        thread::spawn(move || {
            let (master, slave) = open_terminal();
            let master = Cell::new(Some(master));
            let terminal = Terminal {
                fd: slave.as_fd(),
                more: &|| {
                    drop(master.take());
                    more_arrives(slave.as_fd())
                },
            };
            let line = if while_discarding {
                terminal.read_hidden(&mut &b"\t"[..], "")
            } else {
                terminal.read_hidden(&mut HangUp(&slave, &master), "")
            };
            done.send(line.is_err()).unwrap();
        });
        assert_eq!(ended.recv_timeout(LIMIT), Ok(true), "{while_discarding}");
    }
}

/// `/dev/tty` needs a controlling terminal, which only a process of its own can take safely.
#[test]
fn input_waiting_on_dev_tty_is_noticed() {
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "terminal::tests::dev_tty_child", "--ignored"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && output.contains("1 passed"),
        "{output}"
    );
}

#[tokio::test]
#[ignore = "re-executed by the parent as a process with its own terminal"]
async fn dev_tty_child() {
    // Closing the terminal below would otherwise kill this process.
    let _hang_up = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).unwrap();
    let (mut master, slave) = open_terminal();
    setsid().unwrap();
    ioctl_tiocsctty(&slave).unwrap();
    let tty = File::open("/dev/tty").unwrap();
    assert!(!more_arrives(tty.as_fd()));
    master.write_all(b"rest of a paste\n").unwrap();
    assert!(more_arrives(tty.as_fd()));
    drop(master);
    assert!(!more_arrives(tty.as_fd()));
}
