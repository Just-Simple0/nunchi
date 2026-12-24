//! A pseudo-terminal and what can be seen from both of its sides.

use std::ffi::OsStr;
use std::io::PipeReader;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

use super::*;

/// Opens a terminal: the emulator's side and the program's side.
pub(super) fn open_terminal() -> (File, File) {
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
pub(super) fn settings(terminal: &File) -> String {
    let mut mode = tcgetattr(terminal).unwrap();
    mode.local_modes.remove(LocalModes::PENDIN);
    format!("{mode:?}")
}

/// Waits until the terminal holds input or the paste is over; tells whether it holds input.
pub(super) fn arrived(slave: &File, over: &PipeReader) -> bool {
    let mut fds = [
        PollFd::new(slave, PollFlags::IN),
        PollFd::new(over, PollFlags::IN),
    ];
    retry_on_intr(|| poll(&mut fds, None)).unwrap();
    ioctl_fionread(slave).unwrap() > 0
}

/// Counts on a thread of its own what the terminal shows, until the program's side is closed.
/// Returning echo waits for output, so output that nobody reads would hang the call.
pub(super) fn count_output(master: &File) -> JoinHandle<usize> {
    let mut master = master.try_clone().unwrap();
    thread::spawn(move || {
        let mut count = 0;
        loop {
            match master.read(&mut [0; 4096]).unwrap() {
                0 => return count,
                n => count += n,
            }
        }
    })
}

/// Checks that the terminal showed nothing and that a shell would find nothing to read, up to the
/// end of the paste.
pub(super) fn assert_nothing_leaked(mut slave: File, over: &PipeReader, shown: JoinHandle<usize>) {
    let mut mode = tcgetattr(&slave).unwrap();
    mode.local_modes
        .remove(LocalModes::ECHO | LocalModes::ICANON);
    tcsetattr(&slave, OptionalActions::Now, &mode).unwrap();
    let mut unread = 0;
    while arrived(&slave, over) {
        unread += slave.read(&mut [0; 4096]).unwrap();
    }
    drop(slave);
    let echoed = shown.join().unwrap();
    assert_eq!((unread, echoed), (0, 0), "(bytes unread, bytes echoed)");
}
