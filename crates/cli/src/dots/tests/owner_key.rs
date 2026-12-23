use super::*;

#[test]
fn owner_key_refuses_without_a_terminal() {
    // Re-run in a child whose stdio are pipes, whatever the runner's terminal is.
    const SENTINEL: &str = "NUNCHI_DOTS_OWNER_KEY_CHILD";
    if std::env::var_os(SENTINEL).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .env(SENTINEL, "1")
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .stdin(std::process::Stdio::null())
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
                .contains("owner-key refused")
        );
        return;
    }
    assert!(!std::io::stdout().is_terminal());
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), CONFIG).unwrap();
    let store = Arc::new(MemoryStore::default());
    assert!(dispatch(Command::OwnerKey, home.path(), store).is_err());
    println!("owner-key refused");
}
