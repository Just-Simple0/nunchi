//! Runs: one request of the user and the replies the daemon passes on after it.
//!
//! A run ends in the transaction that records why: `settle` with an agent's event, `end` with
//! a change of the room. The next task is made only in [`Ledger::hand_over`], whose transaction
//! first looks whether the run still goes on, and the index `tasks_by_run` holds one task for
//! each step.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Ledger, Route, create, load_task, rooms};
use crate::model::{AskOptions, Task, TaskRef, TaskState, Transport};
use crate::relay::{Language, MAX_CHARS, Passed, message};
use crate::room::Room;
use crate::run::{Run, RunStop, StartRun};
use crate::{Error, Result};

/// Only adds: every room keeps passing replies on by hand, and existing tasks have no run.
pub(super) const SCHEMA: &str = "
ALTER TABLE rooms ADD COLUMN automatic INTEGER NOT NULL DEFAULT 0;
ALTER TABLE rooms ADD COLUMN hand_overs INTEGER NOT NULL DEFAULT 3
    CHECK(hand_overs BETWEEN 1 AND 10);
ALTER TABLE room_agents ADD COLUMN turn INTEGER;
CREATE TABLE runs (
    id TEXT PRIMARY KEY NOT NULL,
    room_id TEXT NOT NULL REFERENCES rooms(id),
    hand_overs INTEGER NOT NULL CHECK(hand_overs BETWEEN 1 AND 10),
    language TEXT NOT NULL,
    stop TEXT
);
CREATE INDEX runs_by_room ON runs(room_id);
CREATE UNIQUE INDEX runs_active ON runs(room_id) WHERE stop IS NULL;
ALTER TABLE tasks ADD COLUMN run_id TEXT REFERENCES runs(id);
ALTER TABLE tasks ADD COLUMN run_step INTEGER;
CREATE UNIQUE INDEX tasks_by_run ON tasks(run_id, run_step) WHERE run_id IS NOT NULL;
";

/// Makes `task`, which is already in its room, the first of a run.
pub(super) fn start(conn: &Connection, task: &Task, wanted: &StartRun) -> Result<()> {
    let room = match &task.room {
        Some(room) => rooms::load(conn, &room.id)?,
        None => None,
    };
    let as_shown = |room: &Room| {
        room.relay.automatic
            && room.relay.order == wanted.order
            && room.relay.hand_overs == wanted.hand_overs
            && room.relay.receiver(0) == Some(&task.agent)
            && task.source.is_none()
    };
    let room = room.filter(as_shown).ok_or(Error::RunNotAsShown)?;
    let id = uuid::Uuid::now_v7().to_string();
    conn.execute(
        "INSERT INTO runs (id, room_id, hand_overs, language) VALUES (?1, ?2, ?3, ?4)",
        params![id, room.id, wanted.hand_overs, wanted.language],
    )?;
    join(conn, task, &id, 0)
}

fn join(conn: &Connection, task: &Task, run_id: &str, step: u8) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET run_id = ?2, run_step = ?3 WHERE id = ?1",
        params![task.id, run_id, step],
    )?;
    Ok(())
}

pub(super) fn is_active(conn: &Connection, room_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE room_id = ?1 AND stop IS NULL)",
        [room_id],
        |row| row.get(0),
    )?)
}

/// Ends the room's run, if one goes on.
pub(super) fn end(conn: &Connection, room_id: &str, why: RunStop) -> Result<Option<String>> {
    let sql = "UPDATE runs SET stop = ?2 WHERE room_id = ?1 AND stop IS NULL RETURNING id";
    Ok(conn
        .query_row(sql, params![room_id, why], |row| row.get(0))
        .optional()?)
}

// A failed rollback can leave the connection seeing its own uncommitted row.
fn stored(conn: &Connection, id: &str) -> bool {
    conn.is_autocommit() && matches!(load_task(conn, id), Ok(Some(_)))
}

