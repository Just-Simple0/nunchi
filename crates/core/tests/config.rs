use nunchi_core::Error;
use nunchi_core::config::{Config, config_path};
use nunchi_core::model::Transport;

#[test]
fn missing_file_means_defaults() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(Config::load(dir.path()).unwrap(), Config::default());
}

#[test]
fn agent_transport_and_extra_keys_are_parsed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        config_path(dir.path()),
        "[agents.helper]\ntransport = \"private\"\napp_version = \"1.2\"\n",
    )
    .unwrap();
    let config = Config::load(dir.path()).unwrap();
    let helper = &config.agents["helper"];
    assert_eq!(helper.transport, Transport::Private);
    assert_eq!(
        helper.extra.get("app_version").and_then(|v| v.as_str()),
        Some("1.2")
    );
    assert!(!helper.extra.contains_key("transport"));
}

#[test]
fn unknown_transport_or_section_is_a_config_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = config_path(dir.path());
    for text in [
        "[agents.helper]\ntransport = \"carrier-pigeon\"\n",
        "[agents.helper]\napp_version = \"1.2\"\n",
        "[agnets.helper]\ntransport = \"private\"\n",
    ] {
        std::fs::write(&path, text).unwrap();
        let err = Config::load(dir.path()).unwrap_err();
        assert!(
            matches!(&err, Error::Config(message) if message.contains("config.toml")),
            "{text}: {err}"
        );
    }
}
