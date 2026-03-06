use grok_config::{Config, ProjectConfig, save_to_path};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock drift")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("grok-cli-{label}-{nanos}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn trusted_config_for(cwd: &Path, base_url: String) -> Config {
    let mut config = Config::default();
    config.xai.api_key = "xai-test-key".to_string();
    config.xai.base_url = base_url;
    config.projects = BTreeMap::from([(
        cwd.display().to_string(),
        ProjectConfig {
            trust_level: grok_config::TrustLevel::Trusted,
        },
    )]);
    config
}

fn write_config(home: &Path, config: &Config) {
    let config_path = home.join(".grok/config.toml");
    save_to_path(config, &config_path).expect("save config");
}

fn start_mock_xai_server(
    responses: Vec<String>,
) -> (
    String,
    Arc<Mutex<Vec<serde_json::Value>>>,
    thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);

    let handle = thread::spawn(move || {
        for body in responses {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut content_length = 0usize;

            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read header");
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    content_length = value.trim().parse::<usize>().expect("parse content-length");
                }
            }

            let mut body_bytes = vec![0; content_length];
            reader.read_exact(&mut body_bytes).expect("read body");
            let request_json: serde_json::Value =
                serde_json::from_slice(&body_bytes).expect("parse request json");
            seen_clone.lock().expect("lock seen").push(request_json);

            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream
                .write_all(response.as_bytes())
                .expect("write response");
            stream.flush().expect("flush response");
        }
    });

    (base_url, seen, handle)
}

fn json_response(response_id: &str, text: &str) -> String {
    serde_json::json!({
        "id": response_id,
        "output": [
            {
                "id": format!("msg_{response_id}"),
                "type": "message",
                "role": "assistant",
                "status": "completed",
                "content": [
                    {
                        "type": "output_text",
                        "text": text,
                    }
                ]
            }
        ]
    })
    .to_string()
}

#[test]
fn cli_exec_activates_skill_and_strips_sigil_from_prompt() {
    let home = unique_temp_dir("cli-skill-home");
    let cwd = unique_temp_dir("cli-skill-cwd");
    let skill_dir = cwd.join(".agents/skills/code-review");
    fs::create_dir_all(&skill_dir).expect("create skill dir");
    fs::write(
        skill_dir.join("SKILL.md"),
        r#"---
name: code-review
description: Review code and find issues.
---

# Code Review

Look for correctness bugs.
"#,
    )
    .expect("write skill");

    let (base_url, seen, handle) =
        start_mock_xai_server(vec![json_response("resp_cli_skill", "Found one issue")]);
    let config = trusted_config_for(&cwd, base_url);
    write_config(&home, &config);

    let output = Command::new(env!("CARGO_BIN_EXE_grok"))
        .current_dir(&cwd)
        .env("HOME", &home)
        .arg("exec")
        .arg("$code-review Review src/lib.rs")
        .output()
        .expect("run grok exec");

    handle.join().expect("join server");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = seen.lock().expect("lock seen");
    assert_eq!(requests.len(), 1, "requests: {requests:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Found one issue"), "stdout: {stdout}");
    assert!(stdout.contains("Activated skill $code-review."));

    assert_eq!(requests[0]["input"][1]["content"], "Review src/lib.rs");
    let developer_prompt = requests[0]["input"][0]["content"]
        .as_str()
        .expect("developer prompt");
    assert!(developer_prompt.contains("Active skill $code-review:"));
    assert!(developer_prompt.contains("Look for correctness bugs."));

    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(cwd);
}

#[test]
fn cli_exec_mcp_control_stays_local_and_reports_servers() {
    let home = unique_temp_dir("cli-mcp-home");
    let cwd = unique_temp_dir("cli-mcp-cwd");
    let mut config = Config::default();
    config.xai.api_key = "xai-test-key".to_string();
    write_config(&home, &config);

    let output = Command::new(env!("CARGO_BIN_EXE_grok"))
        .current_dir(&cwd)
        .env("HOME", &home)
        .arg("exec")
        .arg("/mcp")
        .output()
        .expect("run grok exec /mcp");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Configured MCP servers:"));
    assert!(stdout.contains("xai_docs"));
    assert!(stdout.contains("https://docs.x.ai/api/mcp"));

    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(cwd);
}

#[test]
fn cli_mcp_add_and_remove_persist_config_changes() {
    let home = unique_temp_dir("cli-mcp-manage-home");
    let cwd = unique_temp_dir("cli-mcp-manage-cwd");
    let mut config = Config::default();
    config.xai.api_key = "xai-test-key".to_string();
    write_config(&home, &config);

    let add = Command::new(env!("CARGO_BIN_EXE_grok"))
        .current_dir(&cwd)
        .env("HOME", &home)
        .args(["mcp", "add", "local_docs", "http://localhost:8765/mcp"])
        .output()
        .expect("run grok mcp add");
    assert!(
        add.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add.stderr)
    );

    let list = Command::new(env!("CARGO_BIN_EXE_grok"))
        .current_dir(&cwd)
        .env("HOME", &home)
        .args(["mcp", "list"])
        .output()
        .expect("run grok mcp list");
    assert!(
        list.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let stdout = String::from_utf8_lossy(&list.stdout);
    assert!(stdout.contains("local_docs"));
    assert!(stdout.contains("http://localhost:8765/mcp"));

    let remove = Command::new(env!("CARGO_BIN_EXE_grok"))
        .current_dir(&cwd)
        .env("HOME", &home)
        .args(["mcp", "remove", "local_docs"])
        .output()
        .expect("run grok mcp remove");
    assert!(
        remove.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&remove.stderr)
    );

    let final_list = Command::new(env!("CARGO_BIN_EXE_grok"))
        .current_dir(&cwd)
        .env("HOME", &home)
        .args(["mcp", "list"])
        .output()
        .expect("run grok mcp list again");
    assert!(
        final_list.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&final_list.stderr)
    );
    let stdout = String::from_utf8_lossy(&final_list.stdout);
    assert!(!stdout.contains("local_docs"));

    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(cwd);
}
