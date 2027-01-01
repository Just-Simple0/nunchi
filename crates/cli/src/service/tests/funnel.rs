//! Uninstalling while Tailscale may still forward to a job's port.

use super::*;

/// Claims nothing: Tailscale may not have been asked, or not answered.
const QUESTION: &str = "Have you closed the Funnel paths of these services? Uninstall?";

/// JSON objects that hold `PORT` as a value, as a key, twice under one key and in a field
/// Tailscale does not have.
const OBJECTS: &[&str] = &[
    "{\n  \"Web\": {\n    \"Proxy\": \"http://127.0.0.1:PORT/v1\"\n  }\n}",
    r#"{"TCP":{"10000":{"TCPForward":"[::ffff:127.0.0.1]:PORT"}}}"#,
    r#"{"TCP":{"PORT":{"HTTPS":true}}}"#,
    r#"{"Proxy":"http://127.0.0.1:PORT","Proxy":"http://127.0.0.1:9"}"#,
    r#"{"FutureForwards":[{"ToPort":PORT}]}"#,
];

fn answer(template: &str, port: &str) -> &'static [u8] {
    template.replace("PORT", port).leak().as_bytes()
}

/// An object nested past what a JSON parser follows.
fn deep() -> String {
    format!("{}PORT{}", "{\"a\":".repeat(200), "}".repeat(200))
}

#[test]
fn the_port_anywhere_in_the_text_refuses_before_the_question() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.take_calls();
    let before = rig.snapshot();
    let deep = deep();
    // Whatever else the text is.
    let others = [
        deep.as_str(),
        "Funnel on: 127.0.0.1:PORT",
        "[\"127.0.0.1:PORT\"]",
    ];
    for template in OBJECTS.iter().copied().chain(others) {
        rig.fake.funnel = Some(Ok(answer(template, "18787")));
        let err = confirm_uninstall(&rig.service(), |_| panic!("asked to confirm")).unwrap_err();
        // A single long line is cut, so the number itself may not be in the message.
        assert!(
            err.to_string().contains("still forwards"),
            "{template}: {err}"
        );
    }
    assert_eq!(rig.fake.take_calls(), [""; 0]);
    assert!(rig.snapshot() == before);
}

#[test]
fn the_lines_that_name_the_port_are_shown_trimmed_and_capped() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.funnel = Some(Ok(answer(OBJECTS[0], "18787")));
    let err = check(&rig.service()).unwrap_err().to_string();
    assert!(
        err.contains(": \"Proxy\": \"http://127.0.0.1:18787/v1\". Close"),
        "{err}"
    );
    let long = format!("  18787 {}\n", "x".repeat(500)).repeat(20);
    rig.fake.funnel = Some(Ok(long.leak().as_bytes()));
    let err = check(&rig.service()).unwrap_err().to_string();
    assert!(err.contains("and 15 more"), "{err}");
    assert!(err.len() < 1000, "{}", err.len());
}

#[test]
fn other_numbers_pass_the_check() {
    let mut rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    for template in OBJECTS.iter().chain(&["{}"]) {
        for port in ["9", "118787", "187870"] {
            rig.fake.funnel = Some(Ok(answer(template, port)));
            let said = check(&rig.service()).unwrap();
            assert_eq!(said, None, "{port} in {template}");
        }
    }
}

#[test]
fn job_on_a_port_a_target_can_leave_out_is_named_as_unchecked() {
    let mut rig = Rig::new();
    let config = CONFIG.replace("18787", "443").replace("18788", "80");
    std::fs::write(rig.fake.home.join("config.toml"), config).unwrap();
    rig.install(&["pickle", "duet"]).unwrap();
    rig.fake.funnel = Some(Ok(br#"{"a":"443 80"}"#));
    let said = check(&rig.service()).unwrap().unwrap();
    for agent in ["pickle", "duet"] {
        let label = rig.service().label(&Job::Inbox(agent.into()));
        assert!(said.contains(&label), "{said}");
    }
}

#[test]
fn unanswered_check_is_said_with_the_question() {
    let deep = deep().replace("PORT", "9").leak();
    for funnel in [
        Err("Tailscale was not found"),
        Ok(b"not json".as_slice()),
        Ok(br#"["127.0.0.1:9"]"#),
        Ok(b"{\"a\":\"\xff\"}"),
        Ok(deep.as_bytes()),
    ] {
        let mut rig = Rig::new();
        rig.install(&["pickle"]).unwrap();
        rig.fake.funnel = Some(funnel);
        let said = check(&rig.service()).unwrap().unwrap();
        assert!(said.contains("could not check"), "{said}");
        let mut asked = String::new();
        confirm_uninstall(&rig.service(), |question| {
            asked = question.to_owned();
            Ok(true)
        })
        .unwrap();
        assert_eq!(asked, format!("{said}\n{QUESTION}"), "{funnel:?}");
        assert_eq!(rig.plists(), 0, "{funnel:?}");
    }
}

#[test]
fn nothing_can_be_installed_while_the_question_is_open() {
    let rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    confirm_uninstall(&rig.service(), |_| {
        assert!(rig.service().exclusive().is_err());
        let plists = rig.plists();
        let err = rig.install(&["pickle", "duet"]).unwrap_err();
        assert!(err.to_string().contains("another"), "{err}");
        assert_eq!(rig.plists(), plists);
        Ok(false)
    })
    .unwrap_err();
    rig.service().exclusive().unwrap();
}

/// What the check says, without refusing, once Tailscale answers `json`.
fn note(rig: &mut Rig, json: &'static [u8]) -> String {
    rig.fake.funnel = Some(Ok(json));
    check(&rig.service()).unwrap().unwrap_or_default()
}

/// The labels of the server jobs whose port the check cannot know.
fn unknown_port(break_duet: fn(&Path)) {
    let mut rig = Rig::new();
    rig.install(&["pickle", "duet"]).unwrap();
    let service = rig.service();
    let duet = Job::Inbox("duet".into());
    let label = service.label(&duet);
    break_duet(&service.plist_path(&duet));
    let said = note(&mut rig, b"{}");
    assert!(said.contains("could not check"), "{said}");
    assert!(said.contains(&label), "{said}");
    assert!(!said.contains("pickle"), "{said}");
    // The port that is known still refuses.
    rig.fake.funnel = Some(Ok(answer(OBJECTS[0], "18787")));
    assert!(check(&rig.service()).is_err());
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
    let said = note(&mut rig, b"{}");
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

#[test]
fn job_that_appears_while_the_question_is_open_is_left_alone() {
    let rig = Rig::new();
    rig.install(&["pickle"]).unwrap();
    rig.fake.take_calls();
    let service = rig.service();
    let duet = Job::Inbox("duet".into());
    let label = service.label(&duet);
    let err = confirm_uninstall(&service, |_| {
        std::fs::write(service.plist_path(&duet), "<plist/>").unwrap();
        rig.fake.loaded.borrow_mut().insert(label.clone());
        Ok(true)
    })
    .unwrap_err();
    assert!(err.to_string().contains(&label), "{err}");
    assert_eq!(
        rig.fake.take_calls(),
        [
            "bootout dev.nunchi.inbox.pickle",
            "bootout dev.nunchi.daemon"
        ]
    );
    assert!(rig.fake.loaded.borrow().contains(&label));
    assert_eq!(rig.plists(), 1);
    assert!(service.plist_path(&duet).exists());
    // It may run the installed binary.
    assert!(service.binary().exists());
}
