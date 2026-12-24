//! Installing dots-bridge next to the inbox servers.

use super::*;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;

const BRIDGE: &str = "[agents.dots]\ntransport='official'\npublic_base_url='https://test.example'\n\
                      redirect_uri=''\nbridge_port=18765\n";

fn rig() -> Rig {
    let rig = Rig::new();
    configure(&rig, BRIDGE);
    let python = python(&rig);
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, "").unwrap();
    std::fs::set_permissions(&python, Permissions::from_mode(0o700)).unwrap();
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
    service.uninstall().unwrap();
    assert_eq!(rig.plists(), 0);
    assert_eq!(*rig.fake.loaded.borrow(), BTreeSet::new());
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
    std::fs::set_permissions(python(&rig), Permissions::from_mode(0o600)).unwrap();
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
