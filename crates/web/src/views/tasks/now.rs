//! The live overview. Only a Progress event can supply agent text here.
use maud::{Html, html};
use nunchi_core::model::{AgentInfo, Delivery, TaskPage, TaskQuery, TaskState, TaskSummary};

use super::{OPEN, WAITING, no_tasks, rows};
use crate::data::{self, Unavailable};
use crate::views::{query_value, state_badge};
use crate::{App, Lang};

async fn recent(app: &App, states: &[TaskState]) -> Result<TaskPage, Unavailable> {
    data::tasks(
        &app.client,
        TaskQuery {
            states: states.to_vec(),
            with_progress: true,
            limit: 10,
            ..Default::default()
        },
    )
    .await
}

pub(super) async fn overview(lang: Lang, app: &App) -> Result<Html, Unavailable> {
    let mut waiting = recent(app, WAITING).await?;
    let mut open = recent(app, OPEN).await?;
    let finished = recent(app, &[TaskState::Completed, TaskState::Failed]).await?;
    let base = &app.secrets.base;
    if waiting.tasks.is_empty() && open.tasks.is_empty() && finished.tasks.is_empty() {
        return Ok(no_tasks(lang, base));
    }

    // A task may move between reads. Keep the later observation and one link id.
    let ended = |task: &TaskSummary| finished.tasks.iter().any(|row| row.id == task.id);
    open.tasks.retain(|task| !ended(task));
    waiting
        .tasks
        .retain(|task| !ended(task) && !open.tasks.iter().any(|row| row.id == task.id));
    let agents = app.client.agents().await?;
    Ok(html! {
        @for (page, title, key, more) in [
            (&waiting, lang.t("내 확인 필요", "Needs attention"), "waiting", lang.t("확인할 작업 모두 보기", "View all tasks needing attention")),
            (&open, lang.t("진행 중", "In progress"), "open", lang.t("진행 중인 작업 모두 보기", "View all open tasks")),
        ] {
            section {
                (heading(title, page))
                @if page.tasks.is_empty() {
                    p class="hint" { (lang.t("해당하는 작업이 없어.", "No tasks here.")) }
                } @else {
                    ul class="activity" {
                        @for task in &page.tasks {
                            li {
                                a id={ "task-" (task.id) } href={ (base) "/task?id=" (query_value(&task.id)) } {
                                    (news(lang, task, &agents)?)
                                }
                            }
                        }
                    }
                }
                @if page.next.is_some() {
                    a class="more" href={ (base) "/tasks?filter=" (key) } { (more) }
                }
            }
        }
        section {
            (heading(lang.t("최근 끝남", "Recently finished"), &finished))
            @if finished.tasks.is_empty() {
                p class="hint" { (lang.t("아직 끝난 작업이 없어.", "No tasks have finished yet.")) }
            } @else {
                (rows(lang, base, &finished.tasks))
            }
            @if finished.next.is_some() {
                div class="meta" {
                    a class="more" href={ (base) "/tasks?filter=completed" } { (lang.t("완료한 작업 모두 보기", "View all completed tasks")) }
                    a class="more" href={ (base) "/tasks?filter=failed" } { (lang.t("실패한 작업 모두 보기", "View all failed tasks")) }
                }
            }
        }
    })
}

fn heading(title: &str, page: &TaskPage) -> Html {
    html! {
        h2 { (title) " " span class="hint" { (page.tasks.len()) @if page.next.is_some() { "+" } } }
    }
}

fn news(lang: Lang, task: &TaskSummary, agents: &[AgentInfo]) -> Result<Html, Unavailable> {
    let activity = task.activity.as_ref().ok_or(Unavailable::Outdated)?;
    let inbound = agents
        .iter()
        .any(|agent| agent.id == task.agent && agent.capabilities.delivery == Delivery::Inbound);
    Ok(html! {
        span class="meta" {
            (state_badge(lang, task.state))
            span class="who" { (task.agent) }
            time data-elapsed=(activity.last_event_ms) {}
        }
        span class="preview" { (task.preview) }
        @if let Some(progress) = &activity.progress {
            q dir="auto" { (progress.text) }
        } @else if !WAITING.contains(&task.state) {
            span class="hint" {
                @if task.state == TaskState::Submitted {
                    (lang.bound("비서가 가져가길 기다리고 있어.", "Waiting for the assistant to pick this up."))
                } @else {
                    (lang.bound("전달했어. 아직 진행 소식은 없어.", "Delivered. No progress updates yet."))
                }
                @if inbound {
                    " " (lang.bound("이 비서는 일이 끝날 때까지 소식이 없을 수 있어.", "This assistant may not send an update until it finishes."))
                }
            }
        }
        @if WAITING.contains(&task.state) {
            span class="hint warn" { (lang.bound("비서 앱에서 답해 줘.", "Respond in the assistant’s app.")) }
        }
    })
}
