//! Uninstalling while Funnel may still forward to a job's port.

use super::*;
use serde_json::{Value, json};

/// Claims nothing: Tailscale may not have been asked, or not understood.
const QUESTION: &str = "Have you closed the Funnel paths of these services? Uninstall?";

/// Installs pickle (port 18787), lets Tailscale answer `json` and tries to uninstall. Returns
/// the refusal, having checked that it came before the question and removed nothing.
fn refusal(json: &'static str) -> String {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.funnel = Some(Ok(json));
    rig.fake.take_calls();
    let before = rig.snapshot();
    let err = confirm_uninstall(&rig.service(), |_| panic!("asked to confirm")).unwrap_err();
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
        let mut asked = String::new();
        confirm_uninstall(&rig.service(), |question| {
            asked = question.to_owned();
            Ok(true)
        })
        .unwrap();
        assert_eq!(asked, QUESTION, "{answer:?}");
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

/// A public path whose target is `proxy`.
fn public_proxy(proxy: &str) -> &'static str {
    format!(
        r#"{{"Web":{{"a.ts.net:443":{{"Handlers":{{"/v1":{{"Proxy":"{proxy}"}}}}}}}},
            "AllowFunnel":{{"a.ts.net:443":true}}}}"#
    )
    .leak()
}

#[test]
fn every_way_of_writing_this_mac_is_refused() {
    for host in [
        "127.0.0.1",
        "127.9.9.9",
        "0.0.0.0",
        "localhost",
        "LocalHost",
        "localhost.",
        "[::1]",
        "[::]",
        "[::ffff:127.0.0.1]",
        "[::FFFF:7f00:1]",
    ] {
        let err = refusal(public_proxy(&format!("http://{host}:18787")));
        assert!(err.contains(host), "{host}: {err}");
    }
}

/// What the check says, without refusing, once Tailscale answers `json`.
fn note(rig: &mut Rig, json: &'static str) -> String {
    rig.fake.funnel = Some(Ok(json));
    rig.service().funnel_check().unwrap().unwrap_or_default()
}

#[test]
fn another_host_with_a_job_port_is_reported_as_unchecked() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    for host in ["10.0.0.2", "my-mac.local", "[fe80::1]", "127.1"] {
        let said = note(&mut rig, public_proxy(&format!("http://{host}:18787/v1")));
        assert!(said.contains("could not check"), "{host}: {said}");
        let path = format!("https://a.ts.net:443/v1 -> http://{host}:18787/v1");
        assert!(said.contains(&path), "{host}: {said}");
    }
    for elsewhere in ["http://10.0.0.2:9", "unix:/tmp/x.sock"] {
        assert_eq!(note(&mut rig, public_proxy(elsewhere)), "", "{elsewhere}");
    }
}

/// The labels of the server jobs whose port the check cannot know.
fn unknown_port(break_duet: fn(&Path)) {
    let mut rig = Rig::new();
    rig.install(&["pickle", "duet"]).unwrap();
    let service = rig.service();
    let duet = Job::Inbox("duet".into());
    let label = service.label(&duet);
    break_duet(&service.plist_path(&duet));
    let said = note(&mut rig, "{}");
    assert!(said.contains("could not check"), "{said}");
    assert!(said.contains(&label), "{said}");
    assert!(!said.contains("pickle"), "{said}");
    // The port that is known still refuses.
    rig.fake.funnel = Some(Ok(public_proxy("http://127.0.0.1:18787")));
    assert!(rig.service().funnel_check().is_err());
}

#[test]
fn loaded_job_without_a_plist_is_reported_as_unchecked() {
    unknown_port(|plist| std::fs::remove_file(plist).unwrap());
}

#[test]
fn plist_without_a_port_is_reported_as_unchecked() {
    unknown_port(|plist| std::fs::write(plist, "<plist/>").unwrap());
}

#[test]
fn no_known_port_at_all_is_not_a_passed_check() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    let pickle = Job::Inbox("pickle".into());
    std::fs::remove_file(rig.service().plist_path(&pickle)).unwrap();
    let said = note(&mut rig, "{}");
    assert!(said.contains("could not check"), "{said}");
}

/// A public path to pickle's port among other entries, one of them `odd`.
fn beside_a_known_path(odd: &str) -> &'static str {
    format!(
        r#"{{"Web":{{"a.ts.net:443":{{"Handlers":{{
                "/v1":{{"Proxy":"http://127.0.0.1:18787"}},"/odd":{odd}}}}},
                "b.ts.net:443":null,"c.ts.net:443":{{"Handlers":null}}}},
            "TCP":{{"443":{{"HTTPS":true}},"8443":null,"10000":{{"TCPForward":"localhost"}}}},
            "Foreground":{{"one":{{"Web":{{"d.ts.net:443":{{"Handlers":{{"/":{{"Proxy":":"}}}}}}}}}},"two":null}},
            "AllowFunnel":{{"a.ts.net:443":true,"a.ts.net:10000":true,"d.ts.net:443":true}}}}"#
    )
    .leak()
}

#[test]
fn an_odd_entry_does_not_hide_a_known_public_path() {
    for odd in [
        "null",
        r#"{"Proxy":"http://[::1]"}"#,
        r#"{"Proxy":"http://localhost"}"#,
        r#"{"Proxy":"localhost"}"#,
        r#"{"Proxy":"http://127.0.0.1:99999"}"#,
    ] {
        let err = refusal(beside_a_known_path(odd));
        assert!(err.contains("a.ts.net:443/v1 -> "), "{odd}: {err}");
    }
}

