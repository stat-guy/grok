use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use grok_config::{ApprovalPolicy, Config, McpServerConfig, SandboxMode, TrustLevel};
use grok_exec::{ExecInput, ExecRequest, SessionRoute, ToolEvent, open_session, run_exec};
use grok_mcp_client::is_allowed_endpoint;
use grok_skills::{SkillCatalog, SkillRef, SkillScope};
use grok_state::SessionStore;
use grok_tui::{
    SessionInput, TuiCommand, clear_pending_status_line, default_command_hints, parse_session_input,
    read_composer_line, render_compact_header, render_file_mention_feedback, render_pending_status,
    render_terminal_markdown, resolve_file_mentions,
};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

#[derive(Debug, Parser)]
#[command(name = "grok")]
#[command(about = "Mac-only Grok CLI", version)]
struct Cli {
    #[arg(long, global = true)]
    auto: bool,

    #[arg(long, global = true)]
    model: Option<String>,

    #[arg(long, global = true)]
    sandbox: Option<String>,

    #[arg(long, global = true)]
    approval: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    Exec(ExecArgs),
    Resume(SessionArgs),
    Fork(SessionArgs),
    Model(ModelCommand),
    Skill(SkillArgs),
    Mcp(McpArgs),
    Sandbox(ListCommand),
    LoginStatus,
    /// Recompile and reinstall grok from source, then show what changed.
    Update,
}

#[derive(Debug, Args)]
struct ExecArgs {
    prompt: Option<String>,
}

#[derive(Debug, Args)]
struct SessionArgs {
    session_id: Option<Uuid>,
}

#[derive(Debug, Args)]
struct ModelCommand {
    name: Option<String>,
}

#[derive(Debug, Args)]
struct SkillArgs {
    #[command(subcommand)]
    command: Option<SkillCommand>,
}

#[derive(Debug, Subcommand)]
enum SkillCommand {
    List,
    Show { name: String },
}

#[derive(Debug, Args)]
struct McpArgs {
    #[command(subcommand)]
    command: Option<McpCommand>,
}

#[derive(Debug, Subcommand)]
enum McpCommand {
    List,
    Add { name: String, url: String },
    Remove { name: String },
}

#[derive(Debug, Args)]
struct ListCommand {}

fn main() -> anyhow::Result<()> {
    // If a previous run panicked mid-raw-mode the terminal is left in a bad
    // state. Reset it unconditionally before doing anything else.
    let _ = crossterm::terminal::disable_raw_mode();

    // Ensure raw mode is always cleaned up if we panic in the future.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(std::io::stdout(), crossterm::cursor::Show);
        default_hook(info);
    }));

    let cli = Cli::parse();
    let mut config = Config::load_or_create()?;
    apply_invocation_overrides(&mut config, &cli)?;

    let cwd = std::env::current_dir().context("failed to determine cwd")?;

    match cli.command {
        None => run_interactive(&mut config, SessionRoute::New, cwd, cli.auto),
        Some(Command::Exec(args)) => run_headless(&mut config, args, cwd, cli.auto),
        Some(Command::Resume(args)) => run_interactive(
            &mut config,
            SessionRoute::Resume {
                session_id: args.session_id,
            },
            cwd,
            cli.auto,
        ),
        Some(Command::Fork(args)) => run_interactive(
            &mut config,
            SessionRoute::Fork {
                session_id: args.session_id,
            },
            cwd,
            cli.auto,
        ),
        Some(Command::Model(cmd)) => handle_model_command(&mut config, cmd),
        Some(Command::Skill(args)) => handle_skill_command(&config, &cwd, args),
        Some(Command::Mcp(args)) => handle_mcp_command(&mut config, args),
        Some(Command::Sandbox(_)) => {
            println!("approval={}", config.approval_policy);
            println!("sandbox={}", config.sandbox_mode);
            Ok(())
        }
        Some(Command::LoginStatus) => {
            config.validate_api_key()?;
            println!("configured xAI API key looks present");
            Ok(())
        }
        Some(Command::Update) => handle_update_command(),
    }
}

