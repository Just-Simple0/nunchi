use super::*;

#[test]
fn production_socket_and_directory_aliases_are_not_test_endpoints() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let home = home.path();
    let prod = settings(home, "");
    nunchi_core::prepare_home(&prod.directory).unwrap();
    let alias = home.join("alias");
    std::os::unix::fs::symlink(&prod.directory, &alias).unwrap();
    for path in [&prod.directory, &alias] {
        let raw = format!("{CONFIG}bridge_socket='{}/bridge.sock'", path.display());
        assert!(crate::build(&Config::parse(&raw).unwrap(), home).is_err());
    }
    let store = MemoryStore::default();
    Keys::load_or_create(&store, home, &prod).unwrap();
    std::os::unix::fs::symlink(home.join("other.sock"), &prod.socket).unwrap();
    assert!(matches!(
        keys::api_key(&store, home, &prod),
        Err(KeyError::UnsafeSocket)
    ));
}

#[test]
fn test_socket_isolates_credentials_config_and_database_in_the_same_home() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let home = home.path();
    let store = MemoryStore::default();
    let production = settings(home, "");
    let socket = home.join("test.sock");
    let test = settings(home, &format!("bridge_socket='{}'", socket.display()));
    assert_eq!(test.socket, socket);
    assert_ne!(production.socket, test.socket);
    let paths = |s: &Settings| {
        let table: toml::Table = toml::from_str(&s.bridge_config()).unwrap();
        (
            s.directory.join("bridge.toml"),
            s.directory.join(table["db_path"].as_str().unwrap()),
        )
    };
    let (config, db) = paths(&production);
    let (test_config, test_db) = paths(&test);
    assert_ne!(config, test_config);
    assert_ne!(db, test_db);
    assert!(test.directory.starts_with(home.join("dots")));
    let prod = Keys::load_or_create(&store, home, &production).unwrap();
    assert!(matches!(
        keys::api_key(&store, home, &test),
        Err(KeyError::Missing)
    ));
    let isolated = Keys::load_or_create(&store, home, &test).unwrap();
    let environment = |keys: &Keys| {
        let mut command = std::process::Command::new("/unused");
        keys.configure(&mut command);
        command
            .get_envs()
            .map(|(name, value)| (name.to_owned(), value.unwrap().to_owned()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let original = environment(&prod);
    let separate = environment(&isolated);
    assert_eq!(original.len(), 3);
    for (name, value) in original {
        assert!(separate[&name] != value);
    }
}

#[test]
fn registration_validates_transport_and_paths_before_dispatch() {
    let s = parse("");
    assert_eq!(s.socket, Path::new("/nonexistent/dots/bridge.sock"));
    assert_eq!(s.python, Path::new("/nonexistent/dots/venv/bin/python"));
    assert_eq!(s.channel, "default");
    assert_eq!(s.poll.as_secs(), 5);
    assert_eq!(s.max_wait.as_secs(), 3600);
    let defaults: toml::Table = toml::from_str(&s.bridge_config()).unwrap();
    assert_eq!(defaults["port"].as_integer(), Some(8765));
    let build = |raw: &str| crate::build(&Config::parse(raw).unwrap(), Path::new("/nonexistent"));
    assert!(build(CONFIG).unwrap().iter().any(|p| p.id() == "dots"));
    for bad in [
        "typo=1",
        "bridge_url='http://example.com'",
        "bridge_url='https://localhost'",
        "bridge_url='http://localhost@remote.example'",
        "bridge_url='http://127.0.0.1:8765'",
        "bridge_command='/tmp/bridge'",
        "bridge_python='bin/python'",
        "bridge_socket='relative.sock'",
        "bridge_socket='/nonexistent/dots/bridge.sock'",
        "bridge_port=0",
        "poll_interval_secs=0",
        "max_wait_secs=0",
    ] {
        assert!(build(&format!("{CONFIG}{bad}")).is_err(), "{bad}");
    }
    for transport in ["private", "slack", "local"] {
        assert!(build(&CONFIG.replace("official", transport)).is_err());
    }
}

#[test]
fn config_round_trips_only_public_bridge_fields() {
    let raw = CONFIG.replace("callback", "callback?value=\"quoted\"");
    let raw = format!("{raw}bridge_port=12345\nchannel='other'\nbridge_python='/tmp/bridge'");
    let s = Settings::parse(
        &Config::parse(&raw).unwrap().agents["dots"],
        Path::new("/nonexistent"),
    )
    .unwrap();
    assert_eq!(s.python, Path::new("/tmp/bridge"));
    let config: toml::Table = toml::from_str(&s.bridge_config()).unwrap();
    assert_eq!(config.len(), 5);
    assert_eq!(
        config["public_base_url"].as_str(),
        Some("https://test.example")
    );
    assert_eq!(
        config["redirect_uri"].as_str(),
        Some("https://chatgpt.com/callback?value=\"quoted\"")
    );
    assert_eq!(config["host"].as_str(), Some("127.0.0.1"));
    assert_eq!(config["port"].as_integer(), Some(12345));
    assert_eq!(config["db_path"].as_str(), Some("data/bridge.sqlite3"));
}
