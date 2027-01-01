use super::*;

#[test]
fn child_receives_only_allowlisted_environment_names() {
    // Seed a fresh process rather than mutating the parallel test runner's environment.
    const SENTINEL: &str = "NUNCHI_DOTS_PARENT_ONLY";
    if std::env::var_os(SENTINEL).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env(SENTINEL, "1")
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(
            String::from_utf8(child.stdout)
                .unwrap()
                .contains("allowlist verified")
        );
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let mut s = settings(home.path());
    s.python = "/usr/bin/awk".into();
    let keys = Keys::load_or_create(&MemoryStore::default(), home.path(), &s).unwrap();
    prepare(home.path(), &s).unwrap();
    let child = launcher::isolated_command(&s, &keys, &Action::Serve(home.path()))
        .unwrap()
        .arg("BEGIN { for (name in ENVIRON) print name }")
        .output()
        .unwrap();
    assert!(child.status.success());
    let output = String::from_utf8(child.stdout).unwrap();
    let mut names: Vec<_> = output.lines().collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "DOTS_BRIDGE_API_KEY",
            "DOTS_BRIDGE_OWNER_KEY",
            "DOTS_BRIDGE_STORAGE_KEY",
            "HOME",
            "LANG",
            "PATH"
        ]
    );
    println!("allowlist verified");
}
