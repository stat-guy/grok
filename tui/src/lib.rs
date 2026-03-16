use crossterm::cursor::{Hide, MoveToColumn, MoveUp, Show};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyModifiers,
};
use crossterm::execute;
use crossterm::style::{Color, ResetColor, SetBackgroundColor, SetForegroundColor};
use crossterm::terminal::{self, Clear, ClearType, disable_raw_mode, enable_raw_mode};
use grok_modes::CollaborationMode;
use grok_state::FileAttachment;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAX_ATTACHMENT_BYTES: u64 = 48 * 1024 * 1024;
const PREVIEW_BYTES: usize = 16 * 1024;
const SUGGESTION_LIMIT: usize = 6;
const PROMPT_PREFIX: &str = "› ";
const PROMPT_PLACEHOLDER: &str = "Ask Grok to do anything";
const PASTE_SENTINEL: &str = "\x00PASTE\x00";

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
    Help,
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
struct PasteToken {
    start_byte: usize,
    line_count: usize,
    full_text: String,
}

#[derive(Debug, Clone)]
struct ComposerState {
    buffer: String,
    cursor: usize,
    suggestions: Vec<ComposerSuggestion>,
    selected: usize,
    paste_tokens: Vec<PasteToken>,
    history: Vec<String>,
    history_pos: Option<usize>,
    /// Saved buffer text when navigating history, so we can restore it if the
    /// user arrows back past the oldest entry.
    history_draft: String,
}

