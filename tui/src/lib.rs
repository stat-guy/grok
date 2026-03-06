use crossterm::cursor::{Hide, MoveToColumn, MoveUp, Show};
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::execute;
use crossterm::style::{Color, ResetColor, SetBackgroundColor, SetForegroundColor};
use crossterm::terminal::{self, Clear, ClearType, disable_raw_mode, enable_raw_mode};
use grok_modes::CollaborationMode;
use grok_state::{FileAttachment, SessionMetadata};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAX_ATTACHMENT_BYTES: u64 = 48 * 1024 * 1024;
const PREVIEW_BYTES: usize = 16 * 1024;
const SUGGESTION_LIMIT: usize = 6;
const PROMPT_PREFIX: &str = "› ";
const PROMPT_PLACEHOLDER: &str = "Ask Grok to do anything";
const FOOTER_LEFT: &str = "  ? for shortcuts";
const FOOTER_RIGHT: &str = "tab completes";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionInput {
    Message(String),
    Command(TuiCommand),
    ActivateSkill {
        skill_name: String,
        remainder: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiCommand {
    SetModel(String),
    EnterPlanMode,
    ExitPlanMode,
    Resume(Option<Uuid>),
    Fork(Option<Uuid>),
    Mcp,
    Agents,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMentionSuggestion {
    pub mention: String,
    pub matches: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileMentionResolution {
    pub prompt: String,
    pub attachments: Vec<FileAttachment>,
    pub suggestions: Vec<FileMentionSuggestion>,
    pub rejected: Vec<String>,
}

impl FileMentionResolution {
    pub fn blocks_send(&self) -> bool {
        !self.rejected.is_empty() || !self.suggestions.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerSuggestionKind {
    Command,
    Skill,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerSuggestion {
    pub value: String,
    pub detail: String,
    pub kind: ComposerSuggestionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveToken {
    start: usize,
    end: usize,
    text: String,
}

#[derive(Debug, Clone)]
struct ComposerState {
    buffer: String,
    cursor: usize,
    suggestions: Vec<ComposerSuggestion>,
    selected: usize,
}

impl ComposerState {
    fn new() -> Self {
        Self {
            buffer: String::new(),
            cursor: 0,
            suggestions: Vec::new(),
            selected: 0,
        }
    }

    fn refresh_suggestions(&mut self, cwd: &Path, available_skills: &[String]) {
        let next = composer_suggestions(&self.buffer, self.cursor, cwd, available_skills);
        if next != self.suggestions {
            self.selected = 0;
        } else if !next.is_empty() {
            self.selected = self.selected.min(next.len().saturating_sub(1));
        }
        self.suggestions = next;
    }

    fn insert_char(&mut self, character: char) {
        self.buffer.insert(self.cursor, character);
        self.cursor += character.len_utf8();
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor -= 1;
        self.buffer.remove(self.cursor);
    }

    fn delete(&mut self) {
        if self.cursor >= self.buffer.len() {
            return;
        }
        self.buffer.remove(self.cursor);
    }

    fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    fn move_right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.buffer.len());
    }

    fn move_home(&mut self) {
        self.cursor = 0;
    }

    fn move_end(&mut self) {
        self.cursor = self.buffer.len();
    }

    fn select_prev(&mut self) {
        if self.suggestions.is_empty() {
            return;
        }
        if self.selected == 0 {
            self.selected = self.suggestions.len() - 1;
        } else {
            self.selected -= 1;
        }
    }

    fn select_next(&mut self) {
        if self.suggestions.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.suggestions.len();
    }

    fn accept_selection(&mut self) -> bool {
        let Some(suggestion) = self.suggestions.get(self.selected).cloned() else {
            return false;
        };
        let Some(token) = active_token(&self.buffer, self.cursor) else {
            return false;
        };
        self.buffer
            .replace_range(token.start..token.end, &suggestion.value);
        self.cursor = token.start + suggestion.value.len();
        if !suggestion.value.ends_with('/') {
            self.buffer.insert(self.cursor, ' ');
            self.cursor += 1;
        }
        true
    }
}

pub fn parse_session_input(raw: &str, available_skills: &[String]) -> SessionInput {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SessionInput::Message(String::new());
    }

    if let Some(activation) = parse_skill_activation(trimmed, available_skills) {
        return activation;
    }

    if trimmed == "/plan" {
        return SessionInput::Command(TuiCommand::EnterPlanMode);
    }
    if trimmed == "/chat" {
        return SessionInput::Command(TuiCommand::ExitPlanMode);
    }
    if trimmed == "/mcp" {
        return SessionInput::Command(TuiCommand::Mcp);
    }
    if trimmed == "/agents" {
        return SessionInput::Command(TuiCommand::Agents);
    }
    if let Some(model) = trimmed.strip_prefix("/model ") {
        let model = model.trim();
        if !model.is_empty() {
            return SessionInput::Command(TuiCommand::SetModel(model.to_string()));
        }
    }
    if let Some(command) = parse_session_route_command(trimmed, "/resume", TuiCommand::Resume) {
        return SessionInput::Command(command);
    }
    if let Some(command) = parse_session_route_command(trimmed, "/fork", TuiCommand::Fork) {
        return SessionInput::Command(command);
    }

    SessionInput::Message(raw.to_string())
}

pub fn read_composer_line(cwd: &Path, available_skills: &[String]) -> io::Result<Option<String>> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        let mut line = String::new();
        let bytes = io::stdin().read_line(&mut line)?;
        if bytes == 0 {
            return Ok(None);
        }
        return Ok(Some(line));
    }

    let mut stdout = io::stdout();
    enable_raw_mode()?;
    execute!(stdout, Hide)?;

    let mut state = ComposerState::new();
    state.refresh_suggestions(cwd, available_skills);
    render_composer(&mut stdout, &state)?;

    loop {
        if let Event::Key(key) = event::read()? {
            match key.code {
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    teardown_composer(&mut stdout)?;
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "interactive input interrupted",
                    ));
                }
                KeyCode::Char('d')
                    if key.modifiers.contains(KeyModifiers::CONTROL) && state.buffer.is_empty() =>
                {
                    teardown_composer(&mut stdout)?;
                    writeln!(stdout)?;
                    return Ok(None);
                }
                KeyCode::Char(character)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    state.insert_char(character);
                }
                KeyCode::Backspace => state.backspace(),
                KeyCode::Delete => state.delete(),
                KeyCode::Left => state.move_left(),
                KeyCode::Right => state.move_right(),
                KeyCode::Home => state.move_home(),
                KeyCode::End => state.move_end(),
                KeyCode::Up => state.select_prev(),
                KeyCode::Down => state.select_next(),
                KeyCode::Tab => {
                    if state.accept_selection() {
                        state.refresh_suggestions(cwd, available_skills);
                    }
                }
                KeyCode::Esc => {
                    state.suggestions.clear();
                    state.selected = 0;
                }
                KeyCode::Enter => {
                    teardown_composer(&mut stdout)?;
                    writeln!(stdout)?;
                    return Ok(Some(state.buffer));
                }
                _ => {}
            }
            state.refresh_suggestions(cwd, available_skills);
            render_composer(&mut stdout, &state)?;
        }
    }
}

