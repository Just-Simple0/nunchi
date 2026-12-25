//! Bounds on what one tool call returns and on how long it may take.

use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::time::Instant;

/// Whether the last fenced text is followed by the notice that it was cut.
fn cut(text: &str) -> bool {
    let (_, outside) = text.rsplit_once("</untrusted-agent-data").unwrap();
    outside.contains("\n[truncated] ")
}

#[tokio::test]
async fn long_agent_text_is_cut_and_the_notice_stays_outside_the_fence() {
    let daemon = start_daemon().await;
    timeout(Duration::from_secs(10), async {
        let mcp = connect(Client::new(daemon.socket.clone())).await;
        let prompt = "가".repeat(20_001);
        let args = json!({"agent": "echo", "prompt": prompt, "wait_secs": 5});
        let (error, sent) = call(&mcp, "send_task", args).await;
        assert!(!error && sent.contains("state: completed"));
        let shown = "가".repeat(20_000);
        assert!(fenced(&sent, &shown), "the prompt keeps its first part");
        assert!(sent.contains("\n[truncated] the first 20000 of 20001 characters"));
        let shown = format!("echo: {}", "가".repeat(20_000 - 6));
        assert!(fenced(&sent, &shown), "the result keeps its first part");
        assert!(cut(&sent));

        let (error, history) = call(&mcp, "get_history", json!({"limit": 1})).await;
        let shown = format!("echo: {}", "가".repeat(2_000 - 6));
        assert!(!error && fenced(&history, &shown) && cut(&history));

        let prompt = "가".repeat(20_000 - 6);
        let args = json!({"agent": "echo", "prompt": prompt, "wait_secs": 5});
        let (_, whole) = call(&mcp, "send_task", args).await;
        assert!(fenced(&whole, &format!("echo: {prompt}")));
        assert!(!whole.contains("[truncated]"));

        let args = json!({"agent": "x".repeat(30_000), "prompt": "x"});
        let (error, unknown) = call(&mcp, "send_task", args).await;
        assert!(error && cut(&unknown) && unknown.len() < 21_000);
        mcp.cancel().await.unwrap();
    })
    .await
    .expect("MCP scenario timed out");
    daemon.stop().await;
}

#[tokio::test]
async fn approvals_are_listed_a_page_at_a_time() {
    let daemon = start_daemon().await;
    timeout(Duration::from_secs(20), async {
        let mcp = connect(Client::new(daemon.socket.clone())).await;
        for _ in 0..21 {
            let args = json!({"agent": "payer", "prompt": "pay", "wait_secs": 5});
            let (error, paid) = call(&mcp, "send_task", args).await;
            assert!(!error && paid.contains("state: completed"), "{paid}");
        }
        for (args, shown, partial) in [
            (json!({"all": true}), 20, true),
            (json!({"all": true, "limit": 0}), 1, true),
            (json!({"all": true, "limit": 21}), 21, false),
            (json!({"all": true, "limit": 9999}), 21, false),
            (json!({}), 0, false),
        ] {
            let (error, listed) = call(&mcp, "list_approvals", args.clone()).await;
            assert!(!error, "{listed}");
            let rows = listed.matches("\nkind: card\n").count();
            assert_eq!(
                (rows, listed.contains("[truncated] ")),
                (shown, partial),
                "{args}"
            );
        }
        mcp.cancel().await.unwrap();
    })
    .await
    .expect("MCP scenario timed out");
    daemon.stop().await;
}

/// Answers one connection per reply body, then accepts nothing more but keeps the socket.
fn scripted(listener: UnixListener, bodies: Vec<Value>) {
    tokio::spawn(async move {
        for body in bodies {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .await
                .unwrap();
            let reply = format!("{}\n", json!({"v": 3, "body": body}));
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
        std::future::pending::<()>().await;
        drop(listener);
    });
}

fn submitted() -> Value {
    json!({"type": "task", "data": {
        "id": "t-1", "agent": "echo", "prompt": "x", "state": "submitted",
        "result": null, "error": null, "created_ms": 1, "updated_ms": 1,
    }})
}

#[tokio::test(start_paused = true)]
async fn a_silent_daemon_cannot_hold_a_tool_call_past_its_wait_and_margin() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let _listener = UnixListener::bind(&socket).unwrap();
    let mcp = connect(Client::new(socket)).await;
    for (tool, args, seconds) in [
        ("list_agents", json!({}), 8),
        ("get_status", json!({"task_id": "t-1"}), 8),
        ("get_result", json!({"task_id": "t-1"}), 8),
        (
            "get_result",
            json!({"task_id": "t-1", "wait_secs": 999}),
            58,
        ),
        ("get_history", json!({}), 8),
        ("list_approvals", json!({}), 8),
        ("send_task", json!({"agent": "echo", "prompt": "x"}), 8),
    ] {
        let start = Instant::now();
        let limit = Duration::from_secs(seconds);
        let (error, text) = timeout(limit * 2, call(&mcp, tool, args))
            .await
            .unwrap_or_else(|_| panic!("{tool} hung"));
        assert!(error && text.contains("did not answer in time"), "{text}");
        let took = start.elapsed();
        assert!(
            took >= limit && took < limit + Duration::from_secs(1),
            "{tool}: {took:?}"
        );
        assert_eq!(
            text.contains("may have been submitted"),
            tool == "send_task",
            "{text}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_daemon_that_stalls_after_accepting_a_task_still_gives_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    scripted(UnixListener::bind(&socket).unwrap(), vec![submitted()]);
    let mcp = connect(Client::new(socket)).await;
    let start = Instant::now();
    let args = json!({"agent": "echo", "prompt": "x", "wait_secs": 50});
    let (_, text) = timeout(Duration::from_secs(120), call(&mcp, "send_task", args))
        .await
        .expect("send_task hung");
    assert!(start.elapsed() < Duration::from_secs(60));
    assert!(text.starts_with("task t-1\n"), "{text}");
    assert!(text.contains("do not send it again"), "{text}");
}

#[tokio::test]
async fn an_older_daemon_leads_to_restart_advice_outside_the_fence() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let refusal = "malformed request: unknown field `limit`, expected `all`";
    let bodies = vec![json!({"type": "error", "data": refusal})];
    scripted(UnixListener::bind(&socket).unwrap(), bodies);
    timeout(Duration::from_secs(10), async {
        let mcp = connect(Client::new(socket)).await;
        let (error, text) = call(&mcp, "list_approvals", json!({})).await;
        assert!(error && text.contains("restart the daemon"), "{text}");
        assert!(!text.contains("untrusted-agent-data"), "{text}");
    })
    .await
    .expect("MCP scenario timed out");
}
