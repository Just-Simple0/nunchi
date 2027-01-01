//! Rooms, their agents, and which room a task was sent from.

use rusqlite::{Connection, OptionalExtension, Params, TransactionBehavior, params};

use super::{Ledger, now_ms, runs};
use crate::model::Task;
use crate::room::{
    NewRoom, Room, RoomChange, RoomPage, RoomQuery, RoomRef, check_agents, check_id, clean_name,
};
use crate::run::{Relay, RunStop};
use crate::{Error, Result};

/// Only adds: existing tasks stay as they are, outside any room.
pub(super) const SCHEMA: &str = "
CREATE TABLE rooms (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    archived_ms INTEGER
);
CREATE INDEX rooms_listed ON rooms((archived_ms IS NOT NULL), created_ms, id);
CREATE TABLE room_agents (
    room_id TEXT NOT NULL REFERENCES rooms(id),
    agent TEXT NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (room_id, agent)
);
ALTER TABLE tasks ADD COLUMN room_id TEXT REFERENCES rooms(id);
CREATE INDEX tasks_by_room ON tasks(room_id, created_ms, id) WHERE room_id IS NOT NULL;
";

/// Also the page size, so one page always holds every open room.
const MAX_OPEN: u32 = 200;

impl Ledger {
    /// Repeating a request returns the room it made. `registered` says which agents exist.
    pub(crate) fn create_room(
        &self,
        new: &NewRoom,
        registered: impl Fn(&str) -> bool,
    ) -> Result<Room> {
        check_id(&new.id)?;
        let name = clean_name(&new.name)?;
        check_agents(&new.agents)?;
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(room) = load(&tx, &new.id)? {
            if room.name == name && room.agents == new.agents {
                return Ok(room);
            }
            return Err(Error::RoomIdTaken);
        }
        check_registered(&new.agents, &[], registered)?;
        check_space(&tx)?;
        let room = Room {
            id: new.id.clone(),
            name: name.to_owned(),
            agents: new.agents.clone(),
            created_ms: now_ms(),
            archived_ms: None,
            relay: Relay::default(),
            run: None,
        };
        tx.execute(
            "INSERT INTO rooms (id, name, created_ms) VALUES (?1, ?2, ?3)",
            params![room.id, room.name, room.created_ms],
        )?;
        put_agents(&tx, &room)?;
        self.commit(tx, true, None)?;
        Ok(room)
    }