pub fn composer_suggestions(
    raw: &str,
    cursor: usize,
    cwd: &Path,
    available_skills: &[String],
) -> Vec<ComposerSuggestion> {
    let Some(token) = active_token(raw, cursor) else {
        return Vec::new();
    };

    if token.text.starts_with('/') {
        return command_suggestions(&token.text);
    }
    if token.text.starts_with('$') {
        return skill_suggestions(&token.text, available_skills);
    }
    if token.text.starts_with('@') {
        return file_suggestions(&token.text, cwd);
    }
    Vec::new()
}

pub fn resolve_file_mentions(raw: &str, cwd: &Path) -> FileMentionResolution {
    let mut resolution = FileMentionResolution {
        prompt: raw.to_string(),
        ..FileMentionResolution::default()
    };

    for token in raw.split_whitespace() {
        let Some(candidate) = token.strip_prefix('@') else {
            continue;
        };
        let mention = trim_trailing_punctuation(candidate);
        if mention.is_empty() {
            continue;
        }
        let mention_with_sigil = format!("@{mention}");
        let resolved = resolve_candidate_path(mention, cwd);
        if !resolved.exists() {
            resolution.suggestions.push(FileMentionSuggestion {
                mention: mention_with_sigil,
                matches: suggest_paths(mention, cwd, SUGGESTION_LIMIT),
            });
            continue;
        }
        if !resolved.is_file() {
            resolution.suggestions.push(FileMentionSuggestion {
                mention: mention_with_sigil,
                matches: suggest_directory_entries(mention, &resolved, cwd, SUGGESTION_LIMIT),
            });
            continue;
        }

        match build_attachment(&mention_with_sigil, &resolved) {
            Ok(attachment) => resolution.attachments.push(attachment),
            Err(reason) => resolution
                .rejected
                .push(format!("{mention_with_sigil}: {reason}")),
        }
    }

    resolution
}

