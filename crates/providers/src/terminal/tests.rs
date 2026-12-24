//! `hidden_line` on real pseudo-terminals. A paste counts as over when its writer has finished,
//! never because some time went by, so a slow machine cannot fail a correct implementation.

use std::cell::Cell;
use std::fs::File;
use std::io::PipeReader;
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use rustix::process::{ioctl_tiocsctty, setsid};

use super::*;

mod pty;

use pty::{arrived, assert_nothing_leaked, count_output, open_terminal, settings};

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

/// Runs `test` on its own thread, so that it fails when it hangs, whatever it hangs on.
fn within_limit(test: impl FnOnce() + Send + 'static) {
    let (running, ended) = channel::<()>();
    let test = thread::spawn(move || {
        let _running = running;
        test();
    });
    let end = ended.recv_timeout(LIMIT);
    assert_eq!(end, Err(RecvTimeoutError::Disconnected), "the test hangs");
    if let Err(panic) = test.join() {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn only_one_plain_line_is_read() {
    within_limit(|| {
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
    });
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
    let (master, slave) = open_terminal();
    let shown = count_output(&master);
    let before = settings(&slave);
    let (over, unfinished) = io::pipe().unwrap();
    let (mut keyboard, typed) = (master, text.to_vec());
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
    assert_nothing_leaked(slave, &over, shown);
    line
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
    within_limit(|| {
        for text in refused() {
            assert_eq!(paste(&text, false), None);
        }
    });
}

#[test]
fn a_paste_stays_hidden_when_draining_it_fails() {
    within_limit(|| {
        for text in refused() {
            assert_eq!(paste(&text, true), None);
        }
    });
}

#[test]
fn a_single_line_comes_back_unchanged() {
    within_limit(|| {
        for len in [1, 57, 60_000] {
            let line: String = ('a'..='z').cycle().take(len).collect();
            assert_eq!(paste(format!("{line}\n").as_bytes(), false), Some(line));
        }
    });
}

#[test]
fn input_arriving_just_before_echo_returns_is_discarded() {
    within_limit(|| {
        let (master, slave) = open_terminal();
        let shown = count_output(&master);
        let terminal = Terminal {
            fd: slave.as_fd(),
            more: &|| {
                (&master).write_all(b"late\n").unwrap();
                false
            },
        };
        assert!(terminal.read_hidden(&mut &b"\t"[..], "").is_err());
        let (over, _) = io::pipe().unwrap();
        assert_nothing_leaked(slave, &over, shown);
    });
}

/// The kernel holds back a paste while the queue is full, so its next bytes follow a flush at once.
/// Queueing them here, without a thread that could fall behind, allows the real quiet period.
#[test]
fn a_long_paste_is_discarded_with_the_real_quiet_period_when_draining_it_fails() {
    within_limit(|| {
        let (master, slave) = open_terminal();
        let shown = count_output(&master);
        let left = Cell::new(4_u8);
        let terminal = Terminal {
            fd: slave.as_fd(),
            more: &|| {
                if let Some(rest) = left.get().checked_sub(1) {
                    left.set(rest);
                    (&master).write_all(&[b'x'; 512]).unwrap();
                }
                more_arrives(slave.as_fd())
            },
        };
        // Reading a file that is open only for writing fails.
        let broken = File::options().write(true).open("/dev/null").unwrap();
        let line = terminal.read_hidden(&mut b"\t".chain(broken), "");
        assert!(line.is_err());
        assert_eq!(left.get(), 0, "the discard ended before the paste did");
        let (over, _) = io::pipe().unwrap();
        assert_nothing_leaked(slave, &over, shown);
    });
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
    within_limit(|| {
        for while_discarding in [false, true] {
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
            assert!(line.is_err(), "{while_discarding}");
        }
    });
}

/// `/dev/tty` needs a controlling terminal, which only a process of its own can take safely.
#[test]
fn input_waiting_on_dev_tty_is_noticed() {
    within_limit(|| {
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
    });
}

#[tokio::test]
#[ignore = "re-executed by input_waiting_on_dev_tty_is_noticed with its own terminal"]
async fn dev_tty_child() {
    // Closing the terminal below would otherwise kill this process.
    let _hang_up = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).unwrap();
    within_limit(|| {
        let (mut master, slave) = open_terminal();
        setsid().expect(
            "a process group leader cannot take a terminal; \
             run input_waiting_on_dev_tty_is_noticed, which starts this test",
        );
        ioctl_tiocsctty(&slave).unwrap();
        let tty = File::open("/dev/tty").unwrap();
        let asked = Instant::now();
        assert!(!more_arrives(tty.as_fd()));
        assert!(asked.elapsed() >= Duration::from_millis(100));
        master.write_all(b"rest of a paste\n").unwrap();
        assert!(more_arrives(tty.as_fd()));
        drop(master);
        assert!(!more_arrives(tty.as_fd()));
    });
}
