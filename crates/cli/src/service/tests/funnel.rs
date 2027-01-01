//! Uninstalling while Funnel may still forward to a job's port.

use super::*;

/// Installs pickle (port 18787), lets Tailscale answer `json` and tries to uninstall. Returns
/// the refusal, having checked that it came before the question and removed nothing.
fn refusal(json: &'static str) -> String {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.funnel = Some(Ok(json));
    rig.fake.take_calls();
    let before = rig.snapshot();
    let err = confirm_uninstall(&rig.service(), || panic!("asked to confirm")).unwrap_err();
    assert_eq!(rig.fake.take_calls(), [""; 0]);
    assert!(rig.snapshot() == before);
    format!("{err:#}")
}

#[test]
fn forwarded_paths_are_named_and_refused_before_the_question() {
    let err = refusal(
        r#"{"TCP":{"443":{"HTTPS":true}},
            "Web":{"pub.example.ts.net:443":{"Handlers":{
                "/v1":{"Proxy":"http://127.0.0.1:18787/v1"},
                "/mcp":{"Proxy":"http://127.0.0.1:9/mcp"}}}},
            "AllowFunnel":{"pub.example.ts.net:443":true}}"#,
    );
    assert!(
        err.contains("https://pub.example.ts.net:443/v1 -> http://127.0.0.1:18787/v1"),
        "{err}"
    );
    assert!(!err.contains("/mcp"), "{err}");
}

#[test]
fn foreground_and_tcp_forwards_count() {
    let foreground = refusal(
        r#"{"Foreground":{"session":{"TCP":{"443":{"HTTPS":true}},
            "Web":{"pub.example.ts.net:443":{"Handlers":{"/":{"Proxy":"http://localhost:18787"}}}},
            "AllowFunnel":{"pub.example.ts.net:443":true}}}}"#,
    );
    assert!(
        foreground.contains("pub.example.ts.net:443/"),
        "{foreground}"
    );
    let tcp = refusal(
        r#"{"TCP":{"10000":{"TCPForward":"127.0.0.1:18787","TerminateTLS":"pub.example.ts.net"}},
            "AllowFunnel":{"pub.example.ts.net:10000":true}}"#,
    );
    assert!(tcp.contains("tcp://pub.example.ts.net:10000"), "{tcp}");
}

#[test]
fn uninstall_asks_when_nothing_public_reaches_a_job_or_tailscale_cannot_tell() {
    for answer in [
        Ok("{}"),
        // Served to the tailnet only.
        Ok(r#"{"Web":{"a.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:18787"}}}}}"#),
        // Public, but to another port and to another machine.
        Ok(r#"{"Web":{"a.ts.net:443":{"Handlers":{
                "/a":{"Proxy":"http://127.0.0.1:9"},"/b":{"Proxy":"http://10.0.0.2:18787"}}}},
               "AllowFunnel":{"a.ts.net:443":true}}"#),
        Ok("not json"),
        Ok(r#"{"SomethingNew":{}}"#),
        Err("Tailscale was not found"),
    ] {
        let mut rig = Rig::new();
        rig.install(&["pickle"]).unwrap();
        rig.fake.funnel = Some(answer);
        let mut asked = false;
        confirm_uninstall(&rig.service(), || {
            asked = true;
            Ok(true)
        })
        .unwrap();
        assert!(asked, "{answer:?}");
        assert_eq!(rig.plists(), 0, "{answer:?}");
    }
}

#[test]
fn only_an_unknown_or_missing_answer_is_reported_as_unchecked() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    for (answer, unchecked) in [
        (Ok("{}"), false),
        (Ok(r#"{"SomethingNew":{}}"#), true),
        (Err("Tailscale was not found"), true),
    ] {
        rig.fake.funnel = Some(answer);
        let note = rig.service().funnel_check().unwrap();
        assert_eq!(note.is_some(), unchecked, "{answer:?}: {note:?}");
    }
}