pub fn render_file_mention_feedback(resolution: &FileMentionResolution) -> Vec<String> {
    let mut lines = Vec::new();
    for rejection in &resolution.rejected {
        lines.push(format!("Attachment rejected: {rejection}"));
    }
    for suggestion in &resolution.suggestions {
        if suggestion.matches.is_empty() {
            lines.push(format!("No matching files for {}", suggestion.mention));
        } else {
            lines.push(format!(
                "{} suggestions: {}",
                suggestion.mention,
                suggestion.matches.join(", ")
            ));
        }
    }
    lines
}

pub fn render_startup_banner(version: &str, model: &str, cwd: &Path) -> Vec<String> {
    let directory = abbreviate_home(cwd);
    let version = if version.starts_with('v') {
        version.to_string()
    } else {
        format!("v{version}")
    };
    let rows = [
        format!(">_ Grok CLI ({version})"),
        String::new(),
        format!("model:     {model}   /model to change"),
        format!("directory: {directory}"),
    ];
    let width = rows
        .iter()
        .map(|row| row.chars().count())
        .max()
        .unwrap_or(0);
    let top = format!("╭{}╮", "─".repeat(width + 2));
    let bottom = format!("╰{}╯", "─".repeat(width + 2));

    let mut lines = vec![top];
    for row in rows {
        lines.push(format!("│ {:width$} │", row, width = width));
    }
    lines.push(bottom);
    lines.push(
        "Tip: Try `--auto` for immediate terminal and file control, `@file` for direct attachments, and the multi-agent research model when you want parallel investigation."
            .to_string(),
    );
    lines
}

pub fn default_command_hints() -> Vec<String> {
    vec![
        "/plan".to_string(),
        "/chat".to_string(),
        "/model <name>".to_string(),
        "/resume [session_id]".to_string(),
        "/fork [session_id]".to_string(),
        "/mcp".to_string(),
        "/agents".to_string(),
        "$skillname".to_string(),
        "@relative/or/absolute/path".to_string(),
    ]
}

pub fn render_pending_status(model: &str) -> String {
    format!("\x1b[2mGrok is working with {model}...\x1b[0m")
}

pub fn clear_pending_status_line() -> &'static str {
    "\r\x1b[2K"
}

pub fn render_terminal_markdown(input: &str) -> String {
    let mut rendered = String::new();
    let mut in_code_block = false;

    for line in input.lines() {
        let trimmed = line.trim_end();
        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            if !rendered.ends_with("\n\n") && !rendered.is_empty() {
                rendered.push('\n');
            }
            continue;
        }

        if in_code_block {
            rendered.push_str("\x1b[36m");
            rendered.push_str(trimmed);
            rendered.push_str("\x1b[0m\n");
            continue;
        }

        if trimmed.is_empty() {
            rendered.push('\n');
            continue;
        }

        if let Some(content) = trimmed.strip_prefix("# ") {
            rendered.push_str("\x1b[1m\x1b[4m");
            rendered.push_str(&style_inline_markdown(content));
            rendered.push_str("\x1b[0m\n");
            continue;
        }
        if let Some(content) = trimmed.strip_prefix("## ") {
            rendered.push_str("\x1b[1m");
            rendered.push_str(&style_inline_markdown(content));
            rendered.push_str("\x1b[0m\n");
            continue;
        }
        if let Some(content) = trimmed.strip_prefix("> ") {
            rendered.push_str("\x1b[32m");
            rendered.push_str(&style_inline_markdown(content));
            rendered.push_str("\x1b[0m\n");
            continue;
        }

        rendered.push_str(&style_inline_markdown(trimmed));
        rendered.push('\n');
    }

    while rendered.ends_with("\n\n\n") {
        rendered.pop();
    }
    rendered
}