/// Ends the run of a task whose new state leaves nothing to pass on. A task is the newest of
/// its run until it is completed, so an event of an earlier one never gets here.
pub(super) fn settle(conn: &Connection, task: &Task) -> Result<()> {
    let (why, only_last) = match task.state {
        TaskState::Submitted | TaskState::Working => return Ok(()),
        TaskState::InputRequired | TaskState::AwaitingApproval => (RunStop::Waiting, false),
        TaskState::Failed => (RunStop::Failed, false),
        TaskState::Completed => (RunStop::Done, true),
    };
    conn.execute(
        "UPDATE runs SET stop = ?2 FROM (SELECT run_id, run_step FROM tasks WHERE id = ?1) AS task
         WHERE runs.id = task.run_id AND stop IS NULL
             AND (NOT ?3 OR task.run_step >= runs.hand_overs)",
        params![task.id, why, only_last],
    )?;
    Ok(())
}

/// The room's latest run.
pub(super) fn latest(conn: &Connection, room_id: &str) -> Result<Option<Run>> {
    let id: Option<String> = conn
        .query_row(
            "SELECT id FROM runs WHERE room_id = ?1 ORDER BY rowid DESC LIMIT 1",
            [room_id],
            |row| row.get(0),
        )
        .optional()?;
    id.map_or(Ok(None), |id| load(conn, &id))
}

fn load(conn: &Connection, id: &str) -> Result<Option<Run>> {
    Ok(conn
        .query_row(
            "SELECT runs.id, run_step, hand_overs, tasks.id, agent, stop
             FROM runs JOIN tasks ON tasks.run_id = runs.id
             WHERE runs.id = ?1 ORDER BY run_step DESC LIMIT 1",
            [id],
            |row| {
                Ok(Run {
                    id: row.get(0)?,
                    step: row.get(1)?,
                    hand_overs: row.get(2)?,
                    task: TaskRef {
                        id: row.get(3)?,
                        agent: row.get(4)?,
                    },
                    stop: row.get(5)?,
                })
            },
        )
        .optional()?)
}

impl Ledger {
    /// The runs that go on and whose newest task is completed. One that lost an event is only
    /// ended.
    pub(crate) fn due_runs(&self) -> Result<Vec<String>> {
        let conn = self.standalone()?;
        let due = conn
            .prepare_cached(
                "SELECT id FROM runs WHERE stop IS NULL AND ?1 = (
                    SELECT state FROM tasks WHERE run_id = runs.id ORDER BY run_step DESC LIMIT 1)",
            )?
            .query_map([TaskState::Completed], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        let mut going = Vec::new();
        for id in due {
            if !self.is_lost(&conn, &id)? {
                going.push(id);
            }
        }
        Ok(going)
    }

    /// Who gets the reply after the newest task of a run. [`Ledger::hand_over`] decides anew.
    pub(crate) fn next_receiver(&self, run_id: &str) -> Result<Option<String>> {
        let conn = self.lock();
        let Some(run) = load(&conn, run_id)? else {
            return Ok(None);
        };
        let room_id = "SELECT room_id FROM runs WHERE id = ?1";
        let room_id: String = conn.query_row(room_id, [run_id], |row| row.get(0))?;
        let room = rooms::load(&conn, &room_id)?;
        Ok(room.and_then(|room| room.relay.receiver(run.step + 1).cloned()))
    }

