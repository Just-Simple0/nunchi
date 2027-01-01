//! The live overview. Only a Progress event can supply agent text here.
use maud::{Html, html};
use nunchi_core::ledger::overview::{ActiveTask, TaskGroup, TaskOverview};
use nunchi_core::model::TaskState;
use nunchi_core::text::reveal;

use super::{WAITING, no_tasks, rows};
use crate::data::Unavailable;
use crate::views::{query_value, state_badge};
use crate::{App, Lang};

pub(super) async fn overview(lang: Lang, app: &App) -> Result<Html, Unavailable> {
    let TaskOverview {
        waiting,
        open,
        finished,
    } = app.client.task_overview().await?;
    let base = &app.secrets.base;
    if waiting.tasks.is_empty() && open.tasks.is_empty() && finished.tasks.is_empty() {
        return Ok(no_tasks(lang, base));
    }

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
                                    (news(lang, task))
                                }
                            }
                        }
                    }
                }
                @if page.more {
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
            @if finished.more {
                div class="meta" {
                    a class="more" href={ (base) "/tasks?filter=completed" } { (lang.t("완료한 작업 모두 보기", "View all completed tasks")) }
                    a class="more" href={ (base) "/tasks?filter=failed" } { (lang.t("실패한 작업 모두 보기", "View all failed tasks")) }
                }
            }
        }
    })
}

fn heading<T>(title: &str, page: &TaskGroup<T>) -> Html {
    html! {
        h2 { (title) " " span class="hint" { (page.tasks.len()) @if page.more { "+" } } }
    }
}

fn news(lang: Lang, task: &ActiveTask) -> Html {
    html! {
        span class="meta" {
            (state_badge(lang, task.state))
            span class="who" { (task.agent) }
            time data-elapsed=(task.last_event_ms) {}
        }
        span class="preview" { (reveal(&task.preview)) }
        @if let Some(progress) = &task.progress {
            q dir="auto" { (reveal(&progress.text)) }
        } @else if !WAITING.contains(&task.state) {
            span class="hint" {
                @if task.state == TaskState::Submitted {
                    (lang.bound("비서가 가져가길 기다리고 있어.", "Waiting for the assistant to pick this up."))
                } @else {
                    (lang.bound("전달했어. 아직 진행 소식은 없어.", "Delivered. No progress updates yet."))
                }
                @if task.inbound {
                    " " (lang.bound("이 비서는 일이 끝날 때까지 소식이 없을 수 있어.", "This assistant may not send an update until it finishes."))
                }
            }
        }
        @if WAITING.contains(&task.state) {
            span class="hint warn" { (lang.bound("비서 앱에서 답해 줘.", "Respond in the assistant’s app.")) }
        }
    }
}