fn handle_model_command(config: &mut Config, cmd: ModelCommand) -> anyhow::Result<()> {
    if let Some(name) = cmd.name {
        config.model = name;
        config.save()?;
        println!("default model updated to {}", config.model);
    } else {
        println!("current: {}", config.model);
        println!("default: {}", config.models.default);
        println!("fast: {}", config.models.fast);
        println!("research: {}", config.models.research);
    }
    Ok(())
}

fn handle_skill_command(config: &Config, cwd: &Path, args: SkillArgs) -> anyhow::Result<()> {
    let catalog = load_skill_catalog(config, cwd)?;
    match args.command.unwrap_or(SkillCommand::List) {
        SkillCommand::List => {
            if catalog.all().is_empty() {
                println!("no skills discovered");
            } else {
                for skill in catalog.all() {
                    println!("{}\t{}", skill.name, skill.skill_md.display());
                }
            }
        }
        SkillCommand::Show { name } => {
            let skill = catalog
                .resolve_exact(&name)
                .with_context(|| format!("unknown skill: {name}"))?;
            println!("name: {}", skill.name);
            println!("path: {}", skill.skill_md.display());
            println!("description: {}", skill.description);
            println!("activation: type ${} in-session", skill.name);
        }
    }
    Ok(())
}

fn handle_mcp_command(config: &mut Config, args: McpArgs) -> anyhow::Result<()> {
    match args.command.unwrap_or(McpCommand::List) {
        McpCommand::List => {
            print_mcp_servers(config);
        }
        McpCommand::Add { name, url } => {
            if !is_allowed_endpoint(&url) {
                anyhow::bail!(
                    "MCP endpoints must use https:// or localhost/127.0.0.1 http URLs: {url}"
                );
            }
            config
                .mcp_servers
                .insert(name.clone(), McpServerConfig { url: url.clone() });
            config.save()?;
            println!("added MCP server {name} -> {url}");
        }
        McpCommand::Remove { name } => {
            let removed = config.mcp_servers.remove(&name);
            if removed.is_none() {
                anyhow::bail!("unknown MCP server: {name}");
            }
            config.save()?;
            println!("removed MCP server {name}");
        }
    }
    Ok(())
}