    /// Only an agent that joins has to be registered: one that is gone may stay in its room.
    /// A room that loses an agent of its order goes back to passing replies on by hand. Any
    /// change to its agents or to how it passes replies on, and archiving it, ends its run.
    pub(crate) fn change_room(
        &self,
        change: &RoomChange,
        registered: impl Fn(&str) -> bool,
    ) -> Result<Room> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut room = load(&tx, &change.room_id)?
            .ok_or_else(|| Error::RoomNotFound(change.room_id.as_str().into()))?;
        match (change.archived, room.archived_ms) {
            (Some(true), None) => room.archived_ms = Some(now_ms()),
            (Some(false), Some(_)) => {
                check_space(&tx)?;
                room.archived_ms = None;
            }
            (None, Some(_)) => return Err(Error::RoomArchived),
            (Some(true), Some(_))
                if *change
                    != (RoomChange {
                        room_id: change.room_id.clone(),
                        archived: change.archived,
                        ..Default::default()
                    }) =>
            {
                return Err(Error::RoomArchived);
            }
            (Some(true), Some(_)) | (Some(false) | None, None) => {}
        }
        if let Some(name) = &change.name {
            room.name = clean_name(name)?.to_owned();
        }
        let members_changed = change
            .agents
            .as_ref()
            .is_some_and(|new| *new != room.agents);
        if let Some(agents) = &change.agents {
            check_agents(agents)?;
            check_registered(agents, &room.agents, &registered)?;
            room.agents.clone_from(agents);
        }
        let before = room.relay.clone();
        change_relay(&mut room, change);
        // Also when it is as before: the request may restore an agent that it takes out.
        room.relay.check(&room.agents)?;
        if room.relay != before && room.relay.automatic {
            check_registered(&room.relay.order, &[], &registered)?;
        }
        let ended = if change.archived == Some(true) {
            runs::end(&tx, &room.id, RunStop::Archived)?
        } else if before.automatic && change.automatic == Some(false) {
            runs::end(&tx, &room.id, RunStop::Switched)?
        } else if members_changed || room.relay != before {
            runs::end(&tx, &room.id, RunStop::Changed)?
        } else {
            None
        };
        if change.agents.is_some() || room.relay.order != before.order {
            tx.execute("DELETE FROM room_agents WHERE room_id = ?1", [&room.id])?;
            put_agents(&tx, &room)?;
        }
        tx.execute(
            "UPDATE rooms SET name = ?2, archived_ms = ?3, automatic = ?4, hand_overs = ?5
             WHERE id = ?1",
            params![
                room.id,
                room.name,
                room.archived_ms,
                room.relay.automatic,
                room.relay.hand_overs
            ],
        )?;
        room.run = runs::latest(&tx, &room.id)?;
        self.commit(tx, true, None).inspect_err(|_| {
            if let Some(id) = ended {
                self.lose(&id);
            }
        })?;
        Ok(room)
    }

    pub(crate) fn rooms(&self, query: &RoomQuery) -> Result<RoomPage> {
        let conn = self.standalone()?;
        if let Some(id) = &query.room_id {
            let rooms = load_with_run(&conn, id)?.into_iter().collect();
            return Ok(RoomPage { rooms, next: None });
        }
        let mut rooms = match &query.before {
            None => select(&conn, &listed(""), params![query.archived])?,
            Some(before) => select(&conn, &listed(OLDER), params![query.archived, before])?,
        };
        // One room past the page tells whether an older page exists.
        let size = MAX_OPEN as usize;
        let more = rooms.len() > size;
        rooms.truncate(size);
        let next = rooms.last().filter(|_| more).map(|room| room.id.clone());
        Ok(RoomPage { rooms, next })
    }
}

/// What the change makes of how the room passes replies on, whose agents are already changed.
fn change_relay(room: &mut Room, change: &RoomChange) {
    let relay = &mut room.relay;
    let known = relay.order.len();
    relay.order.retain(|agent| room.agents.contains(agent));
    if relay.order.len() < known {
        relay.automatic = false;
    }
    if let Some(order) = &change.order {
        relay.order.clone_from(order);
    }
    if let Some(hand_overs) = change.hand_overs {
        relay.hand_overs = hand_overs;
    }
    if let Some(automatic) = change.automatic {
        relay.automatic = automatic;
    }
}

const OLDER: &str = "AND (created_ms, id) < (SELECT created_ms, id FROM rooms WHERE id = ?2)";

/// Which rooms a page lists. The condition is written as in the index `rooms_listed`.
fn listed(older: &str) -> String {
    format!(
        "(archived_ms IS NOT NULL) = ?1 {older}
         ORDER BY created_ms DESC, id DESC LIMIT {}",
        MAX_OPEN + 1
    )
}

/// Reads the rooms and their agents at once; no room is without one.
fn rooms_sql(wanted: &str) -> String {
    format!(
        "SELECT r.id, r.name, r.created_ms, r.archived_ms, a.agent, r.automatic, r.hand_overs, a.turn
         FROM (SELECT * FROM rooms WHERE {wanted}) AS r
         JOIN room_agents AS a ON a.room_id = r.id
         ORDER BY r.created_ms DESC, r.id DESC, a.position"
    )
}

