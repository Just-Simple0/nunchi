//! Waiting, on a paused clock with scripted reads instead of a socket.

use std::sync::OnceLock;

use super::*;
use crate::slack::failure::{Failure, retrying};

/// Follows a thread whose contents depend on the seconds passed, and notes when it finished.
struct Scripted {
    settings: Settings,
    read: fn(u64) -> Option<Vec<&'static str>>,
    finished: Arc<OnceLock<u64>>,
}

#[async_trait]
impl Provider for Scripted {
    fn id(&self) -> &str {
        "dots"
    }

    fn capabilities(&self) -> Capabilities {
        Slack::new(
            "dots",
            settings(""),
            Arc::new(MemoryStore::default()),
            Path::new("/"),
        )
        .capabilities()
    }

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        let start = Instant::now();
        let deadline = start + self.settings.max_wait;
        let thread = Thread::new("[nunchi:done 0123]".into(), self.settings.quiet);
        let result = follow(&self.settings, deadline, thread, &sink, || async move {
            let Some(texts) = (self.read)(start.elapsed().as_secs()) else {
                return std::future::pending().await;
            };
            let texts = texts.into_iter().enumerate();
            Ok(texts
                .map(|(i, text)| (i.to_string(), text.to_owned()))
                .collect())
        })
        .await;
        self.finished.set(start.elapsed().as_secs()).unwrap();
        result
    }
}

async fn follow_script(read: fn(u64) -> Option<Vec<&'static str>>) -> (Task, Hub, u64) {
    let finished = Arc::new(OnceLock::new());
    let provider = Scripted {
        settings: settings("quiet_secs=120\nmax_wait_secs=600"),
        read,
        finished: Arc::clone(&finished),
    };
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let hub = Hub::new(ledger, vec![Arc::new(provider)]).unwrap();
    let task = hub.submit("dots", "go").await.unwrap();
    let task = hub
        .wait(&task.id, Duration::from_secs(10_000))
        .await
        .unwrap();
    (task, hub, *finished.get().unwrap())
}

#[tokio::test(start_paused = true)]
async fn unmarked_answer_completes_after_the_quiet_time() {
    let (task, hub, finished) = follow_script(|second| {
        Some(if second < 50 {
            vec![]
        } else {
            vec!["checking...", "answer"]
        })
    })
    .await;
    assert_eq!(task.result.as_ref().map(|text| text.raw()), Some("answer"));
    assert_eq!(finished, 50 + 120);
    let kinds: Vec<_> = events(&hub).await.into_iter().skip(1).collect();
    assert_eq!(
        kinds,
        [
            (EventKind::Progress, "checking...".into()),
            (EventKind::Progress, "answer".into()),
            (EventKind::Reply, "answer".into()),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn no_answer_fails_at_the_deadline_even_during_a_stuck_read() {
    for read in [|_| Some(vec![]), |second| (second < 100).then(Vec::new)] {
        let (task, _, finished) = follow_script(read).await;
        assert_eq!(task.state, TaskState::Failed);
        assert_eq!(finished, 600);
    }
}

#[tokio::test(start_paused = true)]
async fn unfinished_text_is_kept_when_time_runs_out() {
    let (task, hub, finished) = follow_script(|second| {
        (second < 100).then(|| if second < 95 { vec![] } else { vec!["par"] })
    })
    .await;
    assert_eq!(task.state, TaskState::Failed);
    assert_eq!(finished, 600);
    assert_eq!(events(&hub).await[1], (EventKind::Progress, "par".into()));
}

#[tokio::test(start_paused = true)]
async fn rate_limits_are_waited_out_and_other_failures_retried_a_few_times() {
    let limited = Duration::from_secs(40);
    let start = Instant::now();
    let mut calls = 0;
    // Rate limits do not use up the retries.
    let result = retrying(0, || {
        calls += 1;
        std::future::ready(if calls < 4 {
            Err(Failure::RateLimited(limited))
        } else {
            Ok(calls)
        })
    })
    .await;
    assert_eq!(result, Ok(4));
    assert_eq!(start.elapsed(), limited * 3);

    for (failure, expected) in [
        (|| Failure::Unknown("HTTP 502".into()), 6),
        (|| Failure::Unreachable, 6),
        (|| Failure::Refused("invalid_auth".into()), 1),
    ] as [(fn() -> Failure, u32); 3]
    {
        let mut calls = 0;
        let result: Result<(), _> = retrying(5, || {
            calls += 1;
            std::future::ready(Err(failure()))
        })
        .await;
        assert_eq!(result, Err(failure()));
        assert_eq!(calls, expected);
    }
}
