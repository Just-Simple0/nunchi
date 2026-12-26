//! Turning on the automatic mode of a room with the one-time id of the page that confirmed it.

use std::sync::Arc;

use nunchi_core::run::Relay;

use super::{Forms, lock};
use crate::App;

/// What became of a post with such an id.
pub(crate) enum Switched<T> {
    /// It was the first, and this is what the change came to.
    Now(T),
    /// The id was used before. That change is over, and nothing was done again.
    Before,
    /// No confirmation page showed exactly this with this id.
    Unconfirmed,
}

fn shown(forms: &Forms, room_id: &str, relay: &Relay) -> Option<u64> {
    Some(forms.fingerprint(("automatic", room_id, &relay.order, relay.hand_overs)))
}

/// An id for the page that shows this order and number for this room.
pub(crate) fn issue_switch(app: &App, room_id: &str, relay: &Relay) -> std::io::Result<String> {
    let mut forms = lock(app);
    let shown = shown(&forms, room_id, relay);
    forms.issue_for(None, shown)
}

/// Makes the change once for each id, and only for what its page showed.
pub(crate) async fn switch<T: Send + 'static>(
    app: &Arc<App>,
    id: &str,
    (room_id, relay): (&str, &Relay),
    change: impl Future<Output = T> + Send + 'static,
) -> Switched<T> {
    let opened = {
        let mut forms = lock(app);
        let shown = shown(&forms, room_id, relay);
        forms.open(id, 0, shown)
    };
    let Some((cell, _)) = opened else {
        return Switched::Unconfirmed;
    };
    // Spawned: a browser that goes away must not leave the id unused after the change.
    let changed = tokio::spawn(async move {
        let mut changed = None;
        cell.get_or_init(|| async {
            changed = Some(change.await);
            (0, Arc::default())
        })
        .await;
        changed
    });
    match changed.await {
        Ok(Some(changed)) => Switched::Now(changed),
        // After a failure in there the room itself has to say what it does.
        Ok(None) | Err(_) => Switched::Before,
    }
}