fn footer_line(width: usize) -> String {
    let left = FOOTER_LEFT;
    let right = FOOTER_RIGHT;
    let left_width = left.chars().count();
    let right_width = right.chars().count();
    if left_width + right_width >= width {
        return truncate_for_width(&format!("{left} {right}"), width);
    }
    format!(
        "{left}{}{right}",
        " ".repeat(width - left_width - right_width)
    )
}

fn truncate_for_width(value: &str, width: usize) -> String {
    let mut truncated = value.chars().take(width).collect::<String>();
    let len = truncated.chars().count();
    if len < width {
        truncated.push_str(&" ".repeat(width - len));
    }
    truncated
}

fn style_inline_markdown(input: &str) -> String {
    let mut rendered = String::new();
    let chars = input.chars().collect::<Vec<_>>();
    let mut index = 0usize;

    while index < chars.len() {
        if index + 1 < chars.len() && chars[index] == '*' && chars[index + 1] == '*' {
            if let Some(end) = find_delimiter(&chars, index + 2, "**") {
                rendered.push_str("\x1b[1m");
                rendered.push_str(&chars[index + 2..end].iter().collect::<String>());
                rendered.push_str("\x1b[0m");
                index = end + 2;
                continue;
            }
        }
        if chars[index] == '`' {
            if let Some(end) = chars[index + 1..].iter().position(|c| *c == '`') {
                let end_index = index + 1 + end;
                rendered.push_str("\x1b[36m");
                rendered.push_str(&chars[index + 1..end_index].iter().collect::<String>());
                rendered.push_str("\x1b[0m");
                index = end_index + 1;
                continue;
            }
        }
        if chars[index] == '[' {
            if let Some(close_bracket) = chars[index + 1..].iter().position(|c| *c == ']') {
                let label_end = index + 1 + close_bracket;
                if chars.get(label_end + 1) == Some(&'(') {
                    if let Some(close_paren) = chars[label_end + 2..].iter().position(|c| *c == ')')
                    {
                        rendered.push_str("\x1b[36m\x1b[4m");
                        rendered.push_str(&chars[index + 1..label_end].iter().collect::<String>());
                        rendered.push_str("\x1b[0m");
                        index = label_end + 3 + close_paren;
                        continue;
                    }
                }
            }
        }
        rendered.push(chars[index]);
        index += 1;
    }

    rendered
}

fn find_delimiter(chars: &[char], start: usize, delimiter: &str) -> Option<usize> {
    let pattern = delimiter.chars().collect::<Vec<_>>();
    let end = chars.len().saturating_sub(pattern.len()) + 1;
    for index in start..end {
        if chars[index..index + pattern.len()] == pattern[..] {
            return Some(index);
        }
    }
    None
}

pub fn render_status_header(
    session: &SessionMetadata,
    auto: bool,
    route_detail: &str,
    skills_discovered: bool,
) -> Vec<String> {
    let mode_label = match session.mode {
        CollaborationMode::Default => "CHAT",
        CollaborationMode::Plan => "PLAN MODE",
    };
    let safety = if auto {
        format!(
            "approval={} sandbox={} (--auto)",
            session.approval_policy, session.sandbox_mode
        )
    } else {
        format!(
            "approval={} sandbox={}",
            session.approval_policy, session.sandbox_mode
        )
    };
    let visible_skills = if session.activated_skills.is_empty() {
        if skills_discovered {
            "$skillname available".to_string()
        } else {
            "none discovered".to_string()
        }
    } else {
        session.activated_skills.join(", ")
    };
    let workspace = session
        .worktree_dir
        .as_ref()
        .map(|path| format!("worker={}", abbreviate_home(path)))
        .unwrap_or_else(|| "worker=main".to_string());

    vec![
        format!("Session: {}", session.session_id),
        format!("Route: {route_detail}"),
        format!("Mode: {mode_label}"),
        format!("Safety: {safety}"),
        format!("Model: {}", session.model),
        format!("Skills: {visible_skills}"),
        format!("Workspace: {workspace}"),
    ]
}