fn handle_update_command() -> anyhow::Result<()> {
    // IMPORTANT: `grok update` streams raw `cargo build` output directly to
    // stdout.  It MUST NOT be run while the TUI composer is active (raw mode),
    // because the raw cargo output would stomp the composer UI.
    //
    // This function is intentionally only reachable via the top-level CLI
    // subcommand (`grok update`) and NOT as a `/update` TUI command.  If a
    // `/update` TUI command is ever added it must first call `teardown_composer`
    // and exit the interactive session before delegating here.
    //
    // As a belt-and-suspenders guard, bail out if we detect the terminal is
    // already in raw mode (which would mean we're inside the TUI loop).
    if crossterm::terminal::is_raw_mode_enabled()
        .unwrap_or(false)
    {
        anyhow::bail!(
            "`grok update` cannot run while the interactive session is open. \
             Exit the session first (Ctrl+D or /exit), then run `grok update`."
        );
    }

    // Source root and current commit are baked in at compile time.
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("failed to resolve workspace root from CARGO_MANIFEST_DIR")?;
    let built_at_commit = env!("GROK_BUILD_COMMIT");
    let current_version = env!("CARGO_PKG_VERSION");
    let current_exe = std::env::current_exe().context("failed to locate current executable")?;

    // Show what commits are new since this binary was built.
    let pending = pending_commits(workspace_root, built_at_commit);

    println!("grok v{current_version} (built at {built_at_commit})");
    println!("source: {}", workspace_root.display());
    println!("install: {}", current_exe.display());

    match &pending {
        Ok(commits) if commits.is_empty() => {
            println!("Already up to date — no new commits since last build.");
        }
        Ok(commits) => {
            println!("\n{} new commit(s) since last build:", commits.len());
            for line in commits {
                println!("  {line}");
            }
        }
        Err(_) => {
            println!("(could not read git log — proceeding with build)");
        }
    }

    println!("\nBuilding release binary...");
    let status = std::process::Command::new("cargo")
        .args(["build", "--release", "-p", "grok-cli"])
        .current_dir(workspace_root)
        .stdin(Stdio::null())
        .status()
        .context("failed to launch cargo — is it in PATH?")?;

    if !status.success() {
        anyhow::bail!("cargo build failed — see errors above");
    }

    let new_binary = workspace_root.join("target/release/grok");
    anyhow::ensure!(
        new_binary.exists(),
        "build succeeded but binary not found at {}",
        new_binary.display()
    );

    // Atomically replace the running binary by writing to a temp file next to it
    // then renaming, which is an atomic operation on macOS.
    let tmp_path = current_exe.with_extension("update_tmp");
    std::fs::copy(&new_binary, &tmp_path)
        .with_context(|| format!("failed to copy binary to {}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, &current_exe)
        .with_context(|| format!("failed to install to {}", current_exe.display()))?;

    // Ask the freshly installed binary for its version.
    let new_version_out = std::process::Command::new(&current_exe)
        .arg("--version")
        .output()
        .context("failed to query new binary version")?;
    let new_version = String::from_utf8_lossy(&new_version_out.stdout)
        .trim()
        .to_string();

    println!("\nInstalled: {new_version}");

    if let Ok(commits) = &pending {
        if !commits.is_empty() {
            println!("{} change(s) included in this build.", commits.len());
        }
    }

    Ok(())
}

/// Returns the list of `git log --oneline` lines from `since_commit` to HEAD.
/// Empty vec means the tree is already at that commit.
fn pending_commits(repo: &Path, since_commit: &str) -> anyhow::Result<Vec<String>> {
    if since_commit == "unknown" {
        return Ok(Vec::new());
    }
    let out = std::process::Command::new("git")
        .args([
            "-C",
            &repo.to_string_lossy(),
            "log",
            "--oneline",
            &format!("{since_commit}..HEAD"),
        ])
        .output()
        .context("git log failed")?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect())
}

fn print_mcp_servers(config: &Config) {
    if config.mcp_servers.is_empty() {
        println!("no MCP servers configured");
    } else {
        for (name, server) in &config.mcp_servers {
            println!("{name}\t{}", server.url);
        }
    }
}

fn run_headless(
    config: &mut Config,
    args: ExecArgs,
    cwd: PathBuf,
    auto: bool,
) -> anyhow::Result<()> {
    let prompt = read_prompt(args.prompt)?;
    let catalog = load_skill_catalog(config, &cwd)?;
    let parsed = parse_session_input(&prompt, &skill_names(&catalog));
    let attachments = resolve_attachments_for_input(&parsed, &cwd)?;
    let request = ExecRequest {
        route: SessionRoute::New,
        input: exec_input_from_session_input(parsed.clone()),
        cwd,
        auto,
        activated_skill: activated_skill_from_input(&parsed),
        attachments,
        on_tool_event: None,
    };

    let interactive_output = io::stdout().is_terminal();
    let model = config.model.clone();
    let mut buffered_output = String::new();
    if interactive_output {
        print!("{}", render_pending_status(&model));
        let _ = io::stdout().flush();
    }
    let session = run_exec(config, request, &catalog, |delta| {
        if interactive_output {
            buffered_output.push_str(delta);
        } else {
            print!("{delta}");
            let _ = io::stdout().flush();
        }
    })?;
    if interactive_output {
        print!("{}", clear_pending_status_line());
        if session.streamed_output {
            print!("{}", render_terminal_markdown(&buffered_output));
            if !buffered_output.ends_with('\n') {
                println!();
            }
        }
    } else if session.streamed_output {
        println!();
    }
    if let Some(note) = session.note {
        println!("{note}");
    }
    Ok(())
}

fn run_interactive(
    config: &mut Config,
    initial_route: SessionRoute,
    cwd: PathBuf,
    auto: bool,
) -> anyhow::Result<()> {
    let store = SessionStore::default();
    let mut session = open_session(config, &initial_route, &cwd, auto)?;
    store.save_session(&session)?;
    let mut catalog = load_skill_catalog(config, &session.metadata.cwd)?;
    print_session_banner(config, &session, auto, &initial_route.detail(), &catalog);

    let mut input_history: Vec<String> = Vec::new();
    loop {
        let Some(line) = read_composer_line(&session.metadata.cwd, &skill_names(&catalog), &mut input_history)? else {
            break;
        };

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "/exit" || trimmed == "/quit" {
            break;
        }

        let parsed = parse_session_input(trimmed, &skill_names(&catalog));
        match parsed.clone() {
            SessionInput::Command(TuiCommand::Help) => {
                println!("\nAvailable commands and shortcuts:");
                for hint in default_command_hints() {
                    println!("  {hint}");
                }
                println!();
                continue;
            }
            SessionInput::Command(TuiCommand::Resume(session_id)) => {
                session = open_session(config, &SessionRoute::Resume { session_id }, &cwd, auto)?;
                catalog = load_skill_catalog(config, &session.metadata.cwd)?;
                print_session_banner(config, &session, auto, "current session", &catalog);
                continue;
            }
            SessionInput::Command(TuiCommand::Fork(session_id)) => {
                session = open_session(config, &SessionRoute::Fork { session_id }, &cwd, auto)?;
                store.save_session(&session)?;
                catalog = load_skill_catalog(config, &session.metadata.cwd)?;
                print_session_banner(config, &session, auto, "current session", &catalog);
                continue;
            }
            _ => {}
        }

        let attachments =
            match resolve_attachments_for_input_with_feedback(&parsed, &session.metadata.cwd) {
                Ok(attachments) => attachments,
                Err(lines) => {
                    for line in lines {
                        println!("{line}");
                    }
                    continue;
                }
            };

        let pending_cleared = Arc::new(AtomicBool::new(false));
        let pc = pending_cleared.clone();
        let request = ExecRequest {
            route: SessionRoute::Resume {
                session_id: Some(session.metadata.session_id),
            },
            input: exec_input_from_session_input(parsed.clone()),
            cwd: session.metadata.cwd.clone(),
            auto,
            activated_skill: activated_skill_from_input(&parsed),
            attachments,
            on_tool_event: Some(Box::new(move |event| {
                print_tool_event(&event, &pc);
            })),
        };
        let model = session.metadata.model.clone();
        let mut buffered_output = String::new();
        print!("{}", render_pending_status(&model));
        let _ = io::stdout().flush();
        let outcome = run_exec(config, request, &catalog, |delta| {
            buffered_output.push_str(delta);
        })?;
        if !pending_cleared.load(Ordering::SeqCst) {
            print!("{}", clear_pending_status_line());
        }
        session = outcome.session;
        if outcome.streamed_output {
            print!("{}", render_terminal_markdown(&buffered_output));
            if !buffered_output.ends_with('\n') {
                println!();
            }
        }
        if let Some(note) = outcome.note {
            println!("{note}");
        }

        // In plan mode, after any response, show a minimal approval bar.
        // [Enter] = accept → switch to chat + execute.
        // [q/n]   = quit plan mode, stay in chat.
        // Anything else = refinement feedback, sent back to model in plan mode.
        if outcome.streamed_output && session.metadata.mode == grok_modes::CollaborationMode::Plan {
            print!(
                "\x1b[2m[ PLAN MODE ]\x1b[0m  \x1b[1mEnter\x1b[0m accept  \x1b[1mq\x1b[0m cancel  or type feedback: "
            );
            let _ = io::stdout().flush();
            let mut approval_line = String::new();
            io::stdin().read_line(&mut approval_line)?;
            let approval = approval_line.trim().to_string();

            if approval.is_empty() {
                // Switch to chat and execute.
                let switch_req = ExecRequest {
                    route: SessionRoute::Resume {
                        session_id: Some(session.metadata.session_id),
                    },
                    input: ExecInput::Control("/chat".to_string()),
                    cwd: session.metadata.cwd.clone(),
                    auto,
                    activated_skill: None,
                    attachments: vec![],
                    on_tool_event: None,
                };
                session = run_exec(config, switch_req, &catalog, |_| {})?.session;

                let exec_req = ExecRequest {
                    route: SessionRoute::Resume {
                        session_id: Some(session.metadata.session_id),
                    },
                    input: ExecInput::Prompt("Execute the plan as described above.".to_string()),
                    cwd: session.metadata.cwd.clone(),
                    auto,
                    activated_skill: None,
                    attachments: vec![],
                    on_tool_event: None,
                };
                let model = session.metadata.model.clone();
                let mut exec_out = String::new();
                print!("{}", render_pending_status(&model));
                let _ = io::stdout().flush();
                let exec_outcome = run_exec(config, exec_req, &catalog, |d| exec_out.push_str(d))?;
                print!("{}", clear_pending_status_line());
                session = exec_outcome.session;
                if exec_outcome.streamed_output {
                    print!("{}", render_terminal_markdown(&exec_out));
                    if !exec_out.ends_with('\n') {
                        println!();
                    }
                }
            } else if approval == "q"
                || approval == "n"
                || approval == "quit"
                || approval == "cancel"
            {
                // Exit plan mode without executing.
                let switch_req = ExecRequest {
                    route: SessionRoute::Resume {
                        session_id: Some(session.metadata.session_id),
                    },
                    input: ExecInput::Control("/chat".to_string()),
                    cwd: session.metadata.cwd.clone(),
                    auto,
                    activated_skill: None,
                    attachments: vec![],
                    on_tool_event: None,
                };
                session = run_exec(config, switch_req, &catalog, |_| {})?.session;
                println!("Plan cancelled. Back in chat mode.");
            } else {
                // Refinement feedback — send back to model in plan mode.
                let refine_req = ExecRequest {
                    route: SessionRoute::Resume {
                        session_id: Some(session.metadata.session_id),
                    },
                    input: ExecInput::Prompt(approval),
                    cwd: session.metadata.cwd.clone(),
                    auto,
                    activated_skill: None,
                    attachments: vec![],
                    on_tool_event: None,
                };
                let model = session.metadata.model.clone();
                let mut refine_out = String::new();
                print!("{}", render_pending_status(&model));
                let _ = io::stdout().flush();
                let refine_outcome =
                    run_exec(config, refine_req, &catalog, |d| refine_out.push_str(d))?;
                print!("{}", clear_pending_status_line());
                session = refine_outcome.session;
                if refine_outcome.streamed_output {
                    print!("{}", render_terminal_markdown(&refine_out));
                    if !refine_out.ends_with('\n') {
                        println!();
                    }
                }
            }
        }
    }

    Ok(())
}

fn print_session_banner(
    _config: &Config,
    session: &grok_state::StoredSession,
    auto: bool,
    _route_detail: &str,
    _catalog: &SkillCatalog,
) {
    for line in render_compact_header(
        env!("CARGO_PKG_VERSION"),
        &session.metadata.session_id,
        &session.metadata.model,
        &session.metadata.cwd,
        session.metadata.mode,
        &session.metadata.approval_policy,
        &session.metadata.sandbox_mode,
        auto,
    ) {
        println!("{line}");
    }
}

fn print_tool_event(event: &ToolEvent, pending_cleared: &AtomicBool) {
    match event {
        ToolEvent::Started { name, args_preview } => {
            if !pending_cleared.swap(true, Ordering::SeqCst) {
                print!("{}", clear_pending_status_line());
            }
            print!("  · {name:<18} {args_preview:<32}  running...");
            let _ = io::stdout().flush();
        }
        ToolEvent::Finished {
            name,
            elapsed_secs,
            success,
            exit_code,
            auto_normalized_arguments,
        } => {
            let icon = if *success {
                "\x1b[32m✓\x1b[0m"
            } else {
                "\x1b[31m✗\x1b[0m"
            };
            let timing = if *success {
                format!("{:.1}s", elapsed_secs)
            } else {
                exit_code
                    .map(|c| format!("exit {c}"))
                    .unwrap_or_else(|| "failed".to_string())
            };
            let normalization_note = if auto_normalized_arguments.is_empty() {
                String::new()
            } else {
                format!("  normalized: {}", auto_normalized_arguments.join(","))
            };
            println!(
                "\r\x1b[2K  {icon} {name:<18} {:<32}  {timing}{normalization_note}",
                ""
            );
        }
        ToolEvent::TurnBudget {
            turns_used,
            max_turns,
        } => {
            // Show a subtle one-liner so users know how much of their tool-turn
            // budget has been consumed.  Rendered in dim style so it doesn't
            // visually compete with tool output.
            let remaining = max_turns.saturating_sub(*turns_used);
            let warning = if remaining <= 2 { "  \x1b[33m(low)\x1b[0m" } else { "" };
            println!(
                "\x1b[2m  Tool turns: {turns_used} / {max_turns}{warning}\x1b[0m"
            );
        }
    }
}

fn apply_invocation_overrides(config: &mut Config, cli: &Cli) -> anyhow::Result<()> {
    if let Some(model) = &cli.model {
        config.model = model.clone();
    }
    if let Some(sandbox) = &cli.sandbox {
        config.sandbox_mode = parse_sandbox_mode(sandbox)?;
    }
    if let Some(approval) = &cli.approval {
        config.approval_policy = parse_approval_policy(approval)?;
    }
    if cli.auto {
        config.sandbox_mode = SandboxMode::DangerFullAccess;
        config.approval_policy = ApprovalPolicy::Never;
    }
    Ok(())
}

fn load_skill_catalog(config: &Config, cwd: &Path) -> anyhow::Result<SkillCatalog> {
    if !config.features.skills {
        return Ok(SkillCatalog::default());
    }

    let trust_level = config.trust_level_for(cwd)?;
    let catalog = SkillCatalog::discover(cwd)?;
    if trust_level == TrustLevel::Trusted {
        return Ok(catalog);
    }

    let filtered = catalog
        .all()
        .iter()
        .filter(|skill| !matches!(skill.scope, SkillScope::Project))
        .cloned()
        .collect::<Vec<SkillRef>>();

    let mut shadow = std::collections::BTreeMap::new();
    for (index, skill) in filtered.iter().enumerate() {
        shadow.insert(skill.normalized_name.clone(), index);
    }

    Ok(SkillCatalog::from_parts(filtered, shadow))
}

fn skill_names(catalog: &SkillCatalog) -> Vec<String> {
    catalog
        .all()
        .iter()
        .map(|skill| skill.name.clone())
        .collect()
}

fn parse_sandbox_mode(value: &str) -> anyhow::Result<SandboxMode> {
    match value {
        "read-only" => Ok(SandboxMode::ReadOnly),
        "workspace-write" => Ok(SandboxMode::WorkspaceWrite),
        "danger-full-access" => Ok(SandboxMode::DangerFullAccess),
        _ => anyhow::bail!("unknown sandbox mode: {value}"),
    }
}

fn parse_approval_policy(value: &str) -> anyhow::Result<ApprovalPolicy> {
    match value {
        "never" => Ok(ApprovalPolicy::Never),
        "on-request" => Ok(ApprovalPolicy::OnRequest),
        "on-failure" => Ok(ApprovalPolicy::OnFailure),
        _ => anyhow::bail!("unknown approval policy: {value}"),
    }
}

fn read_prompt(prompt: Option<String>) -> anyhow::Result<String> {
    if let Some(prompt) = prompt {
        return Ok(prompt);
    }

    let mut buffer = String::new();
    io::stdin()
        .read_to_string(&mut buffer)
        .context("failed to read prompt from stdin")?;
    if buffer.trim().is_empty() {
        anyhow::bail!("prompt is required as an argument or via stdin");
    }
    Ok(buffer)
}

fn resolve_attachments_for_input(
    parsed: &SessionInput,
    cwd: &Path,
) -> anyhow::Result<Vec<grok_state::FileAttachment>> {
    match prompt_text_from_session_input(parsed) {
        Some(prompt) => {
            let resolution = resolve_file_mentions(prompt, cwd);
            if resolution.blocks_send() {
                anyhow::bail!(render_file_mention_feedback(&resolution).join("\n"));
            }
            Ok(resolution.attachments)
        }
        None => Ok(Vec::new()),
    }
}

fn resolve_attachments_for_input_with_feedback(
    parsed: &SessionInput,
    cwd: &Path,
) -> Result<Vec<grok_state::FileAttachment>, Vec<String>> {
    match prompt_text_from_session_input(parsed) {
        Some(prompt) => {
            let resolution = resolve_file_mentions(prompt, cwd);
            if resolution.blocks_send() {
                Err(render_file_mention_feedback(&resolution))
            } else {
                Ok(resolution.attachments)
            }
        }
        None => Ok(Vec::new()),
    }
}

fn prompt_text_from_session_input(parsed: &SessionInput) -> Option<&str> {
    match parsed {
        SessionInput::Message(message) => Some(message.as_str()),
        SessionInput::ActivateSkill { remainder, .. } => {
            Some(remainder.as_deref().unwrap_or_default())
        }
        SessionInput::Command(_) => None,
    }
}

fn activated_skill_from_input(parsed: &SessionInput) -> Option<String> {
    match parsed {
        SessionInput::ActivateSkill { skill_name, .. } => Some(skill_name.clone()),
        _ => None,
    }
}

fn exec_input_from_session_input(parsed: SessionInput) -> ExecInput {
    match parsed {
        SessionInput::Message(message) => ExecInput::Prompt(message),
        SessionInput::ActivateSkill { remainder, .. } => {
            ExecInput::Prompt(remainder.unwrap_or_default())
        }
        SessionInput::Command(TuiCommand::EnterPlanMode) => ExecInput::Control("/plan".to_string()),
        SessionInput::Command(TuiCommand::ExitPlanMode) => ExecInput::Control("/chat".to_string()),
        SessionInput::Command(TuiCommand::SetModel(model)) => {
            ExecInput::Control(format!("/model {model}"))
        }
        SessionInput::Command(TuiCommand::Mcp) => ExecInput::Control("/mcp".to_string()),
        SessionInput::Command(TuiCommand::Agents) => ExecInput::Control("/agents".to_string()),
        SessionInput::Command(TuiCommand::Resume(_)) => ExecInput::Control("/resume".to_string()),
        SessionInput::Command(TuiCommand::Fork(_)) => ExecInput::Control("/fork".to_string()),
        // Help is handled before exec_input_from_session_input is called; this arm is unreachable.
        SessionInput::Command(TuiCommand::Help) => ExecInput::Prompt(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_activation_extracts_skill_and_remaining_prompt() {
        let parsed = SessionInput::ActivateSkill {
            skill_name: "code-review".to_string(),
            remainder: Some("inspect src".to_string()),
        };
        assert_eq!(
            activated_skill_from_input(&parsed),
            Some("code-review".to_string())
        );
        assert_eq!(
            exec_input_from_session_input(parsed),
            ExecInput::Prompt("inspect src".to_string())
        );
    }

    #[test]
    fn bare_skill_activation_does_not_turn_into_prompt_text() {
        let parsed = SessionInput::ActivateSkill {
            skill_name: "code-review".to_string(),
            remainder: None,
        };
        assert_eq!(
            exec_input_from_session_input(parsed),
            ExecInput::Prompt(String::new())
        );
    }

    #[test]
    fn sandbox_parser_accepts_expected_values() {
        assert!(matches!(
            parse_sandbox_mode("read-only").unwrap(),
            SandboxMode::ReadOnly
        ));
        assert!(parse_sandbox_mode("bogus").is_err());
    }
}
