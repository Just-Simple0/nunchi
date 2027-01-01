//! Uninstalling while Tailscale may still forward to a job's port.

use super::*;

/// Claims nothing: Tailscale may not have been asked, or not answered.
const QUESTION: &str = "Have you closed the Funnel paths of these services? Uninstall?";

/// Answers that mention `PORT`: the shapes of Tailscale's `ipn.ServeConfig`, then ones it lacks.
const MENTIONS: &[&str] = &[
    // Funnelled web path.
    r#"{"TCP":{"443":{"HTTPS":true}},"AllowFunnel":{"a.ts.net:443":true},
        "Web":{"a.ts.net:443":{"Handlers":{"/v1":{"Proxy":"http://127.0.0.1:PORT/v1"}}}}}"#,
    // Served to the tailnet only, and to another machine on the same port number.
    r#"{"Web":{"a.ts.net:443":{"Handlers":{"/":{"Proxy":"http://10.0.0.2:PORT"}}}}}"#,
    r#"{"TCP":{"10000":{"TCPForward":"[::ffff:127.0.0.1]:PORT","TerminateTLS":"a.ts.net"}}}"#,
    r#"{"Foreground":{"session":{"Web":{"a.ts.net:443":{"Handlers":{
        "/":{"Proxy":"localhost:PORT"}}}}}}}"#,
    r#"{"Services":{"svc:x":{"TCP":{"443":{"TCPForward":"127.0.0.1:PORT"}}}}}"#,
    r#"{"Web":{"a.ts.net:443":{"Handlers":{"/":{"Redirect":"http://localhost:PORT/"}}}}}"#,
    // A field that does not exist yet, and a nesting nobody would expect.
    r#"{"FutureForwards":[{"ToPort":PORT}]}"#,
    r#"{"a":[[{"b":{"c":["x","unix-or-not PORT"]}}]]}"#,
];

fn answer(template: &str, port: &str) -> &'static str {
    template.replace("PORT", port).leak()
}

#[test]
fn any_mention_of_a_job_port_refuses_before_the_question() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.take_calls();
    let before = rig.snapshot();
    for template in MENTIONS {
        rig.fake.funnel = Some(Ok(answer(template, "18787")));
        let err = confirm_uninstall(&rig.service(), |_| panic!("asked to confirm")).unwrap_err();
        assert!(err.to_string().contains("18787"), "{template}: {err}");
    }
    assert_eq!(rig.fake.take_calls(), [""; 0]);
    assert!(rig.snapshot() == before);
    rig.fake.funnel = Some(Ok(answer(MENTIONS[0], "18787")));
    let err = rig.service().funnel_check().unwrap_err().to_string();
    let found = "Web > a.ts.net:443 > Handlers > /v1 > Proxy: http://127.0.0.1:18787/v1";
    assert!(err.contains(found), "{err}");
}

#[test]
fn other_numbers_pass_the_check() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    for template in MENTIONS.iter().chain(&["{}"]) {
        for port in ["9", "118787", "187870"] {
            rig.fake.funnel = Some(Ok(answer(template, port)));
            let said = rig.service().funnel_check().unwrap();
            assert_eq!(said, None, "{port} in {template}");
        }
    }
}

#[test]
fn url_without_a_port_counts_for_a_job_on_its_schemes_port() {
    let mut rig = Rig::new();
    let config = CONFIG.replace("18787", "443").replace("18788", "80");
    std::fs::write(rig.fake.home.join("config.toml"), config).unwrap();
    rig.install(&["pickle", "duet"]).unwrap();
    for (proxy, refused) in [
        ("https://localhost", true),
        ("https+insecure://[::1]/v1", true),
        ("http://127.0.0.1", true),
        ("https://localhost:9", false),
        ("ftp://localhost", false),
    ] {
        rig.fake.funnel = Some(Ok(answer(r#"{"Proxy":"PORT"}"#, proxy)));
        assert_eq!(rig.service().funnel_check().is_err(), refused, "{proxy}");
    }
}

#[test]
fn unanswered_check_is_said_and_then_asked_about() {
    for funnel in [
        Err("Tailscale was not found"),
        Ok("not json 18787"),
        Ok(r#"["127.0.0.1:18787"]"#),
    ] {
        let mut rig = Rig::new();
        rig.install(&["pickle"]).unwrap();
        rig.fake.funnel = Some(funnel);
        let said = rig.service().funnel_check().unwrap().unwrap();
        assert!(said.contains("could not check"), "{said}");
        let mut asked = String::new();
        confirm_uninstall(&rig.service(), |question| {
            asked = question.to_owned();
            Ok(true)
        })
        .unwrap();
        assert_eq!(asked, QUESTION, "{funnel:?}");
        assert_eq!(rig.plists(), 0, "{funnel:?}");
    }
}

/// What the check says, without refusing, once Tailscale answers `json`.
fn note(rig: &mut Rig, json: &'static str) -> String {
    rig.fake.funnel = Some(Ok(json));
    rig.service().funnel_check().unwrap().unwrap_or_default()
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
    rig.fake.funnel = Some(Ok(answer(MENTIONS[0], "18787")));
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
