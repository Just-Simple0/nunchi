//! Text for tool responses. Ids, states and timestamps stay outside the fence; every
//! string an agent produced or the ledger stored goes inside it. Approval details
//! (question, options, key) can hold payment data or one-time codes and MCP cannot
//! answer them, so they are omitted rather than fenced.

use std::fmt::Write;

use nunchi_core::ipc::ApprovalPage;
use nunchi_core::model::{AgentInfo, Delivery, Event, EventKind, Task, TaskState};

use crate::fence::Fence;

pub(crate) fn agents(agents: &[AgentInfo]) -> String {
    if agents.is_empty() {
        return "no agents registered".into();
    }
    let mut out = String::new();
    for agent in agents {
        let caps = agent.capabilities;
        let _ = write!(
            out,
            "{}\tdelivery={} transport={} wakeable={} files={} approvals={}",
            agent.id,
            caps.delivery.as_str(),
            caps.transport.as_str(),
            caps.wakeable,
            caps.files,
            caps.approvals
        );
        if let Some(note) = pickup_note(agent) {
            out.push('\t');
            out.push_str(&note);
        }
        out.push('\n');
    }
    out
}

pub(crate) fn pickup_note(agent: &AgentInfo) -> Option<String> {
    if agent.capabilities.wakeable && agent.capabilities.delivery != Delivery::Inbound {
        return None;
    }
    let mut note = String::from(
        "A reply waits until the agent checks in on its own schedule; check back later with get_result.",
    );
    if let Some(schedule) = agent.check_in {
        let _ = write!(
            note,
            " Minimum check-in interval: {} minutes; if the daily quota is exhausted, checks resume after {:02}:00.",
            schedule.minimum_minutes, schedule.quota_reset_hour
        );
    }
    Some(note)
}

/// The notes come first, because a client may cut the end of a long response.
pub(crate) fn task(task: &Task, notes: &[String], fence: &Fence) -> String {
    let mut out = format!(
        "task {}\nagent: {}\nstate: {}\ncreated_ms: {}\nupdated_ms: {}",
        task.id,
        task.agent,
        task.state.as_str(),
        task.created_ms,
        task.updated_ms,
    );
    let own = [
        unfinished_note(task.state),
        task.maybe_handled.then_some(MAYBE_HANDLED_NOTE),
    ];
    for note in notes
        .iter()
        .map(String::as_str)
        .chain(own.into_iter().flatten())
    {
        let _ = write!(out, "\nnote: {note}");
    }
    let _ = write!(out, "\nprompt:\n{}", fence.wrap(&task.prompt));
    if let Some(result) = &task.result {
        let _ = write!(out, "\nresult:\n{}", fence.wrap(result));
    }
    if let Some(error) = &task.error {
        let _ = write!(out, "\nerror:\n{}", fence.wrap(error));
    }
    out
}

const MAYBE_HANDLED_NOTE: &str = "the agent picked this task up before it failed and may have \
     done part of it; check what was already done (calls, messages, bookings, payments) before \
     submitting it again.";

fn unfinished_note(state: TaskState) -> Option<&'static str> {
    match state {
        TaskState::Completed | TaskState::Failed => None,
        TaskState::Submitted | TaskState::Working => Some(
            "the task is not finished yet; call get_result again with this task_id \
             (wait_secs up to 50).",
        ),
        TaskState::InputRequired => Some(
            "the task is not finished: the agent asked the user to pick an answer. The user \
             must answer in the agent's own app (see list_approvals); then call get_result again.",
        ),
        TaskState::AwaitingApproval => Some(
            "the task is not finished: the agent is waiting for a human to approve or confirm \
             in the agent's own app. A human must answer it there; nunchi cannot. Call \
             get_result again later.",
        ),
    }
}

const APPROVAL_DETAILS_HIDDEN: &str = "(approval details are shown only in the agent's app)";

/// Event kinds whose ledger text is approval detail: the question, or the agent's key.
pub(crate) const HIDDEN_KINDS: [EventKind; 2] = [EventKind::Approval, EventKind::ApprovalResolved];

/// Shorter than a task's own fields, because one call can return a hundred events.
const MAX_EVENT_CHARS: usize = 2_000;

fn hides_text(kind: EventKind) -> bool {
    HIDDEN_KINDS.contains(&kind)
}

pub(crate) fn events(events: &[Event], fence: &Fence) -> String {
    if events.is_empty() {
        return "no events".into();
    }
    let mut out = String::new();
    for event in events {
        let _ = writeln!(
            out,
            "event {} task {} agent {} kind {} ts_ms {}\n{}",
            event.seq,
            event.task_id,
            event.agent,
            event.kind.as_str(),
            event.ts_ms,
            if hides_text(event.kind) {
                APPROVAL_DETAILS_HIDDEN.to_owned()
            } else {
                fence.wrap_up_to(MAX_EVENT_CHARS, &event.text)
            }
        );
    }
    out
}

pub(crate) fn approvals(page: &ApprovalPage) -> String {
    if page.list.is_empty() {
        return "no approvals".into();
    }
    let mut out = String::new();
    for approval in &page.list {
        let _ = writeln!(
            out,
            "approval {}\ntask: {}\nagent: {}\nkind: {}\nstate: {}\noptions: {}\n\
             created_ms: {}\nupdated_ms: {}",
            approval.id,
            approval.task_id,
            approval.agent,
            approval.kind.as_str(),
            approval.state.as_str(),
            approval.options.len(),
            approval.created_ms,
            approval.updated_ms
        );
    }
    if page.partial {
        let _ = writeln!(
            out,
            "[truncated] {} approvals are shown, pending ones first and then the newest; there \
             are more.",
            page.list.len()
        );
    }
    out.push_str(
        "A human must answer these in the agent's own app, the only place their details are \
         shown; nunchi's MCP tools cannot answer them.",
    );
    out
}
