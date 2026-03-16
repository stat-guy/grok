use grok_config::{Config, ProjectConfig, TrustLevel};
use grok_exec::{ExecInput, ExecRequest, SessionRoute, ToolEvent, run_exec};
use grok_skills::SkillCatalog;
use grok_state::SessionStore;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock drift")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("grok-cli-{label}-{nanos}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn with_temp_home<T>(label: &str, f: impl FnOnce(PathBuf) -> T) -> T {
    let _guard = env_lock().lock().expect("lock HOME");
    let temp_home = unique_temp_dir(label);
    let prior_home = std::env::var_os("HOME");
    unsafe {
        std::env::set_var("HOME", &temp_home);
    }
    let result = f(temp_home.clone());
    match prior_home {
        Some(value) => unsafe {
            std::env::set_var("HOME", value);
        },
        None => unsafe {
            std::env::remove_var("HOME");
        },
    }
    let _ = fs::remove_dir_all(temp_home);
    result
}

fn trusted_config_for(cwd: &Path, base_url: String) -> Config {
    let mut config = Config::default();
    config.xai.api_key = "xai-test-key".to_string();
    config.xai.base_url = base_url;
    config.projects = BTreeMap::from([(
        cwd.display().to_string(),
        ProjectConfig {
            trust_level: TrustLevel::Trusted,
        },
    )]);
    config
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
            stream.set_nonblocking(false).expect("set blocking stream");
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

fn start_mock_attachment_server() -> (
    String,
    Arc<Mutex<Vec<(String, Vec<u8>)>>>,
    thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind attachment server");
    listener
        .set_nonblocking(true)
        .expect("set nonblocking listener");
    let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);

    let handle = thread::spawn(move || {
        let started = std::time::Instant::now();
        while started.elapsed() < std::time::Duration::from_secs(2) {
            let (mut stream, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(25));
                    continue;
                }
                Err(error) => panic!("accept request: {error}"),
            };
            stream.set_nonblocking(false).expect("set blocking stream");
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut request_line = String::new();
            reader
                .read_line(&mut request_line)
                .expect("read request line");
            let mut content_length = 0usize;
            let mut chunked = false;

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
                if let Some(value) = lower.strip_prefix("transfer-encoding:") {
                    chunked = value.trim() == "chunked";
                }
            }

            let body_bytes = if chunked {
                read_chunked_body(&mut reader)
            } else {
                let mut body_bytes = vec![0; content_length];
                reader.read_exact(&mut body_bytes).expect("read body");
                body_bytes
            };
            let request_line = request_line.trim().to_string();
            seen_clone
                .lock()
                .expect("lock seen")
                .push((request_line.clone(), body_bytes));

            let body = if request_line.starts_with("POST /files ") {
                serde_json::json!({"id": "file_test_123", "filename": "notes.txt", "bytes": 5})
                    .to_string()
            } else {
                json_response("resp_attach", "Attached file answer")
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream
                .write_all(response.as_bytes())
                .expect("write response");
            stream.flush().expect("flush response");

            if seen_clone.lock().expect("lock seen").len() >= 2 {
                break;
            }
        }
    });

    (base_url, seen, handle)
}

