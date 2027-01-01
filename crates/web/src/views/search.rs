//! Search over past messages. Approval events are left out of the query, so their text can
//! neither be shown nor be probed by searching for it.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use maud::{Html, html};
use nunchi_core::model::{EventKind, HistoryQuery};
use nunchi_core::text::ExternalText;
use serde::Deserialize;

use super::layout::{Section, shell};
use super::{empty, failure, fragment, query_value, time, unavailable};
use crate::data::{self, Unavailable};
use crate::{App, Lang};
use axum::Extension;

const EXCERPT_CHARS: usize = 240;
const EXCERPT_LEAD: usize = 60;

#[derive(Deserialize)]
pub(crate) struct SearchQuery {
    #[serde(default)]
    q: String,
}

async fn results(lang: Lang, app: &App, search: &str) -> Result<Html, Unavailable> {
    let events = data::history(
        &app.client,
        HistoryQuery {
            search: Some(search.to_owned()),
            limit: 100,
            ..Default::default()
        },
    )
    .await?;
    let base = &app.secrets.base;
    Ok(html! {
        p class="hint" role="status" {
            @match lang {
                Lang::Ko => { "결과 " (events.len()) "개" @if events.len() == 100 { " (최근 것만)" } },
                Lang::En => { (events.len()) @if events.len() == 1 { " result" } @else { " results" }
                    @if events.len() == 100 { " (most recent only)" } },
            }
        }
        @if events.is_empty() {
            (empty(lang.bound("찾은 대화가 없어. 다른 말로 찾아 봐.", "No matches. Try another search term."), None))
        }
        ol class="timeline" {
            @for event in events.iter().rev() {
                li {
                    div class="meta" {
                        span class="who" { (event.agent) }
                        (time(event.ts_ms))
                        a id={ "result-task-" (event.seq) } href={ (base) "/task?id=" (query_value(&event.task_id)) } { (lang.t("작업 보기", "View task")) }
                    }
                    @match (event.kind, &event.text) {
                        (EventKind::Failed, Some(text)) => (failure(lang, &excerpt(text.raw(), search))),
                        // The recorded text of a lost lease is the hub's own note.
                        (EventKind::LeaseExpired, _) => div class="text" { (lang.t("답이 없어서 다시 대기했어.", "No response. The task was queued again.")) },
                        (_, Some(text)) => div class="text" { (excerpt(text.raw(), search).shown()) },
                        (_, None) => {},
                    }
                }
            }
        }
    })
}

/// The part of a long message around the first match; the task page has all of it.
fn excerpt(text: &str, search: &str) -> ExternalText {
    let fold = |ch: char| ch.to_lowercase().next();
    let chars: Vec<char> = text.chars().collect();
    let wanted: Vec<_> = search.chars().map(fold).collect();
    let found = chars
        .windows(wanted.len())
        .position(|window| window.iter().map(|ch| fold(*ch)).eq(wanted.iter().copied()));
    let start = found.unwrap_or(0).saturating_sub(EXCERPT_LEAD);
    let end = chars
        .len()
        .min(start + EXCERPT_CHARS.max(wanted.len() + EXCERPT_LEAD));
    let mut out = String::from(if start > 0 { "…" } else { "" });
    out.extend(&chars[start..end]);
    if end < chars.len() {
        out.push('…');
    }
    out.into()
}

pub(crate) async fn page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<SearchQuery>,
) -> Html {
    let base = &app.secrets.base;
    let search = query.q.trim();
    // Polled like the other pages, so a failed search recovers by itself.
    let found = if search.is_empty() {
        empty(
            lang.bound(
                "지난 대화에서 찾을 말을 적어.",
                "Enter a term to search past conversations.",
            ),
            None,
        )
    } else {
        let results = results(lang, &app, search).await;
        html! {
            div id="live" data-poll data-read[results.is_ok()]
                hx-get={ (base) "/part/search?q=" (query_value(search)) }
                hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
                (results.unwrap_or_else(|why| unavailable(lang, &why)))
            }
        }
    };
    let body = html! {
        form class="search" role="search" method="get" action={ (base) "/search" } {
            label for="q" { (lang.t("검색어", "Term")) }
            input type="search" id="q" name="q" value=(query.q) placeholder=(lang.t("예: 회의록", "e.g. notes"));
            button type="submit" { (lang.t("검색", "Search")) }
        }
        (found)
    };
    shell(lang, &app, Section::Search, lang.t("검색", "Search"), body).await
}

pub(crate) async fn part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<SearchQuery>,
) -> Response {
    let search = query.q.trim();
    if search.is_empty() {
        return fragment(
            lang,
            Ok(empty(
                lang.bound(
                    "지난 대화에서 찾을 말을 적어.",
                    "Enter a term to search past conversations.",
                ),
                None,
            )),
        );
    }
    fragment(lang, results(lang, &app, search).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_keeps_the_match_of_a_long_message() {
        let text = format!("{}Needle{}", "가".repeat(500), "나".repeat(500));
        let excerpted = excerpt(&text, "needle");
        let cut = excerpted.raw();
        assert!(cut.starts_with('…') && cut.ends_with('…') && cut.contains("Needle"));
        assert_eq!(cut.chars().count(), EXCERPT_CHARS + 2);
        assert_eq!(excerpt("짧은 글", "글"), "짧은 글");
        assert_eq!(excerpt("", "x"), "");
    }
}