impl ComposerState {
    fn new() -> Self {
        Self {
            buffer: String::new(),
            cursor: 0,
            suggestions: Vec::new(),
            selected: 0,
            paste_tokens: Vec::new(),
            history: Vec::new(),
            history_pos: None,
            history_draft: String::new(),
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
        // Check if the cursor is immediately after a paste sentinel.
        let sentinel_len = PASTE_SENTINEL.len();
        if self.cursor >= sentinel_len
            && self.buffer[self.cursor - sentinel_len..self.cursor] == *PASTE_SENTINEL
        {
            let sentinel_start = self.cursor - sentinel_len;
            // Remove sentinel from buffer.
            self.buffer.drain(sentinel_start..self.cursor);
            self.cursor = sentinel_start;
            // Remove the corresponding PasteToken.
            self.paste_tokens.retain(|t| t.start_byte != sentinel_start);
            // Adjust start_byte of any tokens that were after this one.
            for t in &mut self.paste_tokens {
                if t.start_byte > sentinel_start {
                    t.start_byte -= sentinel_len;
                }
            }
            return;
        }
        // Find the start of the char immediately before the cursor.
        let prev = self.buffer[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.buffer.remove(prev);
        self.cursor = prev;
    }

    fn insert_paste(&mut self, text: String) {
        let line_count = text.lines().count();
        if line_count < 4 {
            // Small paste: insert chars directly.
            for ch in text.chars() {
                self.buffer.insert(self.cursor, ch);
                self.cursor += ch.len_utf8();
            }
        } else {
            // Large paste: insert sentinel and record token.
            let start_byte = self.cursor;
            for ch in PASTE_SENTINEL.chars() {
                self.buffer.insert(self.cursor, ch);
                self.cursor += ch.len_utf8();
            }
            // Adjust existing tokens whose start_byte >= start_byte.
            for t in &mut self.paste_tokens {
                if t.start_byte >= start_byte {
                    t.start_byte += PASTE_SENTINEL.len();
                }
            }
            self.paste_tokens.push(PasteToken {
                start_byte,
                line_count,
                full_text: text,
            });
        }
    }

    fn resolve_buffer(&self) -> String {
        if self.paste_tokens.is_empty() {
            return self.buffer.clone();
        }
        // Replace sentinels with full_text in reverse order to preserve byte offsets.
        let mut result = self.buffer.clone();
        let mut sorted_tokens = self.paste_tokens.clone();
        sorted_tokens.sort_by(|a, b| b.start_byte.cmp(&a.start_byte));
        for token in &sorted_tokens {
            let end = token.start_byte + PASTE_SENTINEL.len();
            if end <= result.len() {
                result.replace_range(token.start_byte..end, &token.full_text);
            }
        }
        result
    }

    fn delete(&mut self) {
        if self.cursor >= self.buffer.len() {
            return;
        }
        self.buffer.remove(self.cursor);
    }

    fn move_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor = self.buffer[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }

    fn move_right(&mut self) {
        if self.cursor >= self.buffer.len() {
            return;
        }
        self.cursor = self.buffer[self.cursor..]
            .chars()
            .next()
            .map(|c| self.cursor + c.len_utf8())
            .unwrap_or(self.buffer.len());
    }

    fn move_home(&mut self) {
        self.cursor = 0;
    }

    fn move_end(&mut self) {
        self.cursor = self.buffer.len();
    }

    fn move_word_left(&mut self) {
        // Skip any trailing spaces first, then skip over the word.
        while self.cursor > 0
            && self.buffer.as_bytes().get(self.cursor - 1) == Some(&b' ')
        {
            self.cursor -= 1;
        }
        while self.cursor > 0
            && self.buffer.as_bytes().get(self.cursor - 1) != Some(&b' ')
        {
            self.cursor -= 1;
        }
    }

    fn move_word_right(&mut self) {
        let len = self.buffer.len();
        // Skip current word characters first, then skip trailing spaces.
        while self.cursor < len && self.buffer.as_bytes()[self.cursor] != b' ' {
            self.cursor += 1;
        }
        while self.cursor < len && self.buffer.as_bytes()[self.cursor] == b' ' {
            self.cursor += 1;
        }
    }

    fn delete_word_back(&mut self) {
        let old = self.cursor;
        self.move_word_left();
        self.buffer.drain(self.cursor..old);
    }

    fn push_history(&mut self, line: &str) {
        let line = line.trim().to_string();
        if line.is_empty() {
            return;
        }
        // Avoid consecutive duplicates.
        if self.history.last().map(|s| s.as_str()) != Some(&line) {
            self.history.push(line);
        }
        self.history_pos = None;
        self.history_draft.clear();
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let new_pos = match self.history_pos {
            None => {
                // Save the current draft before we start walking history.
                self.history_draft = self.buffer.clone();
                self.history.len() - 1
            }
            Some(0) => return, // already at the oldest entry
            Some(pos) => pos - 1,
        };
        self.history_pos = Some(new_pos);
        self.buffer = self.history[new_pos].clone();
        self.cursor = self.buffer.len();
        self.paste_tokens.clear();
    }

    fn history_next(&mut self) {
        let Some(pos) = self.history_pos else { return };
        if pos + 1 < self.history.len() {
            let new_pos = pos + 1;
            self.history_pos = Some(new_pos);
            self.buffer = self.history[new_pos].clone();
            self.cursor = self.buffer.len();
            self.paste_tokens.clear();
        } else {
            // Past the newest history entry: restore the saved draft.
            self.history_pos = None;
            self.buffer = self.history_draft.clone();
            self.cursor = self.buffer.len();
            self.history_draft.clear();
            self.paste_tokens.clear();
        }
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

    if trimmed == "/help" || trimmed == "?" {
        return SessionInput::Command(TuiCommand::Help);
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

pub fn read_composer_line(
    cwd: &Path,
    available_skills: &[String],
    history: &mut Vec<String>,
) -> io::Result<Option<String>> {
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
    execute!(stdout, Hide, EnableBracketedPaste)?;

    let mut state = ComposerState::new();
    // Seed the state with history from the caller so it persists across prompts.
    state.history = history.clone();
    state.refresh_suggestions(cwd, available_skills);
    let mut last_row_count = render_composer(&mut stdout, &state, 0)?;

    loop {
        match event::read()? {
            Event::Paste(text) => {
                state.insert_paste(text);
                state.history_pos = None;
            }
            Event::Key(key) => match key.code {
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
                    *history = state.history.clone();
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
                    state.history_pos = None;
                }
                KeyCode::Backspace => {
                    state.backspace();
                    state.history_pos = None;
                }
                KeyCode::Delete => {
                    state.delete();
                    state.history_pos = None;
                }
                KeyCode::Char('w') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.delete_word_back();
                    state.history_pos = None;
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.buffer.clear();
                    state.cursor = 0;
                    state.history_pos = None;
                }
                KeyCode::Left if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.move_word_left();
                }
                KeyCode::Right if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.move_word_right();
                }
                KeyCode::Left if key.modifiers.contains(KeyModifiers::ALT) => {
                    state.move_word_left();
                }
                KeyCode::Right if key.modifiers.contains(KeyModifiers::ALT) => {
                    state.move_word_right();
                }
                KeyCode::Left => state.move_left(),
                KeyCode::Right => state.move_right(),
                KeyCode::Home => state.move_home(),
                KeyCode::End => state.move_end(),
                KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.move_home();
                }
                KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.move_end();
                }
                KeyCode::Up => {
                    if state.suggestions.is_empty() {
                        state.history_prev();
                    } else {
                        state.select_prev();
                    }
                }
                KeyCode::Down => {
                    if state.suggestions.is_empty() {
                        state.history_next();
                    } else {
                        state.select_next();
                    }
                }
                KeyCode::Tab => {
                    if state.accept_selection() {
                        state.refresh_suggestions(cwd, available_skills);
                    }
                }
                KeyCode::Esc => {
                    if !state.suggestions.is_empty() {
                        // First ESC: dismiss suggestions (existing behaviour)
                        state.suggestions.clear();
                        state.selected = 0;
                    } else if !state.buffer.is_empty() {
                        // Second ESC (or ESC with no suggestions): clear the buffer
                        state.buffer.clear();
                        state.cursor = 0;
                        state.history_pos = None;
                    }
                    // If buffer is already empty and no suggestions, ESC is a no-op
                    // (avoids accidentally quitting the session)
                }
                KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
                    // Shift+Enter: insert a literal newline into the buffer
                    // instead of submitting.  render_composer already handles
                    // multi-row display via buffer_rows, so no render changes
                    // are needed here.
                    state.insert_char('\n');
                    state.history_pos = None;
                }
                KeyCode::Enter => {
                    let resolved = state.resolve_buffer();
                    state.push_history(&resolved);
                    // Sync history back to the caller so it persists across prompts.
                    *history = state.history.clone();
                    teardown_composer(&mut stdout)?;
                    writeln!(stdout)?;
                    return Ok(Some(resolved));
                }
                _ => {}
            },
            _ => {}
        }
        state.refresh_suggestions(cwd, available_skills);
        last_row_count = render_composer(&mut stdout, &state, last_row_count)?;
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

