//! Files next to the ledger that keep a route block the ledger refused to record.
//! Each route has its own file, so a damaged one affects that route alone. A marker holds what
//! the `routes` row would: the block's reasons and version.

use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};

use super::{BlockSignal, PendingBlock, Reasons};
use crate::model::Transport;

const VERSION: u8 = 1;
const MAX_BYTES: u64 = 1 << 20;
const UNREADABLE: &str = "a saved route block could not be read";

#[derive(Serialize, Deserialize)]
struct Content {
    v: u8,
    changed_ms: i64,
    reasons: Reasons,
}

/// The directory of the markers; `None` for an in-memory ledger, which has nowhere to put them.
pub(crate) struct Markers(Option<PathBuf>);

impl Markers {
    pub fn beside(ledger: &Path) -> Self {
        Self(
            (ledger != Path::new(":memory:"))
                .then(|| ledger.parent().map(Path::to_owned))
                .flatten(),
        )
    }

    /// The block a marker holds. One that exists but cannot be used still blocks its route.
    pub fn load(&self, agent: &str, transport: Transport) -> Option<PendingBlock> {
        let path = self.0.as_ref()?.join(file_name(agent, transport));
        match read(&path) {
            Ok(block) => Some(block),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => {
                tracing::error!(agent, %transport, %err, "could not read the route block marker; blocking the route");
                let unreadable = BlockSignal {
                    memory: None,
                    cleared_ms: 0,
                    reason: Some(UNREADABLE),
                };
                Some(unreadable.resolve(None))
            }
        }
    }

    /// Replaces the marker and returns once it is on disk.
    pub fn write(&self, agent: &str, transport: Transport, block: &PendingBlock) -> Result<()> {
        let dir = self
            .0
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::Unsupported, "an in-memory ledger has no home"))?;
        let name = file_name(agent, transport);
        let staged = dir.join(format!("{name}.tmp"));
        let content = serde_json::to_vec(&Content {
            v: VERSION,
            changed_ms: block.changed_ms,
            reasons: block.reasons.clone(),
        })?;
        // An interrupted write leaves this file behind. `create_new` never follows a symlink.
        remove_existing(&staged)?;
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged)?;
        file.write_all(&content)?;
        file.sync_all()?;
        std::fs::rename(&staged, dir.join(name))?;
        File::open(dir)?.sync_all()
    }

    /// Adds a block signal to the marker without a ledger to consult.
    pub fn add(&self, agent: &str, transport: Transport, reason: &str) -> Result<()> {
        let memory = self.load(agent, transport);
        let signal = BlockSignal {
            memory: memory.as_ref(),
            cleared_ms: 0,
            reason: Some(reason),
        };
        self.write(agent, transport, &signal.resolve(None))
    }

    pub fn remove(&self, agent: &str, transport: Transport) -> Result<()> {
        let Some(dir) = &self.0 else {
            return Ok(());
        };
        let path = dir.join(file_name(agent, transport));
        let removed = remove_existing(&path).and_then(|existed| {
            if existed {
                File::open(dir)?.sync_all()?;
            }
            Ok(())
        });
        removed.map_err(|err| {
            Error::new(
                err.kind(),
                format!("cannot remove route block marker {}: {err}", path.display()),
            )
        })
    }
}

/// Agent ids differing only in case must not share a file on a case-insensitive volume, so an
/// uppercase letter becomes `+` and its lowercase form; `+` is not allowed in an id.
fn file_name(agent: &str, transport: Transport) -> String {
    let mut name = format!("route-block.{transport}.");
    for c in agent.chars() {
        if c.is_ascii_uppercase() {
            name.push('+');
        }
        name.push(c.to_ascii_lowercase());
    }
    name + ".json"
}

fn read(path: &Path) -> Result<PendingBlock> {
    // NONBLOCK keeps a FIFO in the marker's place from hanging the daemon.
    let file = File::options()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::new(ErrorKind::InvalidData, "not a regular file"));
    }
    let mut raw = Vec::new();
    file.take(MAX_BYTES).read_to_end(&mut raw)?;
    let content: Content = serde_json::from_slice(&raw)?;
    if content.v != VERSION || !content.reasons.is_valid() {
        return Err(Error::new(ErrorKind::InvalidData, "unknown marker content"));
    }
    Ok(PendingBlock {
        reasons: content.reasons,
        changed_ms: content.changed_ms,
        covered: None,
        marked: true,
    })
}

fn remove_existing(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}
