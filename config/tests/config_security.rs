use grok_config::{
    CONFIG_MODE, GrokConfig, enforce_config_permissions, save_to_path, validate_config,
};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time drift")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("grok-cli-{label}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn placeholder_api_key_is_rejected() {
    let config = GrokConfig::default();
    let error = validate_config(&config, PathBuf::from("/tmp/config.toml").as_path())
        .expect_err("placeholder key must fail");
    assert!(
        error.to_string().contains("xAI API key is missing"),
        "unexpected error: {error}"
    );
}

#[test]
fn explicit_api_key_is_accepted() {
    let mut config = GrokConfig::default();
    config.xai.api_key = "xai-test-key".to_string();
    validate_config(&config, PathBuf::from("/tmp/config.toml").as_path())
        .expect("explicit key should validate");
}

#[test]
fn config_can_be_written_to_an_explicit_path() {
    let temp_root = unique_temp_dir("config-save");
    let path = temp_root.join("config.toml");
    let mut config = GrokConfig::default();
    config.xai.api_key = "xai-test-key".to_string();

    save_to_path(&config, &path).expect("save config");

    let rendered = std::fs::read_to_string(&path).expect("read config");
    assert!(rendered.contains("xai-test-key"));
}

#[cfg(unix)]
#[test]
fn config_is_written_with_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let temp_root = unique_temp_dir("config-permissions");
    let path = temp_root.join("config.toml");
    let mut config = GrokConfig::default();
    config.xai.api_key = "xai-test-key".to_string();

    save_to_path(&config, &path).expect("save config");

    let mode = std::fs::metadata(&path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode, CONFIG_MODE,
        "config.toml should be owner-readable/writable only"
    );
}

#[cfg(unix)]
#[test]
fn permissive_config_permissions_are_rejected_on_load() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let temp_root = unique_temp_dir("config-permissive");
    let path = temp_root.join("config.toml");
    let mut config = GrokConfig::default();
    config.xai.api_key = "xai-test-key".to_string();

    save_to_path(&config, &path).expect("save secure config");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("relax permissions");

    let error = enforce_config_permissions(&path).expect_err("0644 config must be rejected");
    assert!(
        error.to_string().contains("insecure permissions"),
        "unexpected error: {error}"
    );
}