fn select(conn: &Connection, wanted: &str, args: impl Params) -> Result<Vec<Room>> {
    let mut stmt = conn.prepare_cached(&rooms_sql(wanted))?;
    let mut rows = stmt.query(args)?;
    let mut rooms: Vec<(Room, Vec<(u32, String)>)> = Vec::new();
    while let Some(row) = rows.next()? {
        let (id, agent): (String, String) = (row.get(0)?, row.get(4)?);
        if rooms.last().is_none_or(|(room, _)| room.id != id) {
            let room = Room {
                id,
                name: row.get(1)?,
                agents: Vec::new(),
                created_ms: row.get(2)?,
                archived_ms: row.get(3)?,
                relay: Relay {
                    automatic: row.get(5)?,
                    order: Vec::new(),
                    hand_overs: row.get(6)?,
                },
                run: None,
            };
            rooms.push((room, Vec::new()));
        }
        if let Some((room, turns)) = rooms.last_mut() {
            if let Some(turn) = row.get(7)? {
                turns.push((turn, agent.clone()));
            }
            room.agents.push(agent);
        }
    }
    let in_order = |(mut room, mut turns): (Room, Vec<(u32, String)>)| {
        turns.sort_unstable();
        room.relay.order = turns.into_iter().map(|(_, agent)| agent).collect();
        room
    };
    Ok(rooms.into_iter().map(in_order).collect())
}

pub(super) fn load(conn: &Connection, id: &str) -> Result<Option<Room>> {
    Ok(select(conn, "id = ?1", [id])?.pop())
}

pub(super) fn load_with_run(conn: &Connection, id: &str) -> Result<Option<Room>> {
    let mut room = load(conn, id)?;
    if let Some(room) = &mut room {
        room.run = runs::latest(conn, id)?;
    }
    Ok(room)
}

fn put_agents(conn: &Connection, room: &Room) -> Result<()> {
    for (position, agent) in (0u32..).zip(&room.agents) {
        let turn = (0u32..).zip(&room.relay.order).find(|(_, id)| *id == agent);
        conn.execute(
            "INSERT INTO room_agents (room_id, agent, position, turn) VALUES (?1, ?2, ?3, ?4)",
            params![room.id, agent, position, turn.map(|(turn, _)| turn)],
        )?;
    }
    Ok(())
}

fn check_registered(
    agents: &[String],
    already_in: &[String],
    registered: impl Fn(&str) -> bool,
) -> Result<()> {
    match agents
        .iter()
        .find(|agent| !already_in.contains(agent) && !registered(agent))
    {
        Some(unknown) => Err(Error::UnknownProvider(unknown.as_str().into())),
        None => Ok(()),
    }
}

const COUNT_OPEN: &str = "SELECT count(*) FROM rooms WHERE (archived_ms IS NOT NULL) = 0";

fn check_space(conn: &Connection) -> Result<()> {
    let open: u32 = conn.query_row(COUNT_OPEN, [], |row| row.get(0))?;
    if open < MAX_OPEN {
        return Ok(());
    }
    Err(Error::TooManyRooms)
}

/// Puts a new task in the room, unless the room does not take tasks for its agent.
pub(super) fn assign(conn: &Connection, task: &mut Task, room_id: &str) -> Result<()> {
    let room = load(conn, room_id)?.ok_or_else(|| Error::RoomNotFound(room_id.into()))?;
    if room.archived_ms.is_some() {
        return Err(Error::RoomArchived);
    }
    if !room.agents.contains(&task.agent) {
        return Err(Error::AgentNotInRoom);
    }
    conn.execute(
        "UPDATE tasks SET room_id = ?2 WHERE id = ?1",
        params![task.id, room.id],
    )?;
    task.room = Some(RoomRef {
        id: room.id,
        name: room.name,
        archived: false,
    });
    Ok(())
}

pub(super) fn of_task(conn: &Connection, task_id: &str) -> Result<Option<RoomRef>> {
    Ok(conn
        .query_row(
            "SELECT rooms.id, rooms.name, rooms.archived_ms IS NOT NULL
             FROM tasks JOIN rooms ON rooms.id = tasks.room_id
             WHERE tasks.id = ?1",
            [task_id],
            |row| {
                Ok(RoomRef {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    archived: row.get(2)?,
                })
            },
        )
        .optional()?)
}

#[cfg(test)]
mod tests;
