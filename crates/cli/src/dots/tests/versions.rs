use super::*;
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn pinned_runtime_passes_revoke_preflight_and_executes() {
    if let Some((home, _)) = launchd::chosen() {
        let python = std::env::var(PYTHON).unwrap();
        let config = format!("{CONFIG}\nbridge_python='{python}'");
        fs::write(home.join("config.toml"), config).unwrap();
        dispatch(Command::Revoke, &home, Arc::new(MemoryStore::default())).unwrap();
        panic!("revoke did not exec");
    }
    if std::env::var_os(PYTHON).is_none() {
        eprintln!("skipped: set {PYTHON} to the pinned Python");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let output = launchd::child(home.path(), "revoke")
        .wait_with_output()
        .unwrap();
    assert!(output.status.success());
    assert!(home.path().join("dots/data/bridge.sqlite3").is_file());
}

#[test]
fn incompatible_packages_stop_install_serve_and_revoke_before_keys() {
    let Some(python) = std::env::var_os(PYTHON) else {
        eprintln!("skipped: set {PYTHON} to the pinned Python");
        return;
    };
    let installed = Path::new(&python).parent().unwrap().parent().unwrap();
    let lib = fs::read_dir(installed.join("lib"))
        .unwrap()
        .find(|entry| {
            entry
                .as_ref()
                .unwrap()
                .path()
                .join("site-packages")
                .is_dir()
        })
        .unwrap()
        .unwrap()
        .path();
    let packages = lib.join("site-packages");
    for name in ["dots-bridge", "uvicorn", "h11"] {
        for actual in ["missing", "0.0.1"] {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            let s = settings(home);
            let venv = s.directory.join("venv");
            let site = venv
                .join("lib")
                .join(lib.file_name().unwrap())
                .join("site-packages");
            fs::create_dir_all(&site).unwrap();
            fs::create_dir_all(venv.join("bin")).unwrap();
            symlink(&python, &s.python).unwrap();
            symlink(installed.join("pyvenv.cfg"), venv.join("pyvenv.cfg")).unwrap();
            let mut expected = String::new();
            for entry in fs::read_dir(&packages).unwrap() {
                let path = entry.unwrap().path();
                let file = path.file_name().unwrap();
                let label = file.to_str().unwrap();
                if !label.ends_with(".dist-info") {
                    continue;
                }
                let dest = site.join(file);
                if !label.starts_with(&format!("{}-", name.replace('-', "_"))) {
                    symlink(path, dest).unwrap();
                    continue;
                }
                expected = if name == "dots-bridge" {
                    let url: serde_json::Value =
                        serde_json::from_slice(&fs::read(path.join("direct_url.json")).unwrap())
                            .unwrap();
                    url["vcs_info"]["commit_id"].as_str().unwrap().into()
                } else {
                    label
                        .trim_end_matches(".dist-info")
                        .split_once('-')
                        .unwrap()
                        .1
                        .into()
                };
                if actual != "missing" {
                    fs::create_dir(&dest).unwrap();
                    fs::write(
                        dest.join("METADATA"),
                        format!("Name: {name}\nVersion: {actual}\n"),
                    )
                    .unwrap();
                    fs::write(
                        dest.join("direct_url.json"),
                        format!(r#"{{"vcs_info":{{"vcs":"git","commit_id":"{actual}"}}}}"#),
                    )
                    .unwrap();
                }
            }
            assert!(!expected.is_empty());
            fs::write(home.join("config.toml"), CONFIG).unwrap();
            let check = |err: anyhow::Error| {
                let msg = err.to_string();
                for part in [name, actual, &expected, "docs/providers/dots.md section 3"] {
                    assert!(msg.contains(part), "{part}: {msg}");
                }
            };
            check(ready_port(AGENT, &Config::parse(CONFIG).unwrap(), home).unwrap_err());
            assert!(!s.directory.join("data").exists());
            let data = s.directory.join("data");
            fs::create_dir(&data).unwrap();
            let db = data.join("bridge.sqlite3");
            let damaged = b"not a database".repeat(256);
            fs::write(&db, &damaged).unwrap();
            for dir in [home, &s.directory] {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o750)).unwrap();
            }
            for command in [
                Command::Serve { launchd: false },
                Command::Revoke,
                Command::Serve { launchd: true },
            ] {
                check(dispatch(command, home, Arc::new(crate::testing::Untouchable)).unwrap_err());
                for dir in [home, &s.directory] {
                    assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o750);
                }
                assert_eq!(fs::read_dir(home).unwrap().count(), 2);
                assert_eq!(fs::read_dir(&s.directory).unwrap().count(), 2);
                assert_eq!(fs::read_dir(&data).unwrap().count(), 1);
                assert_eq!(fs::read(&db).unwrap(), damaged);
                assert!(!s.directory.join("bridge.lock").exists());
            }
            assert!(!s.directory.join("bridge.toml").exists());
        }
    }
}
