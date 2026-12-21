//! The CLI and daemon use separate connections to the same kill-switch ledger.
use std::path::{Path, PathBuf};

use nunchi_core::{ledger::Ledger, ledger_path, model::Transport, prepare_home};

use super::MuseError;

pub struct PrivateRoute(PathBuf);

impl PrivateRoute {
    pub fn new(home: &Path) -> Self {
        Self(home.to_owned())
    }

    pub async fn disable(&self, reason: String) -> Result<(), MuseError> {
        let home = self.0.clone();
        let failed = || {
            MuseError::new(
                "store",
                "could not persist Muse route block; stop the daemon",
            )
        };
        tokio::task::spawn_blocking(move || {
            prepare_home(&home)?;
            Ledger::open(&ledger_path(&home))?.disable_route("muse", Transport::Private, &reason)
        })
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())
    }

    pub async fn check(&self) -> Result<(), MuseError> {
        let path = ledger_path(&self.0);
        let failed = || MuseError::new("store", "cannot read Muse route");
        let block = tokio::task::spawn_blocking(move || {
            Ledger::open(&path)?.route_block("muse", Transport::Private)
        })
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())?;
        // A second Blocked outcome would overwrite a human's concurrent re-enable.
        if block.is_some() {
            return Err(MuseError::new("route", "private route disabled"));
        }
        Ok(())
    }
}