fn read_chunked_body<R: Read>(reader: &mut BufReader<R>) -> Vec<u8> {
    let mut body = Vec::new();
    loop {
        let mut size_line = String::new();
        reader.read_line(&mut size_line).expect("read chunk size");
        let size = usize::from_str_radix(size_line.trim(), 16).expect("parse chunk size");
        if size == 0 {
            let mut trailer = String::new();
            reader
                .read_line(&mut trailer)
                .expect("read final chunk newline");
            break;
        }
        let mut chunk = vec![0; size];
        reader.read_exact(&mut chunk).expect("read chunk body");
        body.extend_from_slice(&chunk);
        let mut newline = [0u8; 2];
        reader.read_exact(&mut newline).expect("read chunk newline");
    }
    body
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

fn json_function_call_response(
    response_id: &str,
    call_id: &str,
    tool_name: &str,
    arguments: serde_json::Value,
) -> String {
    serde_json::json!({
        "id": response_id,
        "output": [
            {
                "id": format!("fc_{response_id}"),
                "type": "function_call",
                "call_id": call_id,
                "name": tool_name,
                "arguments": arguments.to_string(),
                "status": "completed"
            }
        ]
    })
    .to_string()
}

fn json_web_search_response(response_id: &str, text: &str) -> String {
    serde_json::json!({
        "id": response_id,
        "output": [
            {
                "id": format!("ws_{response_id}"),
                "type": "web_search_call",
                "status": "completed",
                "action": {
                    "type": "search",
                    "query": "latest rust stable version",
                    "sources": [
                        {"url": "https://www.rust-lang.org/"}
                    ]
                }
            },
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
fn coding_prompt_streams_and_persists_session_history() {
    with_temp_home("exec-coding-flow", |_home| {
        let cwd = unique_temp_dir("workspace-coding");
        let (base_url, seen, handle) = start_mock_xai_server(vec![json_response(
            "resp_coding",
            "fn add(a: i32, b: i32) -> i32 { a + b }",
        )]);
        let mut config = trusted_config_for(&cwd, base_url);
        let mut streamed = String::new();

        let outcome = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Prompt(
                    "Write a Rust function that adds two integers.".to_string(),
                ),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |delta| streamed.push_str(delta),
        )
        .expect("run coding task");

        handle.join().expect("join server");

        assert!(outcome.streamed_output);
        assert_eq!(streamed, "fn add(a: i32, b: i32) -> i32 { a + b }");
        assert_eq!(
            outcome.session.metadata.previous_response_id.as_deref(),
            Some("resp_coding")
        );
        assert_eq!(outcome.session.messages.len(), 2);
        assert_eq!(
            outcome.session.messages[0].content,
            "Write a Rust function that adds two integers."
        );
        assert_eq!(outcome.session.messages[1].content, streamed);

        let requests = seen.lock().expect("lock seen");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["model"], config.model);
        assert_eq!(requests[0]["input"][0]["role"], "developer");
        assert_eq!(
            requests[0]["input"][1]["content"],
            "Write a Rust function that adds two integers."
        );

        let store = SessionStore::default();
        let persisted = store
            .load_session(outcome.session.metadata.session_id)
            .expect("reload persisted session");
        assert_eq!(persisted.messages, outcome.session.messages);
        let history = fs::read_to_string(grok_state::history_path()).expect("read history");
        assert!(history.contains("Write a Rust function that adds two integers."));

        let _ = fs::remove_dir_all(cwd);
    });
}

#[test]
fn resume_followup_uses_previous_response_id_and_only_new_user_message() {
    with_temp_home("exec-resume-followup", |_home| {
        let cwd = unique_temp_dir("workspace-resume");
        let (base_url, seen, handle) = start_mock_xai_server(vec![
            json_response("resp_first", "Initial answer"),
            json_response("resp_second", "Added tests"),
        ]);
        let mut config = trusted_config_for(&cwd, base_url);

        let first = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Prompt("Write a parser.".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("first run");

        let second = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::Resume {
                    session_id: Some(first.session.metadata.session_id),
                },
                input: ExecInput::Prompt("Add tests too.".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("second run");

        handle.join().expect("join server");

        let requests = seen.lock().expect("lock seen");
        assert_eq!(requests.len(), 2);
        assert!(requests[0].get("previous_response_id").is_none());
        assert_eq!(requests[1]["previous_response_id"], "resp_first");
        assert_eq!(
            requests[1]["input"].as_array().expect("input array").len(),
            2
        );
        assert_eq!(requests[1]["input"][1]["role"], "user");
        assert_eq!(requests[1]["input"][1]["content"], "Add tests too.");

        assert_eq!(
            second.session.metadata.session_id,
            first.session.metadata.session_id
        );
        assert_eq!(
            second.session.metadata.previous_response_id.as_deref(),
            Some("resp_second")
        );
        assert_eq!(second.session.messages.len(), 4);

        let _ = fs::remove_dir_all(cwd);
    });
}

#[test]
fn plan_mode_and_skill_activation_shape_the_next_coding_request() {
    with_temp_home("exec-plan-skill", |home| {
        let cwd = unique_temp_dir("workspace-plan-skill");
        let skill_dir = cwd.join(".agents/skills/code-review");
        fs::create_dir_all(&skill_dir).expect("create skill dir");
        fs::write(
            skill_dir.join("SKILL.md"),
            r#"---
name: code-review
description: Review code and identify issues.
---

# Code Review

Focus on correctness first.
"#,
        )
        .expect("write skill");

        let (base_url, seen, handle) = start_mock_xai_server(vec![json_response(
            "resp_plan_skill",
            "Potential bug in parser",
        )]);
        let mut config = trusted_config_for(&cwd, base_url);
        let catalog = SkillCatalog::discover(&cwd).expect("discover skills");

        let planned = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Control("/plan".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &catalog,
            |_| {},
        )
        .expect("enter plan mode");

        assert_eq!(
            planned.session.metadata.mode,
            grok_modes::CollaborationMode::Plan
        );

        let reviewed = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::Resume {
                    session_id: Some(planned.session.metadata.session_id),
                },
                input: ExecInput::Prompt("Review src/lib.rs for correctness.".to_string()),
                cwd: cwd.clone(),
                auto: false,
                attachments: Vec::new(),
                on_tool_event: None,
                activated_skill: Some("code-review".to_string()),
            },
            &catalog,
            |_| {},
        )
        .expect("review with skill");

        handle.join().expect("join server");

        assert_eq!(
            reviewed.session.metadata.mode,
            grok_modes::CollaborationMode::Plan
        );
        assert!(
            reviewed
                .session
                .metadata
                .activated_skills
                .contains(&"code-review".to_string())
        );

        let requests = seen.lock().expect("lock seen");
        assert_eq!(requests.len(), 1);
        let developer_prompt = requests[0]["input"][0]["content"]
            .as_str()
            .expect("developer prompt");
        assert!(developer_prompt.contains("You are in /plan mode."));
        assert!(developer_prompt.contains("Active skill $code-review:"));
        assert!(developer_prompt.contains("Focus on correctness first."));
        assert_eq!(
            requests[0]["input"][1]["content"],
            "Review src/lib.rs for correctness."
        );

        let _ = fs::remove_dir_all(home);
        let _ = fs::remove_dir_all(cwd);
    });
}

#[test]
fn tool_loop_executes_local_function_and_continues_with_function_call_output() {
    with_temp_home("exec-tool-loop", |_home| {
        let cwd = unique_temp_dir("workspace-tool-loop");
        fs::write(cwd.join("README.md"), "workspace notes\n").expect("seed readme");
        let (base_url, seen, handle) = start_mock_xai_server(vec![
            json_function_call_response(
                "resp_tool_1",
                "call_readme",
                "file_read",
                serde_json::json!({ "path": "README.md" }),
            ),
            json_response("resp_tool_2", "Read the file successfully."),
        ]);
        let mut config = trusted_config_for(&cwd, base_url);

        let outcome = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Prompt("Read the project notes.".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("run tool loop");

        handle.join().expect("join server");

        assert_eq!(outcome.session.messages.len(), 2);
        assert_eq!(
            outcome.session.messages[1].content,
            "Read the file successfully."
        );
        assert_eq!(
            outcome.session.metadata.previous_response_id.as_deref(),
            Some("resp_tool_2")
        );

        let requests = seen.lock().expect("lock seen");
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["tools"][0]["type"], "function");
        assert_eq!(requests[0]["tools"][0]["name"], "shell_command");
        assert_eq!(requests[1]["previous_response_id"], "resp_tool_1");
        assert_eq!(requests[1]["input"][0]["type"], "function_call_output");
        let output = requests[1]["input"][0]["output"]
            .as_str()
            .expect("function output string");
        assert!(output.contains("workspace notes"));

        let _ = fs::remove_dir_all(cwd);
    });
}

#[test]
fn tool_loop_surfaces_auto_normalized_argument_notice() {
    with_temp_home("exec-tool-normalization", |_home| {
        let cwd = unique_temp_dir("workspace-tool-normalization");
        let (base_url, seen, handle) = start_mock_xai_server(vec![
            json_function_call_response(
                "resp_tool_norm_1",
                "call_shell",
                "shell_command",
                serde_json::json!({
                    "command": "\"printf hello\"",
                    "is_read_only": true,
                }),
            ),
            json_response("resp_tool_norm_2", "Shell command completed."),
        ]);
        let mut config = trusted_config_for(&cwd, base_url);
        let events = Arc::new(Mutex::new(Vec::<ToolEvent>::new()));
        let events_clone = Arc::clone(&events);

        let outcome = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Prompt("Run the shell helper.".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: Some(Box::new(move |event| {
                    events_clone.lock().expect("lock events").push(event);
                })),
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("run normalization tool loop");

        handle.join().expect("join server");

        let requests = seen.lock().expect("lock seen");
        assert_eq!(requests.len(), 2);
        let output = requests[1]["input"][0]["output"]
            .as_str()
            .expect("function output string");
        assert!(output.contains("hello"));

        let history_path = grok_state::sessions_root()
            .join(format!("{:04}", outcome.session.metadata.created_at.year()))
            .join(format!(
                "{:02}",
                u8::from(outcome.session.metadata.created_at.month())
            ))
            .join(format!("{:02}", outcome.session.metadata.created_at.day()))
            .join(format!(
                "rollout-{}.jsonl",
                outcome.session.metadata.session_id
            ));
        let rollout = fs::read_to_string(history_path).expect("read rollout");
        assert!(rollout.contains("tool_call_auto_normalization_notice"));
        assert!(rollout.contains("\"command\""));

        let events = events.lock().expect("lock events");
        assert!(events.iter().any(|event| matches!(
            event,
            ToolEvent::Finished { name, auto_normalized_arguments, .. }
                if name == "shell_command"
                    && auto_normalized_arguments == &vec!["command".to_string()]
        )));

        let _ = fs::remove_dir_all(cwd);
    });
}

#[test]
fn built_in_server_tools_are_sent_and_recorded() {
    with_temp_home("exec-server-tools", |_home| {
        let cwd = unique_temp_dir("workspace-server-tools");
        let (base_url, seen, handle) = start_mock_xai_server(vec![json_web_search_response(
            "resp_web",
            "Rust stable was found via web search.",
        )]);
        let mut config = trusted_config_for(&cwd, base_url);

        let outcome = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Prompt("Find the latest Rust stable release.".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("run web search task");

        handle.join().expect("join server");

        let requests = seen.lock().expect("lock seen");
        let tool_types = requests[0]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|tool| tool.get("type").and_then(|value| value.as_str()))
            .collect::<Vec<_>>();
        assert!(tool_types.contains(&"web_search"));
        assert!(tool_types.contains(&"x_search"));
        assert!(tool_types.contains(&"code_interpreter"));

        let history_path = grok_state::sessions_root()
            .join(format!("{:04}", outcome.session.metadata.created_at.year()))
            .join(format!(
                "{:02}",
                u8::from(outcome.session.metadata.created_at.month())
            ))
            .join(format!("{:02}", outcome.session.metadata.created_at.day()))
            .join(format!(
                "rollout-{}.jsonl",
                outcome.session.metadata.session_id
            ));
        let rollout = fs::read_to_string(history_path).expect("read rollout");
        assert!(rollout.contains("response_web_search_call"));

        let _ = fs::remove_dir_all(cwd);
    });
}

#[test]
fn blocked_mutating_tool_continues_with_error_function_call_output() {
    with_temp_home("exec-tool-error-loop", |_home| {
        let cwd = unique_temp_dir("workspace-tool-error-loop");
        let (base_url, seen, handle) = start_mock_xai_server(vec![
            json_function_call_response(
                "resp_tool_err_1",
                "call_write",
                "file_write",
                serde_json::json!({
                    "path": "notes.txt",
                    "content": "blocked without approval"
                }),
            ),
            json_response("resp_tool_err_2", "Edit was blocked."),
        ]);
        let mut config = trusted_config_for(&cwd, base_url);

        let outcome = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Prompt("Update notes.txt.".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("run tool error loop");

        handle.join().expect("join server");

        assert_eq!(outcome.session.messages.len(), 2);
        assert_eq!(outcome.session.messages[1].content, "Edit was blocked.");
        assert_eq!(
            outcome.session.metadata.previous_response_id.as_deref(),
            Some("resp_tool_err_2")
        );
        assert!(!cwd.join("notes.txt").exists());

        let requests = seen.lock().expect("lock seen");
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1]["previous_response_id"], "resp_tool_err_1");
        assert_eq!(requests[1]["input"][0]["type"], "function_call_output");
        let output = serde_json::from_str::<serde_json::Value>(
            requests[1]["input"][0]["output"]
                .as_str()
                .expect("function output string"),
        )
        .expect("function output json");
        assert_eq!(output["ok"], false);
        assert_eq!(output["tool"], "file_write");
        assert_eq!(output["error"], "approval_required");
    });
}

#[test]
fn prompt_with_file_attachments_uploads_files_before_responses_call() {
    with_temp_home("exec-attachments", |home| {
        let cwd = home.join("workspace");
        fs::create_dir_all(&cwd).expect("create cwd");
        fs::write(cwd.join("notes.txt"), "hello").expect("write attachment");
        let (base_url, seen, handle) = start_mock_attachment_server();
        let mut config = trusted_config_for(&cwd, base_url);

        let outcome = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Prompt("Summarize @notes.txt".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: vec![grok_state::FileAttachment {
                    mention: "@notes.txt".to_string(),
                    path: cwd.join("notes.txt").display().to_string(),
                    media_type: "text/plain".to_string(),
                    size_bytes: 5,
                    uploaded_file_id: None,
                    content: "hello".to_string(),
                    truncated: false,
                }],
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("run attachment prompt");

        handle.join().expect("join attachment server");
        assert!(outcome.streamed_output);
        let seen = seen.lock().expect("lock seen");
        assert_eq!(seen.len(), 2, "requests: {seen:?}");
        assert!(seen[0].0.starts_with("POST /files "));
        assert!(String::from_utf8_lossy(&seen[0].1).contains("notes.txt"));
        assert!(seen[1].0.starts_with("POST /responses "));
        let response_request: serde_json::Value =
            serde_json::from_slice(&seen[1].1).expect("parse response request json");
        assert_eq!(
            response_request["input"][1]["content"][1]["type"],
            "input_file"
        );
        assert_eq!(
            response_request["input"][1]["content"][1]["file_id"],
            "file_test_123"
        );
    });
}

#[test]
fn spawn_agent_runs_child_session_in_worktree_and_returns_result() {
    with_temp_home("exec-spawn-agent", |_home| {
        let cwd = unique_temp_dir("workspace-spawn-agent");
        let (base_url, seen, _handle) = start_mock_xai_server(vec![
            json_function_call_response(
                "resp_parent_1",
                "call_spawn_1",
                "spawn_agent",
                serde_json::json!({
                    "prompt": "Inspect the repo and report one finding.",
                    "nickname": "scout",
                    "role": "worker"
                }),
            ),
            json_response("resp_child_1", "Child found one issue"),
            json_response("resp_parent_2", "Parent summary complete"),
        ]);
        let mut config = trusted_config_for(&cwd, base_url);
        let outcome = run_exec(
            &mut config,
            ExecRequest {
                route: SessionRoute::New,
                input: ExecInput::Prompt("Use a worker to inspect the repo.".to_string()),
                cwd: cwd.clone(),
                auto: false,
                activated_skill: None,
                attachments: Vec::new(),
                on_tool_event: None,
            },
            &SkillCatalog::default(),
            |_| {},
        )
        .expect("run spawn_agent flow");

        assert_eq!(
            outcome
                .session
                .messages
                .last()
                .expect("assistant message")
                .content,
            "Parent summary complete"
        );

        let store = SessionStore::default();
        let children = store
            .list_child_sessions(outcome.session.metadata.session_id)
            .expect("list child sessions");
        assert_eq!(children.len(), 1, "children: {children:?}");
        let child = store
            .load_session(children[0].session_id)
            .expect("load child session");
        assert_eq!(child.metadata.agent_nickname.as_deref(), Some("scout"));
        assert_eq!(child.metadata.agent_role.as_deref(), Some("worker"));
        assert_eq!(child.metadata.lineage_depth, 1);
        assert!(child.metadata.worktree_dir.is_some());
        assert!(
            child
                .metadata
                .cwd
                .starts_with(child.metadata.worktree_dir.as_ref().expect("worktree dir"))
        );
        assert_eq!(
            child.messages.last().expect("child assistant").content,
            "Child found one issue"
        );

        let requests = seen.lock().expect("lock seen");
        assert_eq!(requests.len(), 3, "requests: {requests:?}");
        assert_eq!(
            requests[0]["input"][1]["content"],
            "Use a worker to inspect the repo."
        );
        assert_eq!(
            requests[1]["input"][1]["content"],
            "Use a worker to inspect the repo."
        );
        assert_eq!(
            requests[1]["input"][2]["content"],
            "Inspect the repo and report one finding."
        );
        let tool_output = serde_json::from_str::<serde_json::Value>(
            requests[2]["input"][0]["output"]
                .as_str()
                .expect("function output string"),
        )
        .expect("parse function output json");
        assert_eq!(tool_output["ok"], true);
        assert_eq!(tool_output["nickname"], "scout");
        assert_eq!(tool_output["assistant_output"], "Child found one issue");
    });
}
