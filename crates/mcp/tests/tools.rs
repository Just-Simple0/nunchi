use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::{Client, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{ApprovalKind, ApprovalOutcome, Capabilities, Delivery, Transport};
use nunchi_core::provider::{
    ApprovalRequest, EventSink, OutboundTask, Provider, ProviderError, ProviderEvent,
};
use nunchi_mcp::NunchiMcp;
use nunchi_providers::Echo;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::timeout;

type McpClient = RunningService<RoleClient, ()>;

const SECRETS: [&str; 4] = ["card-key-77", "4111-1111", "OTP 987654", "approve-77"];

/// Reports a receipt number, asks for a payment approval carrying card details and the
/// same number, sees it answered, then replies.
struct Payer;

#[async_trait]
impl Provider for Payer {
    fn id(&self) -> &str {
        "payer"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Local,
            wakeable: true,
            files: false,
            approvals: true,
        }
    }

    async fn send(&self, _task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Progress("receipt 987654".into()))?;
        sink.emit(ProviderEvent::Approval(ApprovalRequest {
            key: SECRETS[0].into(),
            kind: ApprovalKind::Card,
            question: format!("Pay with {} ({})?", SECRETS[1], SECRETS[2]),
            options: vec![SECRETS[3].into(), "decline".into()],
        }))?;
        sink.emit(ProviderEvent::ApprovalResolved {
            key: SECRETS[0].into(),
            outcome: ApprovalOutcome::Answered,
        })?;
        sink.emit(ProviderEvent::Reply("paid".into()))
    }
}

async fn connect(client: Client) -> McpClient {
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let running = NunchiMcp::new(client).serve(server_io).await.unwrap();
        running.waiting().await.unwrap();
    });
    ().serve(client_io).await.unwrap()
}

/// Returns whether the call was a tool-level error, and its text content.
async fn call(mcp: &McpClient, tool: &'static str, args: Value) -> (bool, String) {
    let Value::Object(args) = args else {
        panic!("tool arguments must be an object")
    };
    let result = mcp
        .call_tool(CallToolRequestParams::new(tool).with_arguments(args))
        .await
        .unwrap();
    let text: Vec<&str> = result
        .content
        .iter()
        .filter_map(|block| block.as_text())
        .map(|text| text.text.as_str())
        .collect();
    (result.is_error == Some(true), text.join("\n"))
}

/// Whether `payload` appears alone inside a fence whose open and close tags share a nonce.
fn fenced(text: &str, payload: &str) -> bool {
    text.match_indices("<untrusted-agent-data nonce=\"")
        .any(|(at, open)| {
            let nonce = &text[at + open.len()..][..16];
            text[at..].starts_with(&format!(
                "{open}{nonce}\">\n{payload}\n</untrusted-agent-data nonce=\"{nonce}\">"
            ))
        })
}

#[tokio::test]
async fn six_tools_delegate_to_echo_through_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Echo), Arc::new(Payer)]).unwrap());
    let (stop, shutdown) = oneshot::channel();
    let running = tokio::spawn(server.run(hub, async move { shutdown.await.unwrap() }));

    timeout(Duration::from_secs(10), async {
        let mcp = connect(Client::new(socket)).await;
        let tools = mcp.list_all_tools().await.unwrap();
        let names: BTreeSet<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(
            names,
            BTreeSet::from([
                "list_agents",
                "send_task",
                "get_status",
                "get_result",
                "get_history",
                "list_approvals",
            ])
        );
        for tool in &tools {
            let read_only = tool.annotations.as_ref().and_then(|a| a.read_only_hint);
            assert_eq!(read_only, Some(tool.name != "send_task"), "{}", tool.name);
        }

        let (error, agents) = call(&mcp, "list_agents", json!({})).await;
        assert!(!error && agents.contains("echo\tdelivery=sync transport=local wakeable=true"));

        let (error, sent) = call(
            &mcp,
            "send_task",
            json!({"agent": "echo", "prompt": "안녕", "wait_secs": 5}),
        )
        .await;
        assert!(!error, "{sent}");
        assert!(
            sent.contains("state: completed") && fenced(&sent, "echo: 안녕"),
            "{sent}"
        );
        let task_id = sent.lines().next().unwrap().strip_prefix("task ").unwrap();

        let (error, status) = call(&mcp, "get_status", json!({"task_id": task_id})).await;
        assert!(!error && status.contains("state: completed"), "{status}");
        let (error, result) = call(
            &mcp,
            "get_result",
            json!({"task_id": task_id, "wait_secs": 999}),
        )
        .await;
        assert!(!error && fenced(&result, "echo: 안녕") && !result.contains("note:"));

        let (error, history) = call(&mcp, "get_history", json!({"search": "echo: 안녕"})).await;
        assert!(!error && history.contains(&format!("task {task_id} agent echo kind reply")));
        assert!(fenced(&history, "echo: 안녕"), "{history}");
        let (error, approvals) = call(&mcp, "list_approvals", json!({"all": true})).await;
        assert!(!error && approvals == "no approvals", "{approvals}");

        let args = json!({"agent": "payer", "prompt": "pay", "wait_secs": 5});
        let (error, paid) = call(&mcp, "send_task", args).await;
        assert!(!error && paid.contains("state: completed"), "{paid}");
        let (error, approvals) = call(&mcp, "list_approvals", json!({"all": true})).await;
        assert!(!error && approvals.contains("kind: card\nstate: answered\noptions: 2\n"));
        let (error, history) = call(&mcp, "get_history", json!({"agent": "payer"})).await;
        assert!(
            !error
                && history.contains("kind approval ")
                && history.contains("kind approval_resolved ")
        );
        for text in [&approvals, &history] {
            assert!(
                SECRETS.iter().all(|secret| !text.contains(secret)),
                "{text}"
            );
        }
        let args = json!({"search": "987654", "limit": 1});
        let (error, searched) = call(&mcp, "get_history", args).await;
        assert!(!error && fenced(&searched, "receipt 987654"), "{searched}");
        assert!(!searched.contains("kind approval"), "{searched}");

        let (error, unknown) =
            call(&mcp, "send_task", json!({"agent": "nobody", "prompt": "x"})).await;
        assert!(error && unknown.contains("unknown agent"), "{unknown}");
        let (error, missing) = call(&mcp, "get_status", json!({"task_id": "missing"})).await;
        assert!(error && missing.contains("not found"), "{missing}");
        mcp.cancel().await.unwrap();
    })
    .await
    .expect("MCP scenario timed out");
    stop.send(()).unwrap();
    running.await.unwrap().unwrap();
}

#[tokio::test]
async fn missing_daemon_is_a_tool_error_with_a_hint() {
    let dir = tempfile::tempdir().unwrap();
    timeout(Duration::from_secs(10), async {
        let mcp = connect(Client::new(nunchi_core::socket_path(dir.path()))).await;
        for (tool, args) in [
            ("list_agents", json!({})),
            ("send_task", json!({"agent": "echo", "prompt": "x"})),
            ("list_approvals", json!({})),
        ] {
            let (error, text) = call(&mcp, tool, args).await;
            assert!(error, "{tool}: {text}");
            assert!(text.contains("daemon is not running") && text.contains("`nunchi daemon`"));
        }
        mcp.cancel().await.unwrap();
    })
    .await
    .expect("MCP scenario timed out");
}
