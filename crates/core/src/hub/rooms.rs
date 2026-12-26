//! Rooms. Which agents exist is only known here, not in the ledger.

use std::sync::Arc;

use super::Hub;
use crate::Result;
use crate::ledger::Ledger;
use crate::room::{NewRoom, Room, RoomChange, RoomPage, RoomQuery};

impl Hub {
    pub async fn rooms(&self, query: RoomQuery) -> Result<RoomPage> {
        self.ledger
            .blocking(move |ledger| ledger.rooms(&query))
            .await
    }

    pub async fn create_room(&self, new: NewRoom) -> Result<Room> {
        self.write_room(move |ledger, registered| ledger.create_room(&new, registered))
            .await
    }

    pub async fn change_room(&self, change: RoomChange) -> Result<Room> {
        self.write_room(move |ledger, registered| ledger.change_room(&change, registered))
            .await
    }

    async fn write_room(
        &self,
        write: impl FnOnce(&Ledger, &dyn Fn(&str) -> bool) -> Result<Room> + Send + 'static,
    ) -> Result<Room> {
        let admission = self.enter()?;
        let agents = Arc::clone(&self.providers);
        self.ledger
            .blocking(move |ledger| {
                // Shutdown waits for this guard, so it must live until the write finishes.
                let _admission = admission;
                write(ledger, &|agent| agents.contains_key(agent))
            })
            .await
    }
}