fn render_composer(stdout: &mut io::Stdout, state: &ComposerState) -> io::Result<()> {
    let width = terminal::size()
        .map(|(width, _)| width as usize)
        .unwrap_or(100)
        .max(24);
    let (visible_buffer, visible_cursor) = buffer_viewport(&state.buffer, state.cursor, width);
    let prompt_width = PROMPT_PREFIX.chars().count();
    let cursor_column = if state.buffer.is_empty() {
        prompt_width
    } else {
        prompt_width + visible_cursor
    } as u16;

    execute!(stdout, MoveToColumn(0), Clear(ClearType::FromCursorDown))?;
    execute!(
        stdout,
        SetBackgroundColor(Color::DarkGrey),
        SetForegroundColor(Color::White)
    )?;
    write!(stdout, "{PROMPT_PREFIX}")?;
    if state.buffer.is_empty() {
        execute!(stdout, SetForegroundColor(Color::Grey))?;
        write!(stdout, "{PROMPT_PLACEHOLDER}")?;
    } else {
        execute!(stdout, SetForegroundColor(Color::White))?;
        write!(stdout, "{visible_buffer}")?;
    }
    let filled_width = prompt_width
        + if state.buffer.is_empty() {
            PROMPT_PLACEHOLDER.chars().count()
        } else {
            visible_buffer.chars().count()
        };
    if filled_width < width {
        write!(stdout, "{}", " ".repeat(width - filled_width))?;
    }
    execute!(stdout, ResetColor)?;

    let mut extra_lines = 0u16;
    if !state.suggestions.is_empty() {
        for (index, suggestion) in state.suggestions.iter().enumerate() {
            let marker = if index == state.selected { '›' } else { ' ' };
            let detail = format!("{marker} {}  {}", suggestion.value, suggestion.detail);
            write!(stdout, "\r\n{}", truncate_for_width(&detail, width))?;
            extra_lines += 1;
        }
    } else {
        write!(stdout, "\r\n{}", footer_line(width))?;
        extra_lines = 1;
    }

    if extra_lines > 0 {
        execute!(stdout, MoveUp(extra_lines))?;
    }
    execute!(stdout, MoveToColumn(cursor_column))?;
    stdout.flush()
}

fn teardown_composer(stdout: &mut io::Stdout) -> io::Result<()> {
    disable_raw_mode()?;
    execute!(stdout, Show)
}

fn buffer_viewport(buffer: &str, cursor: usize, terminal_width: usize) -> (String, usize) {
    let available = terminal_width
        .saturating_sub(PROMPT_PREFIX.chars().count())
        .max(16);
    if buffer.len() <= available {
        return (buffer.to_string(), cursor);
    }

    let mut start = cursor.saturating_sub(available / 2);
    if start + available > buffer.len() {
        start = buffer.len().saturating_sub(available);
    }
    let end = (start + available).min(buffer.len());
    let mut visible = buffer[start..end].to_string();
    let mut visible_cursor = cursor.saturating_sub(start);

    if start > 0 && !visible.is_empty() {
        visible.replace_range(..1, "<");
        visible_cursor = visible_cursor.max(1);
    }
    if end < buffer.len() {
        if visible.len() == available {
            visible.pop();
        }
        visible.push('>');
    }

    (visible, visible_cursor)
}

fn active_token(raw: &str, cursor: usize) -> Option<ActiveToken> {
    let bytes = raw.as_bytes();
    if cursor > bytes.len() {
        return None;
    }

    let mut start = cursor;
    while start > 0 && !bytes[start - 1].is_ascii_whitespace() {
        start -= 1;
    }

    let mut end = cursor;
    while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
        end += 1;
    }

    if start == end {
        return None;
    }

    Some(ActiveToken {
        start,
        end,
        text: raw[start..end].to_string(),
    })
}

