//! Rooms, their agents, and which room a task was sent from.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Ledger, now_ms};
use crate::model::Task;
use crate::room::{
    NewRoom, Room, RoomChange, RoomPage, RoomQuery, RoomRef, check_agents, check_id, clean_name,
};
use crate::{Error, Result};

/// Only adds: existing tasks stay as they are, outside any room.
pub(super) const SCHEMA: &str = "
CREATE TABLE rooms (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    archived_ms INTEGER
);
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
        };
        tx.execute(
            "INSERT INTO rooms (id, name, created_ms) VALUES (?1, ?2, ?3)",
            params![room.id, room.name, room.created_ms],
        )?;
        put_agents(&tx, &room)?;
        tx.commit()?;
        Ok(room)
    }

    /// Only an agent that joins has to be registered: one that is gone may stay in its room.
    pub(crate) fn change_room(
        &self,
        change: &RoomChange,
        registered: impl Fn(&str) -> bool,
    ) -> Result<Room> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut room = load(&tx, &change.room_id)?
            .ok_or_else(|| Error::RoomNotFound(change.room_id.clone()))?;
        match (change.archived, room.archived_ms) {
            (Some(true), None) => room.archived_ms = Some(now_ms()),
            (Some(false), Some(_)) => {
                check_space(&tx)?;
                room.archived_ms = None;
            }
            (None, Some(_)) => return Err(Error::RoomArchived),
            (Some(true), Some(_)) | (Some(false) | None, None) => {}
        }
        if let Some(name) = &change.name {
            room.name = clean_name(name)?.to_owned();
        }
        if let Some(agents) = &change.agents {
            check_agents(agents)?;
            check_registered(agents, &room.agents, registered)?;
            room.agents.clone_from(agents);
            tx.execute("DELETE FROM room_agents WHERE room_id = ?1", [&room.id])?;
            put_agents(&tx, &room)?;
        }
        tx.execute(
            "UPDATE rooms SET name = ?2, archived_ms = ?3 WHERE id = ?1",
            params![room.id, room.name, room.archived_ms],
        )?;
        tx.commit()?;
        Ok(room)
    }

    pub(crate) fn rooms(&self, query: &RoomQuery) -> Result<RoomPage> {
        let conn = self.lock();
        if let Some(id) = &query.room_id {
            let rooms = load(&conn, id)?.into_iter().collect();
            return Ok(RoomPage { rooms, next: None });
        }
        let mut stmt = conn.prepare(
            "SELECT id FROM rooms WHERE (archived_ms IS NOT NULL) = ?1
             AND (?2 IS NULL OR (created_ms, id) < (SELECT created_ms, id FROM rooms WHERE id = ?2))
             ORDER BY created_ms DESC, id DESC LIMIT ?3",
        )?;
        // One row past the page tells whether an older page exists.
        let ids = stmt
            .query_map(params![query.archived, query.before, MAX_OPEN + 1], |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        let size = MAX_OPEN as usize;
        let mut rooms = Vec::new();
        for id in ids.iter().take(size) {
            rooms.extend(load(&conn, id)?);
        }
        let next = ids.get(size).and(ids.get(size - 1)).cloned();
        Ok(RoomPage { rooms, next })
    }
}

fn load(conn: &Connection, id: &str) -> Result<Option<Room>> {
    let room = conn
        .query_row(
            "SELECT id, name, created_ms, archived_ms FROM rooms WHERE id = ?1",
            [id],
            |row| {
                Ok(Room {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    agents: Vec::new(),
                    created_ms: row.get(2)?,
                    archived_ms: row.get(3)?,
                })
            },
        )
        .optional()?;
    let Some(mut room) = room else {
        return Ok(None);
    };
    room.agents = conn
        .prepare_cached("SELECT agent FROM room_agents WHERE room_id = ?1 ORDER BY position")?
        .query_map([id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(room))
}

fn put_agents(conn: &Connection, room: &Room) -> Result<()> {
    for (position, agent) in (0u32..).zip(&room.agents) {
        conn.execute(
            "INSERT INTO room_agents (room_id, agent, position) VALUES (?1, ?2, ?3)",
            params![room.id, agent, position],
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
        Some(unknown) => Err(Error::UnknownProvider(unknown.clone())),
        None => Ok(()),
    }
}

fn check_space(conn: &Connection) -> Result<()> {
    let open: u32 = conn.query_row(
        "SELECT count(*) FROM rooms WHERE archived_ms IS NULL",
        [],
        |row| row.get(0),
    )?;
    if open < MAX_OPEN {
        return Ok(());
    }
    Err(Error::TooManyRooms)
}

/// Puts a new task in the room, unless the room does not take tasks for its agent.
pub(super) fn assign(conn: &Connection, task: &mut Task, room_id: &str) -> Result<()> {
    let room = load(conn, room_id)?.ok_or_else(|| Error::RoomNotFound(room_id.to_owned()))?;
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
    });
    Ok(())
}

pub(super) fn of_task(conn: &Connection, task_id: &str) -> Result<Option<RoomRef>> {
    Ok(conn
        .query_row(
            "SELECT rooms.id, rooms.name FROM tasks JOIN rooms ON rooms.id = tasks.room_id
             WHERE tasks.id = ?1",
            [task_id],
            |row| {
                Ok(RoomRef {
                    id: row.get(0)?,
                    name: row.get(1)?,
                })
            },
        )
        .optional()?)
}

#[cfg(test)]
mod tests;