    /// Passes the newest reply of a run on, or ends the run and records why it cannot. Does
    /// nothing when the run has ended or its newest task has no reply yet.
    /// `routes` has the next receiver unless the daemon does not know
    /// it, and `off` knows the route blocks the ledger does not.
    pub(crate) fn hand_over(
        &self,
        run_id: &str,
        routes: &BTreeMap<String, Route>,
        off: impl Fn(&str, Transport) -> bool,
    ) -> Result<Option<Task>> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(run) = load(&tx, run_id)?.filter(|run| run.stop.is_none()) else {
            return Ok(None);
        };
        let Some(last) = load_task(&tx, &run.task.id)? else {
            return Ok(None);
        };
        let (TaskState::Completed, Some(reply)) = (last.state, &last.result) else {
            return Ok(None);
        };
        let (room_id, language, request): (String, Language, String) = tx.query_row(
            "SELECT runs.room_id, language, prompt FROM runs JOIN tasks ON run_id = runs.id
             WHERE runs.id = ?1 AND run_step = 0",
            [run_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        // A stop decision is final, even if its COMMIT rolls back and a route is
        // re-enabled. Note it before releasing the connection; end_lost preserves
        // the specific reason if the stop did commit.
        let finish = |tx: rusqlite::Transaction<'_>, why| {
            end(&tx, &room_id, why)?;
            self.commit(tx, true, None)
                .inspect_err(|_| self.lose(run_id))
        };
        let ended = if self.is_lost(&tx, run_id)? {
            Some(RunStop::Unknown)
        } else {
            // `settle` has ended it by now. This holds also if something undid that.
            (run.step >= run.hand_overs).then_some(RunStop::Done)
        };
        if let Some(why) = ended {
            finish(tx, why)?;
            return Ok(None);
        }
        let step = run.step + 1;
        let passed = Passed {
            note: &request,
            author: &last.agent,
            reply: reply.raw(),
        };
        let next = || -> Result<std::result::Result<(Task, Route), RunStop>> {
            let room = rooms::load(&tx, &room_id)?;
            let Some((agent, &route)) = room
                .as_ref()
                .and_then(|room| room.relay.receiver(step))
                .and_then(|agent| routes.get_key_value(agent))
            else {
                return Ok(Err(RunStop::Refused));
            };
            if off(agent, route.0) {
                return Ok(Err(RunStop::RouteOff));
            }
            let nonce = || Ok(uuid::Uuid::new_v4().simple().to_string());
            let text = message(language, passed, nonce)?;
            if text.chars().count() > MAX_CHARS {
                return Ok(Err(RunStop::TooLong));
            }
            let options = AskOptions {
                room_id: Some(&room_id),
                source_task_id: Some(&last.id),
                ..Default::default()
            };
            // Both of these are found before anything is stored.
            match create(&tx, agent, route, &text, options) {
                Ok(task) => Ok(Ok((task, route))),
                Err(Error::RouteDisabled { .. }) => Ok(Err(RunStop::RouteOff)),
                Err(Error::TaskTooLong { .. }) => Ok(Err(RunStop::TooLong)),
                Err(err) => Err(err),
            }
        };
        match next()? {
            Ok((task, route)) => {
                join(&tx, &task, run_id, step)?;
                if let Err(err) = self.commit(tx, true, Some((&task.id, route))) {
                    if !stored(&conn, &task.id) {
                        self.lose(run_id);
                    }
                    return Err(err);
                }
                Ok(Some(task))
            }
            Err(why) => {
                finish(tx, why)?;
                Ok(None)
            }
        }
    }

    /// Ends the run unless it has ended, and returns its room. Once this has returned, no
    /// further task of the run is made.
    pub(crate) fn stop_run(&self, run_id: &str, why: RunStop) -> Result<Room> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let room_id: Option<String> = tx
            .query_row(
                "UPDATE runs SET stop = coalesce(stop, ?2) WHERE id = ?1 RETURNING room_id",
                params![run_id, why],
                |row| row.get(0),
            )
            .optional()?;
        let room = match room_id {
            Some(id) => rooms::load_with_run(&tx, &id)?,
            None => None,
        };
        let room = room.ok_or_else(|| Error::RunNotFound(run_id.to_owned()))?;
        self.commit(tx, true, None)
            .inspect_err(|_| self.lose(run_id))?;
        Ok(room)
    }

    /// What was going on when the daemon stopped is not taken up again.
    pub(super) fn end_interrupted_runs(&self) -> Result<()> {
        self.standalone()?.execute(
            "UPDATE runs SET stop = ?1 WHERE stop IS NULL",
            [RunStop::Restarted],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