fn command_suggestions(prefix: &str) -> Vec<ComposerSuggestion> {
    let commands = [
        ("/plan", "enter plan mode"),
        ("/chat", "return to chat mode"),
        ("/model ", "switch the active model"),
        ("/resume ", "resume a saved session"),
        ("/fork ", "fork into a worker session"),
        ("/mcp", "show MCP server status"),
        ("/agents", "show worker session tree"),
    ];
    commands
        .into_iter()
        .filter(|(command, _)| command.starts_with(prefix))
        .map(|(command, detail)| ComposerSuggestion {
            value: command.to_string(),
            detail: detail.to_string(),
            kind: ComposerSuggestionKind::Command,
        })
        .take(SUGGESTION_LIMIT)
        .collect()
}

fn skill_suggestions(prefix: &str, available_skills: &[String]) -> Vec<ComposerSuggestion> {
    let prefix = prefix.trim_start_matches('$').to_ascii_lowercase();
    available_skills
        .iter()
        .filter(|skill| skill.to_ascii_lowercase().starts_with(&prefix))
        .map(|skill| ComposerSuggestion {
            value: format!("${skill}"),
            detail: "activate this skill".to_string(),
            kind: ComposerSuggestionKind::Skill,
        })
        .take(SUGGESTION_LIMIT)
        .collect()
}

fn file_suggestions(prefix: &str, cwd: &Path) -> Vec<ComposerSuggestion> {
    let mention = trim_trailing_punctuation(prefix.trim_start_matches('@'));
    let resolved = resolve_candidate_path(mention, cwd);
    let matches = if resolved.is_dir() {
        suggest_directory_entries(mention, &resolved, cwd, SUGGESTION_LIMIT)
    } else {
        suggest_paths(mention, cwd, SUGGESTION_LIMIT)
    };

    matches
        .into_iter()
        .map(|value| ComposerSuggestion {
            detail: if value.ends_with('/') {
                "directory".to_string()
            } else {
                "attach file".to_string()
            },
            value,
            kind: ComposerSuggestionKind::File,
        })
        .collect()
}

fn build_attachment(mention: &str, path: &Path) -> Result<FileAttachment, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "files must be 48 MB or smaller (got {} bytes)",
            metadata.len()
        ));
    }

    let media_type = classify_attachment(path)?;
    let preview = read_attachment_preview(path, &media_type)?;
    Ok(FileAttachment {
        mention: mention.to_string(),
        path: path.display().to_string(),
        media_type,
        size_bytes: metadata.len(),
        uploaded_file_id: None,
        truncated: metadata.len() > PREVIEW_BYTES as u64,
        content: preview,
    })
}

fn classify_attachment(path: &Path) -> Result<String, String> {
    let extension = path
        .extension()
        .and_then(|segment| segment.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if extension == "pdf" {
        return Ok("application/pdf".to_string());
    }

    if matches!(
        extension.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "svg"
            | "mp3"
            | "wav"
            | "m4a"
            | "mp4"
            | "mov"
            | "avi"
            | "zip"
            | "gz"
            | "tar"
            | "rar"
            | "7z"
            | "doc"
            | "docx"
            | "ppt"
            | "pptx"
            | "xls"
            | "xlsx"
            | "dmg"
            | "pkg"
            | "exe"
            | "bin"
    ) {
        return Err(
            "xAI file attachments are limited to PDFs and text-based document formats".to_string(),
        );
    }

    let sample = fs::read(path).map_err(|error| error.to_string())?;
    let sample = &sample[..sample.len().min(8192)];
    if sample.contains(&0) {
        return Err("binary files are not supported as chat attachments".to_string());
    }
    std::str::from_utf8(sample)
        .map_err(|_| "attachment must be a UTF-8 text-based document or PDF".to_string())?;
    Ok("text/plain".to_string())
}

fn read_attachment_preview(path: &Path, media_type: &str) -> Result<String, String> {
    if media_type == "application/pdf" {
        return Ok(String::new());
    }
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let preview = &bytes[..bytes.len().min(PREVIEW_BYTES)];
    Ok(String::from_utf8(preview.to_vec())
        .map_err(|_| "attachment preview must be UTF-8".to_string())?)
}

fn resolve_candidate_path(mention: &str, cwd: &Path) -> PathBuf {
    let candidate = PathBuf::from(mention);
    if candidate.is_absolute() {
        candidate
    } else {
        cwd.join(candidate)
    }
}

fn suggest_paths(mention: &str, cwd: &Path, limit: usize) -> Vec<String> {
    let candidate = PathBuf::from(mention);
    let (base_dir, prefix) = if mention.contains('/') {
        let base = candidate.parent().map(PathBuf::from).unwrap_or_default();
        let prefix = candidate
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string();
        (
            if candidate.is_absolute() {
                base
            } else {
                cwd.join(base)
            },
            prefix,
        )
    } else {
        (cwd.to_path_buf(), mention.to_string())
    };

    collect_path_suggestions(&base_dir, &prefix, cwd, limit)
}

fn suggest_directory_entries(
    _mention: &str,
    directory: &Path,
    cwd: &Path,
    limit: usize,
) -> Vec<String> {
    collect_path_suggestions(directory, "", cwd, limit)
}

fn collect_path_suggestions(
    base_dir: &Path,
    prefix: &str,
    cwd: &Path,
    limit: usize,
) -> Vec<String> {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return Vec::new();
    };

    let mut matches = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?.to_string();
            if !prefix.is_empty() && !name.starts_with(prefix) {
                return None;
            }
            let rendered = path
                .strip_prefix(cwd)
                .ok()
                .map(|relative| relative.display().to_string())
                .unwrap_or_else(|| path.display().to_string());
            let suffix = if path.is_dir() { "/" } else { "" };
            Some(format!("@{rendered}{suffix}"))
        })
        .collect::<Vec<_>>();
    matches.sort();
    matches.truncate(limit);
    matches
}