#[test]
fn foreground_inside_foreground_still_counts() {
    let err = refusal(
        r#"{"Foreground":{"one":{"Foreground":{"two":{
            "Web":{"a.ts.net:443":{"Handlers":{"/v1":{"Proxy":"http://127.0.0.1:18787"}}}},
            "AllowFunnel":{"a.ts.net:443":true}}}}}}"#,
    );
    assert!(err.contains("a.ts.net:443/v1"), "{err}");
}

#[test]
fn unreadable_target_on_a_public_path_is_named() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    for proxy in [
        "localhost",
        "http://127.0.0.1:99999",
        "http://10.0.0.2:port",
        "http://[::1",
        "http://",
        "ftp://localhost",
    ] {
        let said = note(&mut rig, public_proxy(proxy));
        let path = format!("https://a.ts.net:443/v1 -> {proxy}");
        assert!(said.contains(&path), "{proxy}: {said}");
    }
    let tcp = note(
        &mut rig,
        r#"{"TCP":{"10000":{"TCPForward":"localhost"}},"AllowFunnel":{"a.ts.net:10000":true}}"#,
    );
    assert!(tcp.contains("tcp://a.ts.net:10000 -> localhost"), "{tcp}");
    // Served to the tailnet only, so what it says does not matter.
    let private = r#"{"Web":{"a.ts.net:443":{"Handlers":{"/":{"Proxy":"localhost"}}}}}"#;
    assert_eq!(note(&mut rig, private), "");
}

#[test]
fn local_url_without_a_port_means_the_default_of_its_scheme() {
    let mut rig = Rig::new();
    let config = CONFIG.replace("18787", "443").replace("18788", "80");
    std::fs::write(rig.fake.home.join("config.toml"), config).unwrap();
    rig.install(&["pickle", "duet"]).unwrap();
    for proxy in [
        "https://localhost",
        "https+insecure://[::1]/v1",
        "http://127.0.0.1",
    ] {
        rig.fake.funnel = Some(Ok(public_proxy(proxy)));
        assert!(rig.service().funnel_check().is_err(), "{proxy}");
    }
}

#[test]
fn only_the_daemon_is_asked_about_without_claiming_anything() {
    let rig = Rig::new();
    rig.install(&[]).unwrap();
    let mut asked = String::new();
    confirm_uninstall(&rig.service(), |question| {
        asked = question.to_owned();
        Ok(true)
    })
    .unwrap();
    assert_eq!(asked, QUESTION);
}

/// A public path to `port` among other entries, with `key` of the object at `parent` replaced.
fn with_odd(port: u16, parent: &str, key: &str, value: Value) -> &'static str {
    let mut answer = json!({
        "TCP": {"443": {"HTTPS": true}},
        "Web": {
            "a.ts.net:443": {"Handlers": {
                "/v1": {"Proxy": format!("http://127.0.0.1:{port}")},
                "/x": {"Text": "hi"},
            }},
            "b.ts.net:443": {"Handlers": {}},
        },
        "Foreground": {"one": {}},
        "AllowFunnel": {"a.ts.net:443": true},
    });
    let parent = answer.pointer_mut(parent).unwrap();
    parent.as_object_mut().unwrap().insert(key.into(), value);
    answer.to_string().leak()
}

#[test]
fn what_is_not_understood_neither_hides_a_known_path_nor_passes_in_silence() {
    let handler = "/Web/a.ts.net:443/Handlers/~1x";
    let host = "/Web/b.ts.net:443";
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    for (parent, key, value) in [
        (handler, "NewField", json!(1)),
        (handler, "Proxy", Value::Null),
        (handler, "Proxy", json!(5)),
        (host, "NewField", json!(1)),
        (host, "Handlers", Value::Null),
        (host, "Handlers", json!([])),
        ("/TCP/443", "NewField", json!(1)),
        ("/TCP/443", "TCPForward", Value::Null),
        ("/TCP/443", "HTTPS", json!("yes")),
        ("/TCP", "x", json!({"TCPForward": "127.0.0.1:9"})),
        ("/Foreground/one", "NewField", json!(1)),
        ("/Foreground/one", "Web", Value::Null),
        ("/Foreground/one", "AllowFunnel", json!([])),
        ("", "NewField", json!(1)),
        ("", "TCP", Value::Null),
        ("", "Foreground", json!("x")),
    ] {
        let case = format!("{parent} {key} {value}");
        let said = note(&mut rig, with_odd(9, parent, key, value.clone()));
        assert!(said.contains("could not check"), "{case}: {said}");
        assert!(said.contains(key), "{case}: {said}");
        rig.fake.funnel = Some(Ok(with_odd(18787, parent, key, value)));
        let refused = rig.service().funnel_check().map_err(|err| err.to_string());
        assert!(
            refused
                .as_ref()
                .is_err_and(|err| err.contains("a.ts.net:443/v1")),
            "{case}: {refused:?}"
        );
    }
}

#[test]
fn path_of_a_host_without_a_plain_funnel_answer_is_named() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    for value in [json!("yes"), Value::Null] {
        let said = note(
            &mut rig,
            with_odd(18787, "/AllowFunnel", "a.ts.net:443", value),
        );
        assert!(said.contains("https://a.ts.net:443/v1 -> "), "{said}");
    }
    assert!(note(&mut rig, "[]").contains("unknown answer"));
}
