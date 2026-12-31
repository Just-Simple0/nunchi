//! SQLite fault injection for one test connection. No rusqlite `hooks` feature.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

use rusqlite::ffi;

use super::Ledger;

pub(crate) struct Refuse {
    writing: AtomicBool,
    commit: AtomicBool,
    rollbacks: AtomicU32,
}

impl Refuse {
    pub(crate) const fn once_then(rollbacks: u32) -> Self {
        Self {
            writing: AtomicBool::new(false),
            commit: AtomicBool::new(true),
            rollbacks: AtomicU32::new(rollbacks),
        }
    }

    pub(crate) fn install(&'static self, ledger: &Ledger) {
        let conn = ledger.lock();
        let data = std::ptr::from_ref(self).cast_mut().cast();
        // SAFETY: the connection guard excludes all other SQLite calls on this handle.
        let db = unsafe { conn.handle() };
        // SAFETY: both the callback and its shared atomic state outlive this database.
        let rc = unsafe { ffi::sqlite3_set_authorizer(db, Some(authorize), data) };
        assert_eq!(rc, ffi::SQLITE_OK);
    }

    pub(crate) fn exhausted(&self) -> bool {
        !self.commit.load(SeqCst) && self.rollbacks.load(SeqCst) == 0
    }
}

unsafe extern "C" fn authorize(
    data: *mut c_void,
    op: c_int,
    name: *const c_char,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
) -> c_int {
    if !matches!(op, ffi::SQLITE_TRANSACTION | ffi::SQLITE_UPDATE) || name.is_null() {
        return ffi::SQLITE_OK;
    }
    // SAFETY: SQLite returns the exact static Refuse pointer supplied by install.
    let fault = unsafe { &*data.cast::<Refuse>() };
    // SAFETY: SQLite supplies a NUL-terminated verb or table name during this call.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    if op == ffi::SQLITE_UPDATE {
        // An unrelated expiry sweep must not consume the fault.
        if matches!(name, b"tasks" | b"runs") {
            fault.writing.store(true, SeqCst);
        }
        return ffi::SQLITE_OK;
    }
    let deny = match name {
        b"COMMIT" if fault.writing.load(SeqCst) => fault.commit.swap(false, SeqCst),
        // Each test has its own instance on one serialized connection.
        b"ROLLBACK" if fault.rollbacks.load(SeqCst) > 0 => {
            fault.rollbacks.fetch_sub(1, SeqCst);
            true
        }
        _ => false,
    };
    if deny {
        ffi::SQLITE_DENY
    } else {
        ffi::SQLITE_OK
    }
}