fn trim_trailing_punctuation(input: &str) -> &str {
    input.trim_end_matches(|character: char| {
        matches!(character, ',' | '.' | ';' | ':' | ')' | ']' | '}')
    })
}

fn parse_skill_activation(trimmed: &str, available_skills: &[String]) -> Option<SessionInput> {
    let (head, tail) = split_first_token(trimmed);
    let skill_name = head.strip_prefix('$')?;
    if !available_skills
        .iter()
        .any(|candidate| candidate == skill_name)
    {
        return None;
    }

    let remainder = tail
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    Some(SessionInput::ActivateSkill {
        skill_name: skill_name.to_string(),
        remainder,
    })
}

fn parse_session_route_command<F>(trimmed: &str, prefix: &str, build: F) -> Option<TuiCommand>
where
    F: FnOnce(Option<Uuid>) -> TuiCommand,
{
    if trimmed == prefix {
        return Some(build(None));
    }

    let remainder = trimmed.strip_prefix(prefix)?.trim();
    if remainder.is_empty() {
        return Some(build(None));
    }
    let session_id = Uuid::parse_str(remainder).ok()?;
    Some(build(Some(session_id)))
}

fn split_first_token(input: &str) -> (&str, Option<&str>) {
    if let Some(index) = input.find(char::is_whitespace) {
        (&input[..index], Some(&input[index + 1..]))
    } else {
        (input, None)
    }
}

