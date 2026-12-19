//! Text for tool responses. Ids, states and timestamps stay outside the fence; every
//! string an agent produced or the ledger stored goes inside it.

use std::fmt::Write;

use nunchi_core::model::{AgentInfo, Approval, Delivery, Event, Task, TaskState};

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
        if !(caps.wakeable && replies_while_waiting(caps.delivery)) {
            out.push_str(
                "\t(picks tasks up on its own schedule: a reply may never arrive within a wait; \
                 check back later with get_result)",
            );
        }
        out.push('\n');
    }
    out
}

fn replies_while_waiting(delivery: Delivery) -> bool {
    match delivery {
        Delivery::Sync | Delivery::Poll | Delivery::Push => true,
        Delivery::Inbound => false,
    }
}

pub(crate) fn task(task: &Task, fence: &Fence) -> String {
    let mut out = format!(
        "task {}\nagent: {}\nstate: {}\ncreated_ms: {}\nupdated_ms: {}\nprompt:\n{}",
        task.id,
        task.agent,
        task.state.as_str(),
        task.created_ms,
        task.updated_ms,
        fence.wrap(&task.prompt)
    );
    if let Some(result) = &task.result {
        let _ = write!(out, "\nresult:\n{}", fence.wrap(result));
    }
    if let Some(error) = &task.error {
        let _ = write!(out, "\nerror:\n{}", fence.wrap(error));
    }
    if let Some(note) = unfinished_note(task.state) {
        let _ = write!(out, "\nnote: {note}");
    }
    out
}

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
            fence.wrap(&event.text)
        );
    }
    out
}

pub(crate) fn approvals(approvals: &[Approval], fence: &Fence) -> String {
    if approvals.is_empty() {
        return "no approvals".into();
    }
    let mut out = String::new();
    for approval in approvals {
        let _ = write!(
            out,
            "approval {}\ntask: {}\nagent: {}\nkind: {}\nstate: {}\ncreated_ms: {}\n\
             updated_ms: {}\nkey:\n{}\nquestion:\n{}\n",
            approval.id,
            approval.task_id,
            approval.agent,
            approval.kind.as_str(),
            approval.state.as_str(),
            approval.created_ms,
            approval.updated_ms,
            fence.wrap(&approval.key),
            fence.wrap(&approval.question)
        );
        for option in &approval.options {
            let _ = writeln!(out, "option:\n{}", fence.wrap(option));
        }
    }
    out.push_str("A human must answer these in the agent's own app; nunchi's MCP tools cannot.");
    out
}
