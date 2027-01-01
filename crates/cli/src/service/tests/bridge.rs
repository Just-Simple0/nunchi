//! Installing dots-bridge next to the inbox servers.

use super::*;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;

const BRIDGE: &str = "[agents.dots]\ntransport='official'\npublic_base_url='https://test.example'\n\
                      redirect_uri=''\nbridge_port=18765\n";

fn rig() -> Rig {
    let rig = Rig::new();
    configure(&rig, BRIDGE);
    crate::dots::versions::test_python(&rig.fake.home);
    rig
}

fn configure(rig: &Rig, bridge: &str) {
    std::fs::write(
        rig.fake.home.join("config.toml"),
        format!("{CONFIG}{bridge}"),
    )
    .unwrap();
}

fn python(rig: &Rig) -> PathBuf {
    rig.fake.home.join("dots/venv/bin/python")
}

#[test]
fn bridge_joins_an_installed_inbox_and_leaves_with_it() {
    let rig = rig();
    rig.install(&["pickle"]).unwrap();
    let plists = || {
        let mut files = rig.snapshot();
        files.retain(|(path, ..)| path.extension().is_some_and(|name| name == "plist"));
        files
    };
    let before = plists();
    rig.fake.take_calls();
    // No keys are stored: `serve` creates them.
    rig.install(&["dots", "pickle"]).unwrap();
    assert_eq!(
        rig.fake.take_calls(),
        [
            "terminate dev.nunchi.daemon",
            "terminate dev.nunchi.inbox.pickle",
            "bootstrap dev.nunchi.bridge.dots"
        ]
    );
    let after = plists();
    assert_eq!(after.len(), 3);
    assert!(before.iter().all(|file| after.contains(file)));
    let service = rig.service();
    let bridge = Job::Bridge("dots".into());
    let plist = service.installed_plist(&bridge).unwrap().unwrap();
    assert_eq!(plist::port(&plist), Some(18765));
    assert!(service.status().unwrap());
    // Every installed job must be named, the bridge included.
    rig.refuses(&["pickle"]);
    uninstall(&service).unwrap();
    assert_eq!(rig.plists(), 0);
    assert_eq!(*rig.fake.loaded.borrow(), BTreeSet::new());
}

#[test]
fn incompatible_bridge_stops_mixed_install_before_any_token_lookup() {
    let rig = rig();
    let lib = rig.fake.home.join("dots/venv/lib");
    let version = std::fs::read_dir(lib)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let metadata = version.join("site-packages/h11-1.dist-info/METADATA");
    std::fs::write(metadata, "Name: h11\nVersion: 0.0.1\n").unwrap();
    let before = rig.snapshot();
    let mut service = rig.service();
    service.store = Arc::new(crate::testing::Untouchable);
    for agents in [["pickle", "dots"], ["dots", "pickle"]] {
        let err = service
            .install(&agents.map(String::from), &rig.dir.path().join("build"))
            .unwrap_err();
        assert!(err.to_string().contains("h11: installed 0.0.1"), "{err}");
        assert!(rig.fake.take_calls().is_empty());
        assert!(before == rig.snapshot());
    }
}

#[test]
fn bridge_that_could_not_start_changes_nothing() {
    let mut rig = rig();
    for bridge in [
        BRIDGE.replace("18765", "18787"),
        BRIDGE.replace("18765", "0"),
        BRIDGE.replace("https", "http"),
        format!("{BRIDGE}bridge_python='/nonexistent/python'\n"),
        String::new(),
    ] {
        configure(&rig, &bridge);
        rig.refuses(&["pickle", "dots"]);
    }
    configure(&rig, BRIDGE);
    rig.fake.taken = Some(18765);
    rig.refuses(&["pickle", "dots"]);
    rig.fake.taken = None;
    let file = python(&rig);
    std::fs::rename(&file, file.with_extension("old")).unwrap();
    std::fs::write(&file, "").unwrap();
    std::fs::set_permissions(file, Permissions::from_mode(0o600)).unwrap();
    rig.refuses(&["pickle", "dots"]);
}

#[test]
fn failed_bridge_is_rolled_back_without_touching_the_inbox() {
    let mut rig = rig();
    rig.install(&["pickle"]).unwrap();
    let before = rig.fake.loaded.borrow().clone();
    rig.fake.dead = Some("bridge.dots");
    assert!(rig.install(&["pickle", "dots"]).is_err());
    assert_eq!(*rig.fake.loaded.borrow(), before);
    assert_eq!(rig.plists(), 2);
}

#[test]
fn slack_transport_needs_no_server_so_naming_the_agent_is_refused() {
    let rig = rig();
    // Everything a server needs is there; only the transport is different.
    let slack = |agent: &str| {
        format!(
            "[agents.{agent}]\ntransport='slack'\nslack_channel='C0CHANNEL{}'\n\
             slack_user='U0OWNER001'\nslack_app='A0AGENT001'\n",
            agent.to_uppercase()
        )
    };
    let config = slack("dots") + &slack("pickle");
    std::fs::write(rig.fake.home.join("config.toml"), config).unwrap();
    rig.refuses(&["dots"]);
    rig.refuses(&["pickle"]);
    rig.install(&[]).unwrap();
}
