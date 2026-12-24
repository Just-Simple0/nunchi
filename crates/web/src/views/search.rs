//! Search over past messages. Approval events are left out of the query, so their text can
//! neither be shown nor be probed by searching for it.

use std::sync::Arc;

use axum::extract::{Query, State};
use maud::{Html, html};
use nunchi_core::model::{EventKind, HistoryQuery};
use serde::Deserialize;

use super::layout::{Section, shell};
use super::{empty, query_value, time, unavailable};
use crate::App;
use crate::data::{self, Unavailable};

const EXCERPT_CHARS: usize = 240;
const EXCERPT_LEAD: usize = 60;

#[derive(Deserialize)]
pub(crate) struct SearchQuery {
    #[serde(default)]
    q: String,
}

async fn results(app: &App, search: &str) -> Result<Html, Unavailable> {
    let events = data::history(
        &app.client,
        HistoryQuery {
            agent: None,
            search: Some(search.to_owned()),
            limit: 100,
            exclude_kinds: vec![EventKind::Approval, EventKind::ApprovalResolved],
        },
    )
    .await?;
    let base = &app.secrets.base;
    Ok(html! {
        p class="hint" role="status" { "결과 " (events.len()) "개" @if events.len() == 100 { " (최근 것만)" } }
        ol class="timeline" {
            @for event in events.iter().rev() {
                li {
                    div class="meta" {
                        span class="who" { (event.agent) }
                        (time(event.ts_ms))
                        a href={ (base) "/task?id=" (query_value(&event.task_id)) } { "작업 보기" }
                    }
                    div class="text" { (excerpt(&event.text, search)) }
                }
            }
        }
    })
}

/// The part of a long message around the first match; the task page has all of it.
fn excerpt(text: &str, search: &str) -> String {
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
    out
}

pub(crate) async fn page(State(app): State<Arc<App>>, Query(query): Query<SearchQuery>) -> Html {
    let base = &app.secrets.base;
    let search = query.q.trim();
    let found = if search.is_empty() {
        empty("지난 대화에서 찾을 말을 적어.")
    } else {
        results(&app, search)
            .await
            .unwrap_or_else(|why| unavailable(&why))
    };
    let body = html! {
        form class="search" role="search" method="get" action={ (base) "/search" } {
            label class="sr" for="q" { "검색어" }
            input type="search" id="q" name="q" value=(query.q) placeholder="검색어";
            button type="submit" { "검색" }
        }
        (found)
    };
    shell(&app, Section::Search, "검색", body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_keeps_the_match_of_a_long_message() {
        let text = format!("{}Needle{}", "가".repeat(500), "나".repeat(500));
        let cut = excerpt(&text, "needle");
        assert!(cut.starts_with('…') && cut.ends_with('…') && cut.contains("Needle"));
        assert_eq!(cut.chars().count(), EXCERPT_CHARS + 2);
        assert_eq!(excerpt("짧은 글", "글"), "짧은 글");
        assert_eq!(excerpt("", "x"), "");
    }
}