fn abbreviate_home(path: &Path) -> String {
    let rendered = path.display().to_string();
    if let Some(home) = dirs::home_dir() {
        let home = home.display().to_string();
        if rendered == home {
            return "~".to_string();
        }
        if let Some(suffix) = rendered.strip_prefix(&(home + "/")) {
            return format!("~/{suffix}");
        }
    }
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;
    use grok_config::TrustLevel;
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn parses_exact_skill_activation() {
        let parsed = parse_session_input(
            "$research-skill run this",
            &[String::from("research-skill")],
        );
        assert_eq!(
            parsed,
            SessionInput::ActivateSkill {
                skill_name: "research-skill".to_string(),
                remainder: Some("run this".to_string()),
            }
        );
    }

    #[test]
    fn leaves_unknown_dollar_prefixed_text_as_message() {
        let parsed =
            parse_session_input("$not-a-skill run this", &[String::from("research-skill")]);
        assert_eq!(
            parsed,
            SessionInput::Message("$not-a-skill run this".to_string())
        );
    }

    #[test]
    fn never_treats_slash_skill_as_a_command() {
        let parsed =
            parse_session_input("/skill research-skill", &[String::from("research-skill")]);
        assert_eq!(
            parsed,
            SessionInput::Message("/skill research-skill".to_string())
        );
    }

    #[test]
    fn parses_plan_and_model_commands() {
        assert_eq!(
            parse_session_input("/plan", &[]),
            SessionInput::Command(TuiCommand::EnterPlanMode)
        );
        assert_eq!(
            parse_session_input("/model grok-4.20", &[]),
            SessionInput::Command(TuiCommand::SetModel("grok-4.20".to_string()))
        );
    }

    #[test]
    fn status_header_marks_discovered_skills() {
        let session = SessionMetadata::new(
            PathBuf::from("/tmp/project"),
            "New session",
            "grok-4.20-experimental-beta-0304-reasoning",
            CollaborationMode::Default,
            TrustLevel::Trusted,
        );
        let header = render_status_header(&session, false, "new session", true);
        assert!(
            header
                .iter()
                .any(|line| line.contains("$skillname available"))
        );
    }

    #[test]
    fn resolves_text_attachment_and_rejects_binary_file() {
        let temp = tempdir().expect("tempdir");
        let cwd = temp.path();
        fs::write(cwd.join("notes.txt"), "hello\nworld\n").expect("write text file");
        fs::write(cwd.join("photo.png"), [0, 159, 146, 150]).expect("write binary file");

        let resolution = resolve_file_mentions("review @notes.txt but reject @photo.png", cwd);
        assert_eq!(resolution.attachments.len(), 1);
        assert_eq!(resolution.attachments[0].media_type, "text/plain");
        assert_eq!(resolution.rejected.len(), 1);
    }

    #[test]
    fn suggests_missing_paths_before_send() {
        let temp = tempdir().expect("tempdir");
        let cwd = temp.path();
        fs::write(cwd.join("README.md"), "hello").expect("write readme");
        fs::write(cwd.join("ROADMAP.md"), "hello").expect("write roadmap");

        let resolution = resolve_file_mentions("look at @REA", cwd);
        assert!(resolution.attachments.is_empty());
        assert!(resolution.rejected.is_empty());
        assert_eq!(resolution.suggestions.len(), 1);
        assert!(
            resolution.suggestions[0]
                .matches
                .iter()
                .any(|value| value == "@README.md")
        );
    }

    #[test]
    fn suggests_commands_skills_and_files_in_composer() {
        let temp = tempdir().expect("tempdir");
        let cwd = temp.path();
        fs::write(cwd.join("README.md"), "hello").expect("write readme");

        let commands = composer_suggestions("/ag", 3, cwd, &[]);
        assert!(commands.iter().any(|item| item.value == "/agents"));

        let skills = composer_suggestions("$gro", 4, cwd, &["grok-x".to_string()]);
        assert!(skills.iter().any(|item| item.value == "$grok-x"));

        let files = composer_suggestions("check @REA", 10, cwd, &[]);
        assert!(files.iter().any(|item| item.value == "@README.md"));
    }

    #[test]
    fn tab_completion_keeps_cursor_moving_forward() {
        let mut state = ComposerState {
            buffer: "@REA".to_string(),
            cursor: 4,
            suggestions: vec![ComposerSuggestion {
                value: "@README.md".to_string(),
                detail: "attach file".to_string(),
                kind: ComposerSuggestionKind::File,
            }],
            selected: 0,
        };
        assert!(state.accept_selection());
        assert_eq!(state.buffer, "@README.md ");
        assert_eq!(state.cursor, state.buffer.len());
    }

    #[test]
    fn renders_codex_style_startup_banner() {
        let lines = render_startup_banner("0.1.0", "grok-4-fast", Path::new("/tmp/project"));
        assert!(lines[0].starts_with('╭'));
        assert!(
            lines
                .iter()
                .any(|line| line.contains(">_ Grok CLI (v0.1.0)"))
        );
        assert!(lines.iter().any(|line| line.contains("Tip:")));
    }

    #[test]
    fn terminal_markdown_renderer_styles_common_constructs() {
        let rendered = render_terminal_markdown(
            "# Title

**bold** and `code`
> quote",
        );
        assert!(rendered.contains("\x1b[1m\x1b[4mTitle\x1b[0m"));
        assert!(rendered.contains("\x1b[1mbold\x1b[0m"));
        assert!(rendered.contains("\x1b[36mcode\x1b[0m"));
        assert!(rendered.contains("\x1b[32mquote\x1b[0m"));
    }
}