pub fn render_compact_header(
    version: &str,
    session_id: &Uuid,
    model: &str,
    cwd: &Path,
    mode: CollaborationMode,
    approval_policy: &str,
    sandbox_mode: &str,
    auto: bool,
) -> Vec<String> {
    let width = terminal::size()
        .map(|(w, _)| w as usize)
        .unwrap_or(80)
        .max(40);

    let version = if version.starts_with('v') {
        version.to_string()
    } else {
        format!("v{version}")
    };
    let short_id = &session_id.to_string()[..8];
    let directory = abbreviate_home(cwd);
    let mode_label = match mode {
        CollaborationMode::Default => "chat",
        CollaborationMode::Plan => "plan",
    };
    let safety = if auto {
        format!("{approval_policy} / {sandbox_mode} (--auto)")
    } else {
        format!("{approval_policy} / {sandbox_mode}")
    };

    // Line 1: "  Grok CLI vX.Y.Z" left-aligned, session ID right-aligned
    let title = format!("  Grok CLI {version}");
    let id_field = format!("{short_id}");
    let pad = width.saturating_sub(title.chars().count() + id_field.chars().count());
    let line1 = format!("{title}{}{id_field}", " ".repeat(pad));

    // Line 2: model and cwd
    let line2 = format!("  model  {model:<16}  cwd  {directory}");

    // Line 3: mode and safety
    let line3 = format!("  mode   {mode_label:<14}  safety  {safety}");

    // Rule line
    let rule = "─".repeat(width);

    // Hints line
    let hints = "  /plan /model /resume  |  tab complete  |  ? help";

    vec![
        line1,
        line2,
        line3,
        String::new(),
        rule.clone(),
        hints.to_string(),
        rule,
    ]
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
    let mut in_plan_block = false;

    for line in input.lines() {
        let trimmed = line.trim_end();

        // <proposed_plan> block — render with a visible border
        if trimmed == "<proposed_plan>" {
            in_plan_block = true;
            rendered.push_str("\x1b[1m\x1b[34m");
            rendered
                .push_str("╭─ Proposed Plan ─────────────────────────────────────────────────\n");
            rendered.push_str("\x1b[0m");
            continue;
        }
        if trimmed == "</proposed_plan>" {
            in_plan_block = false;
            rendered.push_str("\x1b[1m\x1b[34m");
            rendered
                .push_str("╰──────────────────────────────────────────────────────────────────\n");
            rendered.push_str("\x1b[0m");
            continue;
        }
        if in_plan_block {
            rendered.push_str("\x1b[34m│\x1b[0m ");
            rendered.push_str(&style_inline_markdown(trimmed));
            rendered.push('\n');
            continue;
        }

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

fn buffer_rows(
    buffer: &str,
    cursor: usize,
    paste_tokens: &[PasteToken],
    terminal_width: usize,
) -> (Vec<String>, (usize, usize)) {
    let prompt_width = PROMPT_PREFIX.chars().count();
    let available = terminal_width.saturating_sub(prompt_width).max(16);

    // Build display string replacing sentinels with placeholder text.
    let mut display = buffer.to_string();
    let mut sorted_tokens = paste_tokens.to_vec();
    sorted_tokens.sort_by(|a, b| b.start_byte.cmp(&a.start_byte));
    let mut cursor_shift: i64 = 0;
    for token in &sorted_tokens {
        let placeholder = format!("[Pasted text — {} lines]", token.line_count);
        let end = token.start_byte + PASTE_SENTINEL.len();
        if end <= display.len() {
            let diff = placeholder.len() as i64 - PASTE_SENTINEL.len() as i64;
            if (token.start_byte as i64) < cursor as i64 {
                cursor_shift += diff;
            }
            display.replace_range(token.start_byte..end, &placeholder);
        }
    }

    let display_cursor = (cursor as i64 + cursor_shift).max(0) as usize;
    let display_cursor = display_cursor.min(display.len());

    // Word-wrap the display string; get per-row info including whether each
    // row is terminated by a hard newline (so the cursor walk can account
    // for the '\n' char that is consumed but not stored in any row string).
    let (rows, hard_break_after) = word_wrap_chars_with_breaks(&display, available);

    // Find cursor row and column.
    // Each hard-line boundary consumes one extra char (the '\n') that does
    // not appear in any row string, so we add 1 to the consumed count when
    // crossing a hard-break boundary.
    let mut remaining = display_cursor;
    let mut cursor_row = 0usize;
    let mut cursor_col = 0usize;
    for (row_idx, row) in rows.iter().enumerate() {
        let row_char_count = row.chars().count();
        if remaining <= row_char_count {
            cursor_row = row_idx;
            cursor_col = remaining;
            break;
        }
        remaining -= row_char_count;
        // If this row ends a hard-line segment, the '\n' is an extra char
        // in the source that the cursor offset counts but no row stores.
        if hard_break_after[row_idx] {
            if remaining == 0 {
                // Cursor is right at the newline — it belongs at col 0 of
                // the NEXT row, which the next iteration will handle.
                // Just mark current position and continue.
            }
            remaining = remaining.saturating_sub(1);
        }
        if row_idx + 1 >= rows.len() {
            cursor_row = row_idx;
            cursor_col = row_char_count;
        }
    }

    (rows, (cursor_row, cursor_col))
}

// Returns (rows, hard_break_after) where hard_break_after[i] is true when
// row i is the last display row of a hard-line segment that was followed by a
// '\n' in the source (i.e., there is still a next hard-line segment after it).
// This lets callers correctly account for the '\n' char in cursor-offset math.
fn word_wrap_chars_with_breaks(text: &str, width: usize) -> (Vec<String>, Vec<bool>) {
    if text.is_empty() {
        return (vec![String::new()], vec![false]);
    }

    // Split on hard newlines first, then apply space-based soft wrapping
    // within each segment.  A trailing '\n' produces a final empty row so
    // the cursor appears on the next line after the newline.
    let hard_lines: Vec<&str> = text.split('\n').collect();
    let hard_line_count = hard_lines.len();
    let mut rows: Vec<String> = Vec::new();
    let mut hard_break_after: Vec<bool> = Vec::new();

    for (seg_idx, hard_line) in hard_lines.iter().enumerate() {
        let is_last_segment = seg_idx + 1 == hard_line_count;

        if hard_line.is_empty() {
            rows.push(String::new());
            // A hard break follows this row unless it is the very last segment
            // (which would mean the string ended with '\n' — the final empty
            // string from split is not followed by another '\n').
            hard_break_after.push(!is_last_segment);
            continue;
        }

        // Apply space-based soft wrapping to this hard-line segment.
        let mut current_row = String::new();
        let mut current_len = 0usize;
        for word in hard_line.split_inclusive(' ') {
            let word_len = word.chars().count();
            if current_len == 0 {
                current_row.push_str(word);
                current_len += word_len;
            } else if current_len + word_len <= width {
                current_row.push_str(word);
                current_len += word_len;
            } else {
                rows.push(current_row.trim_end().to_string());
                hard_break_after.push(false); // soft wrap, no '\n'
                current_row = word.to_string();
                current_len = word_len;
            }
            // If we've exactly filled the row, flush it.
            if current_len >= width {
                rows.push(current_row.trim_end().to_string());
                hard_break_after.push(false); // soft wrap, no '\n'
                current_row = String::new();
                current_len = 0;
            }
        }
        // Flush the last partial row for this hard-line segment.
        rows.push(current_row.trim_end().to_string());
        // This last row of the segment is followed by a hard break iff there
        // is a next segment (i.e., the source had a '\n' here).
        hard_break_after.push(!is_last_segment);
    }

    if rows.is_empty() {
        rows.push(String::new());
        hard_break_after.push(false);
    }
    (rows, hard_break_after)
}

fn render_composer(
    stdout: &mut io::Stdout,
    state: &ComposerState,
    prev_row_count: u16,
) -> io::Result<u16> {
    let width = terminal::size()
        .map(|(w, _)| w as usize)
        .unwrap_or(100)
        .max(24);
    let prompt_width = PROMPT_PREFIX.chars().count();

    // Erase previous render.
    if prev_row_count > 1 {
        execute!(stdout, MoveUp(prev_row_count - 1))?;
    }
    execute!(stdout, MoveToColumn(0), Clear(ClearType::FromCursorDown))?;

    // Get wrapped rows and cursor position.
    let (rows, (cursor_row, cursor_col)) = if state.buffer.is_empty() {
        (vec![String::new()], (0, 0))
    } else {
        buffer_rows(&state.buffer, state.cursor, &state.paste_tokens, width)
    };

    let total_content_rows = rows.len() as u16;

    // Render each content row.
    for (row_idx, row) in rows.iter().enumerate() {
        if row_idx == 0 {
            execute!(
                stdout,
                SetBackgroundColor(Color::DarkGrey),
                SetForegroundColor(Color::White)
            )?;
            write!(stdout, "{PROMPT_PREFIX}")?;
            if state.buffer.is_empty() {
                execute!(
                    stdout,
                    SetForegroundColor(Color::DarkGrey),
                    crossterm::style::SetAttribute(crossterm::style::Attribute::Italic)
                )?;
                write!(stdout, "{PROMPT_PLACEHOLDER}")?;
                execute!(stdout, crossterm::style::SetAttribute(crossterm::style::Attribute::Reset))?;
                let filled = prompt_width + PROMPT_PLACEHOLDER.chars().count();
                if filled < width {
                    write!(stdout, "{}", " ".repeat(width - filled))?;
                }
            } else {
                execute!(stdout, SetForegroundColor(Color::White))?;
                write!(stdout, "{row}")?;
                let filled = prompt_width + row.chars().count();
                if filled < width {
                    write!(stdout, "{}", " ".repeat(width - filled))?;
                }
            }
            execute!(stdout, ResetColor)?;
        } else {
            // Continuation rows indented to align with first row content.
            let indent = " ".repeat(prompt_width);
            write!(stdout, "\r\n{indent}{row}")?;
        }
    }

    // Suggestions or nothing below the composer.
    let mut suggestion_lines = 0u16;
    if !state.suggestions.is_empty() {
        // Derive a context label from the active token prefix (chars before cursor up to last whitespace).
        let context_hint = {
            let before_cursor = &state.buffer[..state.cursor.min(state.buffer.len())];
            let token_start = before_cursor.rfind(char::is_whitespace).map(|i| i + 1).unwrap_or(0);
            let active_token = &before_cursor[token_start..];
            if active_token.starts_with('/') {
                "commands"
            } else if active_token.starts_with('$') {
                "skills"
            } else if active_token.starts_with('@') {
                "files"
            } else {
                "suggestions"
            }
        };
        let hint_label = format!("  tab to complete {context_hint}");
        execute!(stdout, SetForegroundColor(Color::DarkGrey))?;
        write!(stdout, "\r\n{}", truncate_for_width(&hint_label, width))?;
        execute!(stdout, ResetColor)?;
        suggestion_lines += 1;

        for (index, suggestion) in state.suggestions.iter().enumerate() {
            let marker = if index == state.selected { '›' } else { ' ' };
            let detail = format!("{marker} {}  {}", suggestion.value, suggestion.detail);
            write!(stdout, "\r\n{}", truncate_for_width(&detail, width))?;
            suggestion_lines += 1;
        }
    }

    let total_rows = total_content_rows + suggestion_lines;

    // Move cursor back to the correct position.
    let rows_below_cursor = (total_content_rows - 1 - cursor_row as u16) + suggestion_lines;
    if rows_below_cursor > 0 {
        execute!(stdout, MoveUp(rows_below_cursor))?;
    }
    let final_col = (prompt_width + cursor_col) as u16;
    execute!(stdout, MoveToColumn(final_col))?;

    stdout.flush()?;
    Ok(total_rows)
}

fn teardown_composer(stdout: &mut io::Stdout) -> io::Result<()> {
    execute!(stdout, DisableBracketedPaste)?;
    disable_raw_mode()?;
    execute!(stdout, Show)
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
        ("/help", "show all available commands and shortcuts"),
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
            paste_tokens: Vec::new(),
            history: Vec::new(),
            history_pos: None,
            history_draft: String::new(),
        };
        assert!(state.accept_selection());
        assert_eq!(state.buffer, "@README.md ");
        assert_eq!(state.cursor, state.buffer.len());
    }

    #[test]
    fn renders_compact_header_contains_key_fields() {
        let session_id = Uuid::parse_str("a3f9c812-0000-0000-0000-000000000000").unwrap();
        let lines = render_compact_header(
            "0.2.1",
            &session_id,
            "grok-3-fast",
            Path::new("/tmp/project"),
            CollaborationMode::Default,
            "on-request",
            "workspace-write",
            false,
        );
        // Should have 7 lines: title, model/cwd, mode/safety, blank, rule, hints, rule
        assert_eq!(lines.len(), 7);
        assert!(lines[0].contains("Grok CLI v0.2.1"));
        assert!(lines[0].contains("a3f9c81"));
        assert!(lines[1].contains("grok-3-fast"));
        assert!(lines[2].contains("chat"));
        assert!(lines[2].contains("on-request"));
        // No unicode box chars
        assert!(
            !lines
                .iter()
                .any(|l| l.contains('╭') || l.contains('╰') || l.contains('│'))
        );
    }

    #[test]
    fn insert_paste_small_inserts_directly() {
        let mut state = ComposerState::new();
        state.insert_paste("hello\nworld\n".to_string());
        // 2 lines < 4 threshold, so inserted directly
        assert!(state.paste_tokens.is_empty());
        assert_eq!(state.buffer, "hello\nworld\n");
    }

    #[test]
    fn insert_paste_large_uses_sentinel_and_resolve_buffer_restores() {
        let mut state = ComposerState::new();
        let big_text = "line1\nline2\nline3\nline4\nline5\n".to_string();
        state.insert_paste(big_text.clone());
        // 5 lines >= 4, should use sentinel
        assert_eq!(state.paste_tokens.len(), 1);
        assert!(state.buffer.contains(PASTE_SENTINEL));
        let resolved = state.resolve_buffer();
        assert_eq!(resolved, big_text);
    }

    #[test]
    fn buffer_rows_wraps_at_word_boundaries() {
        // Use a wide-enough terminal so max(16) guard doesn't mask the wrap.
        let text = "the quick brown fox jumps over the lazy dog and then some more words";
        let terminal_width = 40usize;
        let (rows, _) = buffer_rows(text, text.len(), &[], terminal_width);
        let available = terminal_width
            .saturating_sub(PROMPT_PREFIX.chars().count())
            .max(16);
        // The text is longer than one row, so wrapping must occur.
        assert!(rows.len() > 1, "expected wrapping, got: {rows:?}");
        // No row should exceed the available width.
        for row in &rows {
            assert!(
                row.chars().count() <= available,
                "row too long ({} > {available}): {row:?}",
                row.chars().count()
            );
        }
    }

    // ── Shift+Enter / embedded newline tests ──────────────────────────────

    #[test]
    fn word_wrap_with_breaks_splits_on_hard_newlines() {
        // "hello\nworld" with a wide terminal should yield exactly two rows.
        let (rows, hard_break_after) = word_wrap_chars_with_breaks("hello\nworld", 40);
        assert_eq!(rows, vec!["hello", "world"], "rows: {rows:?}");
        // Row 0 ends a hard-line segment (followed by '\n'), row 1 does not.
        assert_eq!(hard_break_after, vec![true, false], "breaks: {hard_break_after:?}");
    }

    #[test]
    fn word_wrap_with_breaks_trailing_newline_produces_empty_last_row() {
        // "hello\n" should produce ["hello", ""] so the cursor can appear on
        // the blank line after the newline.
        let (rows, hard_break_after) = word_wrap_chars_with_breaks("hello\n", 40);
        assert_eq!(rows, vec!["hello", ""], "rows: {rows:?}");
        // Row 0 is followed by hard break; row 1 is the final segment (no '\n' after).
        assert_eq!(hard_break_after, vec![true, false], "breaks: {hard_break_after:?}");
    }

    #[test]
    fn word_wrap_with_breaks_multiple_newlines() {
        // Three lines, each fitting in width=20.
        let (rows, _) = word_wrap_chars_with_breaks("line1\nline2\nline3", 20);
        assert_eq!(rows, vec!["line1", "line2", "line3"], "rows: {rows:?}");
    }

    #[test]
    fn buffer_rows_cursor_after_hard_newline() {
        // Cursor placed after the '\n' (byte offset 6) should be on row 1, col 0.
        let text = "hello\nworld";
        // Byte offset 6 = after 'h''e''l''l''o''\n'.
        let terminal_width = 40usize;
        let cursor = 6usize; // byte offset pointing at 'w'
        let (rows, (cursor_row, cursor_col)) = buffer_rows(text, cursor, &[], terminal_width);
        assert_eq!(rows, vec!["hello", "world"], "rows: {rows:?}");
        assert_eq!(cursor_row, 1, "expected cursor on row 1, got row {cursor_row}");
        assert_eq!(cursor_col, 0, "expected cursor at col 0, got col {cursor_col}");
    }

    #[test]
    fn buffer_rows_cursor_mid_second_line() {
        // Cursor placed at byte offset 8 (after 'hello\nwo') should be row 1, col 2.
        let text = "hello\nworld";
        let terminal_width = 40usize;
        let cursor = 8usize; // 'h''e''l''l''o''\n''w''o' = 8 bytes
        let (rows, (cursor_row, cursor_col)) = buffer_rows(text, cursor, &[], terminal_width);
        assert_eq!(rows, vec!["hello", "world"], "rows: {rows:?}");
        assert_eq!(cursor_row, 1, "expected cursor on row 1, got row {cursor_row}");
        assert_eq!(cursor_col, 2, "expected cursor at col 2, got col {cursor_col}");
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
