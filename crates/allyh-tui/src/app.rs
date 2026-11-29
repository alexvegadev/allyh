use std::path::PathBuf;

use allyh_core::{AllyHOrchestrator, ControlGateState, InspectorSnapshot, UiEvent, UserCommand};
use allyh_env::CheckpointDiffReport;
use allyh_memory::{CandidateDecision, RepoProfile, WorkerStatus, load_skill_markdown_file};
use allyh_tools::{PendingCommandApproval, ToolExecutionRecord, parse_mcp_server_spec};
use crossterm::event::KeyCode;
use ratatui::style::Style;
use tui_textarea::TextArea;

use crate::theme::{MUTED, TEXT, ink};

pub struct SlashCommand {
    pub name: &'static str,
    pub argument: &'static str,
    pub description: &'static str,
}

pub const COMMANDS: &[SlashCommand] = &[
    SlashCommand::new("/plan", "<goal>", "Propose a change for approval"),
    SlashCommand::new("/model", "[spec]", "Show or switch the reasoning model"),
    SlashCommand::new("/memories", "", "List active project decisions"),
    SlashCommand::new("/remember", "<rule>", "Save an architectural memory invariant"),
    SlashCommand::new("/timeline", "", "Browse active & superseded decision history"),
    SlashCommand::new("/sessions", "[cmd]", "Browse or resume prior repository sessions"),
    SlashCommand::new("/skills", "[cmd]", "List, show, pin, import, or remove skills"),
    SlashCommand::new("/sim", "[cmd]", "Inspect SIM ledger, problems, or active harness"),
    SlashCommand::new("/pin", "[id]", "Pin or unpin a decision"),
    SlashCommand::new("/invalidate", "[id]", "Retire a decision"),
    SlashCommand::new("/copy", "[what]", "Copy snippet, reply, code, diff, memory, or all"),
    SlashCommand::new("/mouse", "", "Toggle mouse wheel capture vs text selection"),
    SlashCommand::new("/db-status", "", "Inspect storage and table counts"),
    SlashCommand::new("/config", "[cmd]", "Inspect or override polyglot verification config"),
    SlashCommand::new("/lsp", "[cmd]", "Show LSP bridge status or restart servers"),
    SlashCommand::new("/mcp", "[cmd]", "Inspect or manage external MCP servers"),
    SlashCommand::new("/diff", "", "Show unified diff since pre-plan checkpoint"),
    SlashCommand::new("/rollback", "", "Restore workspace to pre-plan checkpoint"),
    SlashCommand::new("/compact", "", "Compact conversation history"),
    SlashCommand::new("/refresh", "", "Rescan files, memories, and run project check"),
    SlashCommand::new("/help", "", "Show commands and shortcuts"),
    SlashCommand::new("/quit", "", "Close the session"),
];

impl SlashCommand {
    const fn new(name: &'static str, argument: &'static str, description: &'static str) -> Self {
        Self {
            name,
            argument,
            description,
        }
    }
}

/// Offset from the top, in wrapped terminal rows. Chat can also follow the live tail.
#[derive(Default)]
pub struct Scroll {
    pub top: u16,
    pub max: u16,
    height: u16,
    pub follow_end: bool,
}

impl Scroll {
    pub fn measure(&mut self, rows: usize, height: u16) {
        self.height = height;
        self.max = u16::try_from(rows.saturating_sub(usize::from(height))).unwrap_or(u16::MAX);
        self.top = if self.follow_end {
            self.max
        } else {
            self.top.min(self.max)
        };
    }

    pub fn navigate(&mut self, key: KeyCode) {
        let page = self.height.saturating_sub(1).max(1);
        self.top = match key {
            KeyCode::Up => self.top.saturating_sub(1),
            KeyCode::Down => self.top.saturating_add(1).min(self.max),
            KeyCode::PageUp => self.top.saturating_sub(page),
            KeyCode::PageDown => self.top.saturating_add(page).min(self.max),
            KeyCode::Home => 0,
            KeyCode::End => self.max,
            _ => return,
        };
        self.follow_end = self.top == self.max;
    }
}

fn composer() -> TextArea<'static> {
    let mut input = TextArea::default();
    input.set_placeholder_text("Ask about this repository, or type / for commands");
    input.set_placeholder_style(ink(MUTED));
    input.set_style(ink(TEXT));
    input.set_cursor_line_style(Style::default());
    input
}

/// Active UI focus region for keyboard navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Input,
    Chat,
    Memories,
}

/// Items rendered chronologically in the conversation.
#[derive(Debug, Clone)]
pub enum ChatEntry {
    User(String),
    Assistant {
        text: String,
        streaming: bool,
    },
    ToolCard {
        record: ToolExecutionRecord,
        expanded: bool,
    },
    System(String),
    Error(String),
}

/// Complete client-side TUI state driven by `UiEvent`s from `allyh-core`.
pub struct AppState {
    pub repo_name: String,
    pub repo_root: PathBuf,
    pub entries: Vec<ChatEntry>,
    pub inspector: InspectorSnapshot,
    pub input: TextArea<'static>,
    pub focus: FocusPane,
    pub chat_scroll: Scroll,
    pub plan_scroll: Scroll,
    pub diff_scroll: Scroll,
    pub active_diff_modal: Option<CheckpointDiffReport>,
    pub diff_side_by_side: bool,
    pub command_index: usize,
    pub commands_dismissed: bool,
    pub selected_memory_idx: usize,
    pub pending_command_approval: Option<PendingCommandApproval>,
    pub mouse_capture_enabled: bool,
    pub pending_copy: Option<(&'static str, String)>,
    pub should_quit: bool,
    pub busy: bool,
}

impl AppState {
    pub fn new(initial_inspector: InspectorSnapshot, repo_name: String) -> Self {
        Self {
            repo_name,
            repo_root: PathBuf::from("."),
            entries: Vec::new(),
            inspector: initial_inspector,
            input: composer(),
            focus: FocusPane::Input,
            chat_scroll: Scroll {
                follow_end: true,
                ..Scroll::default()
            },
            plan_scroll: Scroll::default(),
            diff_scroll: Scroll::default(),
            active_diff_modal: None,
            diff_side_by_side: false,
            command_index: 0,
            commands_dismissed: false,
            selected_memory_idx: 0,
            pending_command_approval: None,
            mouse_capture_enabled: true,
            pending_copy: None,
            should_quit: false,
            busy: false,
        }
    }

    pub fn is_gate_modal_open(&self) -> bool {
        matches!(
            self.inspector.gate_state,
            ControlGateState::PlanApproval { .. }
        ) || self.pending_command_approval.is_some()
            || self.active_diff_modal.is_some()
    }

    /// Return the most relevant copyable snippet (active diff modal, expanded tool card,
    /// latest fenced code block, or latest tool card/reply) for one-key clipboard copy.
    pub fn latest_copyable_snippet(&self) -> Option<(&'static str, String)> {
        if let Some(ref diff) = self.active_diff_modal
            && !diff.unified_diff.trim().is_empty()
        {
            return Some(("checkpoint diff", diff.unified_diff.clone()));
        }
        for entry in self.entries.iter().rev() {
            if let ChatEntry::ToolCard { record, expanded: true } = entry
                && !record.output_text.trim().is_empty()
            {
                return Some(("tool output", record.output_text.clone()));
            }
        }
        for entry in self.entries.iter().rev() {
            match entry {
                ChatEntry::Assistant { text, .. } => {
                    if let Some(code) = extract_last_fenced_code_block(text) {
                        return Some(("code block", code));
                    }
                }
                ChatEntry::ToolCard { record, .. } if !record.output_text.trim().is_empty() => {
                    return Some(("tool output", record.output_text.clone()));
                }
                _ => {}
            }
        }
        for entry in self.entries.iter().rev() {
            if let ChatEntry::Assistant { text, .. } = entry
                && !text.trim().is_empty()
            {
                return Some(("assistant reply", text.clone()));
            }
        }
        None
    }

    /// Return copyable content for an explicit `/copy [target]` selector or contextual default.
    pub fn copyable_snippet(&self, target: &str) -> Option<(&'static str, String)> {
        match target.trim().to_ascii_lowercase().as_str() {
            "" | "latest" => {
                if self.active_diff_modal.is_none() && self.focus == FocusPane::Memories {
                    if let Some(mem) = self.selected_memory_text() {
                        return Some(("selected memory", mem));
                    }
                }
                self.latest_copyable_snippet()
            }
            "reply" | "assistant" | "last" => self.entries.iter().rev().find_map(|entry| {
                if let ChatEntry::Assistant { text, .. } = entry
                    && !text.trim().is_empty()
                {
                    Some(("assistant reply", text.clone()))
                } else {
                    None
                }
            }),
            "code" => self.entries.iter().rev().find_map(|entry| match entry {
                ChatEntry::Assistant { text, .. } | ChatEntry::System(text) => {
                    extract_last_fenced_code_block(text).map(|code| ("code block", code))
                }
                _ => None,
            }),
            "tool" => self
                .entries
                .iter()
                .rev()
                .find_map(|entry| match entry {
                    ChatEntry::ToolCard {
                        record,
                        expanded: true,
                    } if !record.output_text.trim().is_empty() => {
                        Some(("tool output", record.output_text.clone()))
                    }
                    _ => None,
                })
                .or_else(|| {
                    self.entries.iter().rev().find_map(|entry| match entry {
                        ChatEntry::ToolCard { record, .. }
                            if !record.output_text.trim().is_empty() =>
                        {
                            Some(("tool output", record.output_text.clone()))
                        }
                        _ => None,
                    })
                }),
            "diff" => self
                .active_diff_modal
                .as_ref()
                .filter(|d| !d.unified_diff.trim().is_empty())
                .map(|d| ("checkpoint diff", d.unified_diff.clone()))
                .or_else(|| {
                    self.entries.iter().rev().find_map(|entry| match entry {
                        ChatEntry::System(msg) if msg.contains("```diff") => {
                            extract_last_fenced_code_block(msg)
                                .map(|diff| ("checkpoint diff", diff))
                        }
                        _ => None,
                    })
                }),
            "memory" | "memories" => {
                if let Some(mem) = self.selected_memory_text() {
                    Some(("selected memory", mem))
                } else if !self.inspector.activated_memories.is_empty() {
                    let all = self
                        .inspector
                        .activated_memories
                        .iter()
                        .map(|m| format!("[{}] {}", m.decision.topic, m.decision.rule_statement))
                        .collect::<Vec<_>>()
                        .join("\n");
                    Some(("active memories", all))
                } else {
                    None
                }
            }
            "input" | "prompt" => {
                let text = self.input.lines().join("\n");
                (!text.trim().is_empty()).then_some(("prompt input", text))
            }
            "all" | "chat" | "transcript" => {
                let mut blocks = Vec::new();
                for entry in &self.entries {
                    match entry {
                        ChatEntry::User(text) => blocks.push(format!("You:\n{text}")),
                        ChatEntry::Assistant { text, .. } if !text.trim().is_empty() => {
                            blocks.push(format!("AllyH:\n{text}"));
                        }
                        ChatEntry::ToolCard { record, .. } => {
                            blocks.push(format!(
                                "Tool ({}):\n{}",
                                record.compact_header, record.output_text
                            ));
                        }
                        ChatEntry::System(msg) => blocks.push(format!("System:\n{msg}")),
                        ChatEntry::Error(err) => blocks.push(format!("Error:\n{err}")),
                        _ => {}
                    }
                }
                (!blocks.is_empty()).then(|| ("conversation transcript", blocks.join("\n\n")))
            }
            _ => None,
        }
    }

    pub fn selected_memory_text(&self) -> Option<String> {
        self.inspector
            .activated_memories
            .get(self.selected_memory_idx)
            .map(|m| format!("[{}] {}", m.decision.topic, m.decision.rule_statement))
    }

    /// Insert pasted text (possibly multi-line) into the composer without submitting.
    pub fn paste_text(&mut self, raw: &str) {
        if raw.is_empty() {
            return;
        }
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines = normalized.split('\n');
        if let Some(first) = lines.next() {
            self.input.insert_str(first);
        }
        for line in lines {
            self.input.insert_newline();
            self.input.insert_str(line);
        }
        self.command_index = 0;
        self.commands_dismissed = false;
    }

    pub fn toggle_mouse_capture(&mut self) {
        self.mouse_capture_enabled = !self.mouse_capture_enabled;
        let msg = if self.mouse_capture_enabled {
            "Mouse capture enabled (wheel scrolling & right-click paste active; press F3 for native terminal text selection)."
        } else {
            "Mouse capture disabled — drag with mouse to select/copy terminal text freely (press F3 to re-enable wheel scrolling)."
        };
        self.entries.push(ChatEntry::System(msg.to_string()));
    }

    pub fn cycle_focus(&mut self, reverse: bool) {
        use FocusPane::*;
        self.focus = match (self.focus, reverse) {
            (Input, false) | (Chat, true) => Memories,
            (Memories, false) | (Input, true) => Chat,
            (Chat, false) | (Memories, true) => Input,
        };
    }

    pub fn command_matches(&self) -> Vec<&'static SlashCommand> {
        if self.focus != FocusPane::Input || self.commands_dismissed || self.is_gate_modal_open() {
            return Vec::new();
        }
        let [prefix] = self.input.lines() else {
            return Vec::new();
        };
        if !prefix.starts_with('/') || prefix.contains(char::is_whitespace) {
            return Vec::new();
        }
        let prefix = prefix.to_ascii_lowercase();
        COMMANDS
            .iter()
            .filter(|cmd| cmd.name.starts_with(&prefix))
            .collect()
    }

    pub fn complete_command(&mut self, command: &SlashCommand) {
        self.input.select_all();
        self.input.insert_str(command.name);
        if !command.argument.is_empty() {
            self.input.insert_char(' ');
        }
        self.commands_dismissed = true;
    }

    pub fn toggle_tool_cards(&mut self) {
        for entry in &mut self.entries {
            if let ChatEntry::ToolCard { expanded, .. } = entry {
                *expanded = !*expanded;
            }
        }
    }

    pub fn select_prev_memory(&mut self) {
        if self.selected_memory_idx > 0 {
            self.selected_memory_idx -= 1;
        }
    }

    pub fn select_next_memory(&mut self) {
        let max = self.inspector.activated_memories.len().saturating_sub(1);
        if self.selected_memory_idx < max {
            self.selected_memory_idx += 1;
        }
    }

    pub fn selected_memory_id(&self) -> Option<String> {
        self.inspector
            .activated_memories
            .get(self.selected_memory_idx)
            .map(|m| m.decision.id.clone())
    }

    /// Take the current multiline prompt text and reset the `tui-textarea` widget.
    pub fn take_input_text(&mut self) -> String {
        self.command_index = 0;
        self.commands_dismissed = false;
        std::mem::replace(&mut self.input, composer())
            .lines()
            .join("\n")
    }

    /// Parse user submission into either a slash command (`UserCommand`) or regular prompt.
    pub fn parse_submission(&mut self, raw: &str) -> Option<UserCommand> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.chat_scroll.follow_end = true;

        if let Some(cmd_body) = trimmed.strip_prefix('/') {
            let mut parts = cmd_body.splitn(2, ' ');
            let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
            let arg = parts.next().unwrap_or("").trim();

            match cmd.as_str() {
                "model" => {
                    if arg.is_empty() {
                        self.entries.push(ChatEntry::System(format!(
                            "Active reasoning model: {}\nWorker model: {}\nUsage: /model anthropic:claude-sonnet-4-6 | openai:gpt-4o | local:qwen-35b@http://localhost:9931/v1 | offline",
                            self.inspector.active_model_label, self.inspector.worker_model_label
                        )));
                        None
                    } else {
                        Some(UserCommand::SwitchModel(arg.to_string()))
                    }
                }
                "plan" => {
                    let plan = AllyHOrchestrator::build_quick_plan(arg);
                    Some(UserCommand::ProposePlan(plan))
                }
                "memories" | "memory" => self.parse_memories_command(arg),
                "remember" => self.parse_remember_command(arg),
                "copy" => {
                    if arg.eq_ignore_ascii_case("help") {
                        self.entries.push(ChatEntry::System(
                            "### Copy Command\n\
                             - `/copy`  Copy latest diff, tool output, code block, reply, or selected memory\n\
                             - `/copy reply`  Copy latest full assistant reply\n\
                             - `/copy code`  Copy latest fenced code block\n\
                             - `/copy tool`  Copy latest tool card output\n\
                             - `/copy diff`  Copy latest checkpoint diff\n\
                             - `/copy memory`  Copy selected (or all active) memories\n\
                             - `/copy all`  Copy full conversation transcript"
                                .to_string(),
                        ));
                    } else if let Some((kind, content)) = self.copyable_snippet(arg) {
                        self.pending_copy = Some((kind, content));
                    } else if arg.is_empty() {
                        self.entries.push(ChatEntry::System(
                            "Nothing to copy yet (no diff, tool card, code block, or assistant reply).".to_string(),
                        ));
                    } else {
                        self.entries.push(ChatEntry::System(format!(
                            "Nothing found to copy for '{arg}'. Try `/copy`, `/copy reply`, `/copy code`, `/copy tool`, `/copy diff`, `/copy memory`, or `/copy all`."
                        )));
                    }
                    None
                }
                "mouse" => {
                    self.toggle_mouse_capture();
                    None
                }
                "timeline" => Some(UserCommand::RequestTimeline),
                "sessions" | "session" => self.parse_sessions_command(arg),
                "skills" | "skill" => self.parse_skills_command(cmd.as_str(), arg),
                "sim" => self.parse_sim_command(arg),
                "invalidate" => {
                    if arg.is_empty() {
                        if let Some(id) = self.selected_memory_id() {
                            Some(UserCommand::InvalidateMemory {
                                decision_id: id,
                                reason: Some("invalidated via /invalidate".to_string()),
                            })
                        } else {
                            self.entries.push(ChatEntry::System(
                                "Usage: /invalidate <decision-id-prefix> (or select a memory in the sidebar and press `x`)".to_string(),
                            ));
                            None
                        }
                    } else {
                        let resolved = self
                            .inspector
                            .activated_memories
                            .iter()
                            .find(|m| m.decision.id.starts_with(arg))
                            .map(|m| m.decision.id.clone())
                            .unwrap_or_else(|| arg.to_string());
                        Some(UserCommand::InvalidateMemory {
                            decision_id: resolved,
                            reason: Some("invalidated via /invalidate".to_string()),
                        })
                    }
                }
                "pin" => {
                    let resolved = if arg.is_empty() {
                        self.selected_memory_id()
                    } else {
                        Some(
                            self.inspector
                                .activated_memories
                                .iter()
                                .find(|m| m.decision.id.starts_with(arg))
                                .map(|m| m.decision.id.clone())
                                .unwrap_or_else(|| arg.to_string()),
                        )
                    };
                    if let Some(id) = resolved {
                        Some(UserCommand::PinMemory(id))
                    } else {
                        self.entries.push(ChatEntry::System(
                            "Usage: /pin <decision-id-prefix>".to_string(),
                        ));
                        None
                    }
                }
                "db-status" => Some(UserCommand::RequestDbStatus),
                "config" => self.parse_config_command(arg),
                "lsp" => self.parse_lsp_command(arg),
                "mcp" => self.parse_mcp_command(arg),
                "diff" => Some(UserCommand::RequestCheckpointDiff),
                "rollback" => Some(UserCommand::RollbackCheckpoint),
                "compact" => Some(UserCommand::CompactNow),
                "refresh" => Some(UserCommand::RefreshEnv {
                    run_build_check: true,
                }),
                "help" => {
                    let mut help = String::from("### Commands\n");
                    for cmd in COMMANDS {
                        let usage = format!("{} {}", cmd.name, cmd.argument);
                        help.push_str(&format!("- `{}`  {}\n", usage.trim_end(), cmd.description));
                    }
                    help.push_str(
                        "\n### Shortcuts\n\
                        - Enter sends. Alt+Enter, Shift+Enter, or Ctrl+J adds a line.\n\
                        - Ctrl+V, Ctrl+Shift+V, Shift+Insert, or Right-click pastes from clipboard (multi-line safe).\n\
                        - Ctrl+Y or Ctrl+Shift+C copies latest snippet to system clipboard (or use `/copy [what]`).\n\
                        - F3 (or `/mouse`) toggles mouse capture so you can drag-select terminal text natively.\n\
                        - Tab / Shift+Tab change focus. Esc returns to the prompt.\n\
                        - In the command list, Up/Down select and Tab completes. Esc dismisses.\n\
                        - In chat or plan review, use arrows, PgUp/PgDn, Home or End. Press y to copy.\n\
                        - In memories, Up/Down select, y copies, p pins and x invalidates.\n\
                        - Ctrl+T or F2 toggles tool output. Ctrl+C quits.",
                    );
                    self.entries.push(ChatEntry::System(help));
                    None
                }
                "quit" | "exit" => {
                    self.should_quit = true;
                    Some(UserCommand::Shutdown)
                }
                other => {
                    self.entries.push(ChatEntry::Error(format!(
                        "Unknown slash command '/{other}'. Type /help for available commands."
                    )));
                    None
                }
            }
        } else {
            self.entries.push(ChatEntry::User(trimmed.to_string()));
            self.entries.push(ChatEntry::Assistant {
                text: String::new(),
                streaming: true,
            });
            self.busy = true;
            Some(UserCommand::SendPrompt(trimmed.to_string()))
        }
    }

    /// Apply an asynchronous [`UiEvent`] emitted by the `allyh-core` actor.
    pub fn apply_ui_event(&mut self, event: UiEvent) {
        match event {
            UiEvent::TokenDelta(chunk) => {
                if let Some(ChatEntry::Assistant { text, streaming }) = self.entries.last_mut()
                    && *streaming
                {
                    text.push_str(&chunk);
                } else {
                    self.entries.push(ChatEntry::Assistant {
                        text: chunk,
                        streaming: true,
                    });
                }
            }
            UiEvent::AssistantMessageFinished { text, .. } => {
                self.busy = false;
                if let Some(ChatEntry::Assistant {
                    text: existing,
                    streaming,
                }) = self.entries.last_mut()
                    && *streaming
                {
                    if existing.is_empty() {
                        *existing = text;
                    }
                    *streaming = false;
                } else if !text.is_empty() {
                    self.entries.push(ChatEntry::Assistant {
                        text,
                        streaming: false,
                    });
                }
            }
            UiEvent::ToolCard(record) => {
                // Insert tool card ahead of the streaming assistant placeholder if empty.
                let pop_empty_placeholder = matches!(
                    self.entries.last(),
                    Some(ChatEntry::Assistant { text, streaming: true }) if text.is_empty()
                );
                let placeholder = if pop_empty_placeholder {
                    self.entries.pop()
                } else {
                    None
                };
                self.entries.push(ChatEntry::ToolCard {
                    record,
                    expanded: false,
                });
                if let Some(p) = placeholder {
                    self.entries.push(p);
                }
            }
            UiEvent::GateChanged(state) => {
                self.plan_scroll = Scroll::default();
                self.inspector.gate_state = state;
            }
            UiEvent::InspectorUpdated(snapshot) => {
                self.inspector = snapshot;
                if self.selected_memory_idx >= self.inspector.activated_memories.len() {
                    self.selected_memory_idx =
                        self.inspector.activated_memories.len().saturating_sub(1);
                }
            }
            UiEvent::WorkerStatusChanged(status) => {
                self.inspector.worker_status = status;
            }
            UiEvent::MemoriesList(list) => {
                self.inspector.activated_memories = list.clone();
                if self.selected_memory_idx >= self.inspector.activated_memories.len() {
                    self.selected_memory_idx =
                        self.inspector.activated_memories.len().saturating_sub(1);
                }
                if list.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "No active architectural invariants stored for this repository partition."
                            .to_string(),
                    ));
                } else {
                    let rendered = list
                        .iter()
                        .map(|m| {
                            let pin = if m.pinned { " [PINNED]" } else { "" };
                            format!(
                                "- `{}` [{}]{pin} {}",
                                &m.decision.id[..m.decision.id.len().min(8)],
                                m.decision.topic,
                                m.decision.rule_statement
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.entries.push(ChatEntry::System(format!(
                        "### Active LanceDB Invariants ({})\n{rendered}",
                        list.len()
                    )));
                }
            }
            UiEvent::Timeline(decisions) => {
                if decisions.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "No architectural decisions recorded in this repository partition yet."
                            .to_string(),
                    ));
                } else {
                    let rows = decisions
                        .iter()
                        .map(|d| {
                            let short = &d.id[..d.id.len().min(8)];
                            let state = match (&d.invalid_at, &d.superseded_by) {
                                (Some(inv), Some(by)) => format!(
                                    "SUPERSEDED {} -> `{}`",
                                    inv.format("%Y-%m-%d %H:%M"),
                                    &by[..by.len().min(8)]
                                ),
                                (Some(inv), None) => {
                                    format!("INVALIDATED {}", inv.format("%Y-%m-%d %H:%M"))
                                }
                                (None, _) => "ACTIVE".to_string(),
                            };
                            format!(
                                "- `{short}` [{state}] [{}] {} — _{}_ (valid {})",
                                d.topic,
                                d.rule_statement,
                                d.rationale,
                                d.valid_at.format("%Y-%m-%d %H:%M")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.entries.push(ChatEntry::System(format!(
                        "### Bi-Temporal Memory Timeline ({})\n{rows}",
                        decisions.len()
                    )));
                }
            }
            UiEvent::SessionsList {
                current_session_id,
                sessions,
            } => {
                if sessions.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "No prior sessions recorded for this repository partition.".to_string(),
                    ));
                } else {
                    let rows = sessions
                        .iter()
                        .take(12)
                        .map(|s| {
                            let short = &s.session_id[..s.session_id.len().min(8)];
                            let cur = if s.session_id == current_session_id {
                                " [CURRENT]"
                            } else {
                                ""
                            };
                            let cache_pct = if s.input_tokens > 0 {
                                ((s.cached_input_tokens as f64 / s.input_tokens as f64) * 100.0)
                                    .round() as u64
                            } else {
                                0
                            };
                            let summary = if s.rolling_summary.trim().is_empty() {
                                "No summary yet".to_string()
                            } else {
                                let first = s.rolling_summary.lines().next().unwrap_or("");
                                first.chars().take(72).collect::<String>()
                            };
                            format!(
                                "- `{short}`{cur} ({}, cache {cache_pct}%, ${:.3}) — {summary}",
                                s.started_at.format("%Y-%m-%d %H:%M"),
                                s.estimated_cost_usd
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.entries.push(ChatEntry::System(format!(
                        "### Repository Sessions ({})\n{rows}\n\n_Use `/sessions resume <id-prefix>` to restore a prior session's rolling context._",
                        sessions.len()
                    )));
                }
            }
            UiEvent::SkillsList { skills, pinned_ids } => {
                if skills.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "No skills registered for this repository partition.\n\
                         Import one with `/skills import <path/to/SKILL.md>`, run `allyh skills add`, or ask AllyH to save one with `add_skill`."
                            .to_string(),
                    ));
                } else {
                    let rendered = skills
                        .iter()
                        .map(|s| {
                            let pin = if pinned_ids.contains(&s.id) {
                                " [PINNED]"
                            } else {
                                ""
                            };
                            let desc = if s.description.is_empty() {
                                "No description"
                            } else {
                                s.description.as_str()
                            };
                            let triggers = if s.triggers.is_empty() {
                                String::new()
                            } else {
                                format!(" _(triggers: {})_", s.triggers.join(", "))
                            };
                            format!("- `{}`{pin} — {desc}{triggers}", s.name)
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.entries.push(ChatEntry::System(format!(
                        "### Registered Skills ({})\n{rendered}\n\n\
                         _Use `/skills show <name>`, `/skills pin <name>`, or `/skills remove <name>`._",
                        skills.len()
                    )));
                }
            }
            UiEvent::SkillDetail { skill, pinned } => {
                let pin_badge = if pinned { " [PINNED]" } else { "" };
                let triggers = if skill.triggers.is_empty() {
                    "none".to_string()
                } else {
                    skill.triggers.join(", ")
                };
                let desc = if skill.description.is_empty() {
                    "—"
                } else {
                    skill.description.as_str()
                };
                self.entries.push(ChatEntry::System(format!(
                    "### Skill: `{}`{pin_badge}\n\
                     - **Description:** {desc}\n\
                     - **Triggers:** {triggers}\n\
                     - **Updated:** {}\n\n\
                     {}",
                    skill.name,
                    skill.updated_at.format("%Y-%m-%d %H:%M UTC"),
                    skill.instructions
                )));
            }
            UiEvent::SimSummary {
                ledger,
                active_harness_label,
                active_harness_hash,
            } => {
                let mut msg = format!(
                    "### Self-Improvement Memory (SIM)\n\
                     - **Active Harness:** `{active_harness_label}` (sha256: `{}`)\n",
                    &active_harness_hash[..active_harness_hash.len().min(12)]
                );
                match ledger {
                    Some(l) => {
                        msg.push_str(&format!(
                            "- **Latest Run:** `{}` (`{}`) | mode: `{}` | rounds: {}\n\
                             - **Context:** domain=`{}` | benchmark=`{}` | policy=`{}`\n\
                             - **Entries:** {} problem(s) | {} attempt(s) | {} alias(es)",
                            &l.run.run_id[..l.run.run_id.len().min(8)],
                            l.run.arm_name,
                            l.run.memory_mode,
                            l.run.rounds_completed,
                            l.run.domain,
                            l.run.benchmark,
                            l.run.policy_model,
                            l.problems.len(),
                            l.total_attempts(),
                            l.aliases.len()
                        ));
                        if let Some(ref carried) = l.run.carried_from_run_id {
                            msg.push_str(&format!(
                                "\n- **Carried From:** `{carried}` (domain: `{}`)",
                                l.run.carried_from_domain.as_deref().unwrap_or("—")
                            ));
                        }
                        msg.push_str(
                            "\n\n_Use `/sim list`, `/sim show <P-id>`, `/sim harness`, or `allyh sim evolve --suite <path>`._",
                        );
                    }
                    None => {
                        msg.push_str(
                            "- **Latest Run:** none yet\n\n_Run `allyh sim evolve --suite <path>` to start source RSI or `allyh sim import <sim.json>` to load a ledger._",
                        );
                    }
                }
                self.entries.push(ChatEntry::System(msg));
            }
            UiEvent::SimProblems(ledger) => match ledger {
                Some(l) if !l.problems.is_empty() => {
                    let rendered = l
                        .problems
                        .iter()
                        .map(|p| {
                            let pred: usize = p.attempts.iter().map(|a| a.predicted.len()).sum();
                            let fixed: usize = p.attempts.iter().map(|a| a.fixed.len()).sum();
                            format!(
                                "- `{}` (r{}, `{}`): {} — {} attempt(s), {fixed}/{pred} predicted fixed",
                                p.id,
                                p.opened_round,
                                p.origin_domain,
                                p.name,
                                p.attempts.len()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.entries.push(ChatEntry::System(format!(
                        "### SIM Problem Ledger ({})\n{rendered}\n\n_Use `/sim show <P-id>` for full attempt rationales and outcomes._",
                        l.problems.len()
                    )));
                }
                _ => {
                    self.entries.push(ChatEntry::System(
                        "No SIM problems recorded for this repository partition yet.".to_string(),
                    ));
                }
            },
            UiEvent::SimProblemDetail {
                problem,
                resolved_from,
            } => {
                let alias_note = resolved_from
                    .map(|src| format!(" _(resolved alias `{src}` → `{}`)_", problem.id))
                    .unwrap_or_default();
                let mut lines = vec![format!(
                    "### SIM Problem `{}`{alias_note}\n- **Root Cause:** {}\n- **Opened:** round {} (origin: `{}`)",
                    problem.id, problem.name, problem.opened_round, problem.origin_domain
                )];
                for a in &problem.attempts {
                    lines.push(format!(
                        "\n#### Round {} [{}] — score {:.2} ({}/{}) | `{}` / `{}`",
                        a.round, a.sample, a.score, a.passed, a.total, a.domain, a.policy_model
                    ));
                    lines.push(format!("- **What:** {}", a.what));
                    if !a.files.is_empty() {
                        lines.push(format!("- **Files:** {}", a.files.join(", ")));
                    }
                    lines.push(format!(
                        "- **Predicted:** [{}] | **Fixed:** [{}] | **Missed:** [{}]",
                        a.predicted.join(", "),
                        a.fixed.join(", "),
                        a.missed.join(", ")
                    ));
                }
                self.entries.push(ChatEntry::System(lines.join("\n")));
            }
            UiEvent::ActiveHarnessDetail {
                label,
                version_id,
                spec,
            } => {
                let id_str = version_id.as_deref().unwrap_or("default-seed");
                let json = spec.canonical_json().unwrap_or_default();
                self.entries.push(ChatEntry::System(format!(
                    "### Active Harness: `{label}`\n- **Version ID:** `{id_str}`\n- **Interlock Enabled:** {} (max rejections: {})\n- **Max Tool Rounds:** {} | **Decision Top-K:** {}\n\n```json\n{json}\n```",
                    spec.completion_interlock.enabled,
                    spec.completion_interlock.max_consecutive_rejections,
                    spec.tools.max_tool_rounds,
                    spec.retrieval.decision_top_k
                )));
            }
            UiEvent::DbStatus(report) => {
                self.entries.push(ChatEntry::System(format!(
                    "### LanceDB Status ({})\n\
                     - URI: `{}`\n\
                     - Repo Partition: `{}` | Scope: `{}`\n\
                     - Sessions: {} | Active Rules: {} | Superseded/Invalidated: {}\n\
                     - Tasks: {} | Skills: {} | Code Graph Snapshots: {}\n\
                     - Harness Versions: {} | SIM Runs: {} | SIM Problems: {} | SIM Attempts: {}",
                    report.backend_label,
                    report.uri,
                    &report.repo_id[..report.repo_id.len().min(12)],
                    report.scope_id,
                    report.sessions_count,
                    report.active_decisions_count,
                    report.invalidated_decisions_count,
                    report.tasks_count,
                    report.skills_count,
                    report.code_snapshots_count,
                    report.harness_versions_count,
                    report.sim_runs_count,
                    report.sim_problems_count,
                    report.sim_attempts_count,
                )));
            }
            UiEvent::RepoProfileDetail {
                profile,
                detected_languages,
                detected_toolchains,
            } => {
                let langs = if detected_languages.is_empty() {
                    "none".to_string()
                } else {
                    detected_languages.join(", ")
                };
                let tools = if detected_toolchains.is_empty() {
                    "none".to_string()
                } else {
                    detected_toolchains.join(", ")
                };
                let mut msg = format!(
                    "### Repository Polyglot Profile (Out-of-Tree LanceDB)\n\
                     - **Detected Languages:** {langs}\n\
                     - **Detected Toolchains:** {tools}"
                );
                if let Some(p) = profile {
                    msg.push_str(&format!(
                        "\n- **Check Override:** `{}`\n\
                         - **Lint Override:** `{}`\n\
                         - **Test Override:** `{}`\n\
                         - **Extra Ignore Globs:** {}",
                        p.check_command.as_deref().unwrap_or("auto"),
                        p.lint_command.as_deref().unwrap_or("auto"),
                        p.test_command.as_deref().unwrap_or("auto"),
                        if p.extra_ignore_globs.is_empty() {
                            "none".to_string()
                        } else {
                            p.extra_ignore_globs.join(", ")
                        }
                    ));
                } else {
                    msg.push_str("\n- **Custom Overrides:** none (automatic detection)");
                }
                msg.push_str(
                    "\n\n_Use `/config set-check <cmd>`, `/config set-lint <cmd>`, `/config set-test <cmd>`, or `/config reset`._",
                );
                self.entries.push(ChatEntry::System(msg));
            }
            UiEvent::LspStatus(statuses) => {
                if statuses.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "### LSP Semantic Bridge\n\
                         No LSP binaries detected on PATH (`rust-analyzer`, `vtsls`, `pyright`, `gopls`, `clangd`).\n\
                         _Using tree-sitter RepoGraph + CLI verifiers seamlessly._"
                            .to_string(),
                    ));
                } else {
                    let rows = statuses
                        .iter()
                        .map(|s| {
                            let err_note = s
                                .last_error
                                .as_deref()
                                .map(|e| format!(" — error: {e}"))
                                .unwrap_or_default();
                            format!(
                                "- `{}` (`{}`) [{}] — {} open doc(s), {} diag file(s), {} restart(s){err_note}",
                                s.server_name,
                                s.family,
                                s.state.as_str(),
                                s.open_documents,
                                s.cached_diagnostic_files,
                                s.restart_count
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.entries.push(ChatEntry::System(format!(
                        "### LSP Semantic Bridge ({})\n{rows}\n\n\
                         _Use `/lsp restart [lang]` to restart an LSP server._",
                        statuses.len()
                    )));
                }
            }
            UiEvent::CheckpointDiff(maybe_diff) => match maybe_diff {
                None => {
                    self.entries.push(ChatEntry::System(
                        "No active checkpoint yet. Approve a plan with `/plan <goal>` to capture an automatic pre-execution checkpoint.".to_string(),
                    ));
                }
                Some(report) if !report.has_changes() => {
                    self.entries.push(ChatEntry::System(format!(
                        "### Checkpoint Diff (`{}`)\nWorkspace matches checkpoint cleanly (0 changed files).",
                        report.checkpoint_label
                    )));
                }
                Some(report) => {
                    self.diff_scroll = Scroll::default();
                    self.active_diff_modal = Some(report.clone());
                    self.entries.push(ChatEntry::System(format!(
                        "### Checkpoint Diff (`{}`)\n- **Summary:** {}\n\n```diff\n{}\n```\n\n_Run `/rollback` to restore all files to this checkpoint._",
                        report.checkpoint_label,
                        report.compact_summary(),
                        report.unified_diff
                    )));
                }
            },
            UiEvent::CommandApprovalRequested(req) => {
                self.pending_command_approval = Some(req);
            }
            UiEvent::McpStatus(statuses) => {
                if statuses.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "### External MCP Servers\n\
                         No MCP servers connected for this repository partition.\n\
                         _Use `/mcp add <name> <http-url-or-command>` or `allyh mcp add` to mount external tools._"
                            .to_string(),
                    ));
                } else {
                    let rows = statuses
                        .iter()
                        .map(|s| {
                            let state = if s.connected { "connected" } else { "disconnected" };
                            let err_note = s
                                .last_error
                                .as_deref()
                                .map(|e| format!(" — error: {e}"))
                                .unwrap_or_default();
                            let tools_preview = if s.tools.is_empty() {
                                "0 tools".to_string()
                            } else {
                                format!(
                                    "{} tool(s): {}",
                                    s.tool_count,
                                    s.tools
                                        .iter()
                                        .take(5)
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            };
                            format!(
                                "- `{}` (`{}`) [{state}] — `{}` ({tools_preview}){err_note}",
                                s.name, s.transport, s.target
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.entries.push(ChatEntry::System(format!(
                        "### External MCP Servers ({})\n{rows}\n\n\
                         _Use `/mcp add <name> <url-or-cmd>` or `/mcp remove <name>`. Mutating MCP tools are enforced by the Control Gate._",
                        statuses.len()
                    )));
                }
            }
            UiEvent::SystemNotice(msg) => {
                self.entries.push(ChatEntry::System(msg));
            }
            UiEvent::Error(err) => {
                self.busy = false;
                if matches!(
                    self.entries.last(),
                    Some(ChatEntry::Assistant { text, streaming: true }) if text.is_empty()
                ) {
                    self.entries.pop();
                }
                self.entries.push(ChatEntry::Error(err));
            }
        }
    }

    pub fn worker_status_label(&self) -> &'static str {
        match self.inspector.worker_status {
            WorkerStatus::Idle => "Idle",
            WorkerStatus::Consolidating => "Consolidating",
            WorkerStatus::Optimizing => "Optimizing",
        }
    }

    fn parse_skills_command(&mut self, cmd: &str, arg: &str) -> Option<UserCommand> {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            return Some(UserCommand::RequestSkills);
        }

        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();

        match sub.as_str() {
            "list" | "ls" => Some(UserCommand::RequestSkills),
            "show" | "view" | "get" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /skills show <name>".to_string(),
                    ));
                    None
                } else {
                    Some(UserCommand::ShowSkill(rest.to_string()))
                }
            }
            "pin" | "unpin" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /skills pin <name>".to_string(),
                    ));
                    None
                } else {
                    Some(UserCommand::PinSkill(rest.to_string()))
                }
            }
            "remove" | "rm" | "delete" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /skills remove <name>".to_string(),
                    ));
                    None
                } else {
                    Some(UserCommand::RemoveSkill(rest.to_string()))
                }
            }
            "import" => {
                let raw_path = rest.trim_matches(|c| c == '"' || c == '\'').trim();
                if raw_path.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /skills import <path-to-SKILL.md>".to_string(),
                    ));
                    return None;
                }
                let candidate = PathBuf::from(raw_path);
                let resolved = if candidate.is_absolute() || candidate.exists() {
                    candidate
                } else {
                    self.repo_root.join(&candidate)
                };
                match load_skill_markdown_file(&resolved) {
                    Ok(doc) => Some(UserCommand::UpsertSkill {
                        name: doc.name,
                        description: doc.description,
                        instructions: doc.instructions,
                        triggers: doc.triggers,
                    }),
                    Err(err) => {
                        self.entries.push(ChatEntry::Error(format!(
                            "Failed to import skill from '{}': {err}",
                            resolved.display()
                        )));
                        None
                    }
                }
            }
            "help" => {
                self.push_skills_usage();
                None
            }
            _ if cmd == "skill" => Some(UserCommand::ShowSkill(trimmed.to_string())),
            _ => {
                self.push_skills_usage();
                None
            }
        }
    }

    fn push_skills_usage(&mut self) {
        self.entries.push(ChatEntry::System(
            "### Skills Commands\n\
             - `/skills`  List all skills for this repository\n\
             - `/skills show <name>`  View a skill's full instructions (or `/skill <name>`)\n\
             - `/skills pin <name>`  Pin or unpin a skill in the dynamic preamble\n\
             - `/skills import <path>`  Import a `SKILL.md` file into LanceDB\n\
             - `/skills remove <name>`  Delete a skill from LanceDB"
                .to_string(),
        ));
    }

    fn parse_sim_command(&mut self, arg: &str) -> Option<UserCommand> {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            return Some(UserCommand::RequestSimSummary);
        }

        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();

        match sub.as_str() {
            "status" | "summary" => Some(UserCommand::RequestSimSummary),
            "list" | "ls" | "problems" => Some(UserCommand::RequestSimProblems),
            "show" | "view" | "problem" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /sim show <problem-id> (e.g. `/sim show P1`)".to_string(),
                    ));
                    None
                } else {
                    Some(UserCommand::ShowSimProblem(rest.to_string()))
                }
            }
            "export" => {
                let raw_path = rest.trim_matches(|c| c == '"' || c == '\'').trim();
                let target = if raw_path.is_empty() {
                    self.repo_root.join("sim-ledger.json")
                } else {
                    let candidate = PathBuf::from(raw_path);
                    if candidate.is_absolute() {
                        candidate
                    } else {
                        self.repo_root.join(candidate)
                    }
                };
                Some(UserCommand::ExportSim(target))
            }
            "harness" | "spec" => Some(UserCommand::ShowActiveHarness),
            "use" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /sim use <harness-version-id-or-label>".to_string(),
                    ));
                    None
                } else {
                    Some(UserCommand::UseHarness(rest.to_string()))
                }
            }
            "help" => {
                self.push_sim_usage();
                None
            }
            other if other.starts_with('p') && other[1..].chars().all(|c| c.is_ascii_digit()) => {
                Some(UserCommand::ShowSimProblem(trimmed.to_string()))
            }
            _ => {
                self.push_sim_usage();
                None
            }
        }
    }

    fn push_sim_usage(&mut self) {
        self.entries.push(ChatEntry::System(
            "### SIM Commands\n\
             - `/sim`  Show active harness version and latest SIM run summary\n\
             - `/sim list`  List recurring harness problems (`P1..Pn`)\n\
             - `/sim show <P-id>`  View full attempt history, rationales, and outcomes\n\
             - `/sim harness`  Inspect active `HarnessSpec` configuration\n\
             - `/sim use <id>`  Activate a stored evolved harness version\n\
             - `/sim export [path]`  Export canonical Appendix D.3 SIM JSON\n\n\
             _Run multi-round optimization via CLI: `allyh sim evolve --suite <path>` or `allyh sim continue --from-run <id> --suite <path>`._"
                .to_string(),
        ));
    }

    fn parse_config_command(&mut self, arg: &str) -> Option<UserCommand> {
        let trimmed = arg.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("show") {
            return Some(UserCommand::RequestRepoProfile);
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();

        match sub.as_str() {
            "reset" | "clear" => Some(UserCommand::ResetRepoProfile),
            "set-check" | "check" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /config set-check <command>".to_string(),
                    ));
                    return None;
                }
                let mut profile =
                    RepoProfile::empty(&self.inspector.repo_id, &self.inspector.scope_id);
                profile.check_command = Some(rest.to_string());
                Some(UserCommand::SaveRepoProfile(profile))
            }
            "set-lint" | "lint" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /config set-lint <command>".to_string(),
                    ));
                    return None;
                }
                let mut profile =
                    RepoProfile::empty(&self.inspector.repo_id, &self.inspector.scope_id);
                profile.lint_command = Some(rest.to_string());
                Some(UserCommand::SaveRepoProfile(profile))
            }
            "set-test" | "test" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: /config set-test <command>".to_string(),
                    ));
                    return None;
                }
                let mut profile =
                    RepoProfile::empty(&self.inspector.repo_id, &self.inspector.scope_id);
                profile.test_command = Some(rest.to_string());
                Some(UserCommand::SaveRepoProfile(profile))
            }
            _ => {
                self.entries.push(ChatEntry::System(
                    "### Config Commands (Out-of-Tree LanceDB RepoProfile)\n\
                     - `/config`  Show detected languages, toolchains, and overrides\n\
                     - `/config set-check <cmd>`  Set a custom check/type-check command\n\
                     - `/config set-lint <cmd>`  Set a custom lint command\n\
                     - `/config set-test <cmd>`  Set a custom test command\n\
                     - `/config reset`  Restore automatic polyglot detection"
                        .to_string(),
                ));
                None
            }
        }
    }

    fn parse_lsp_command(&mut self, arg: &str) -> Option<UserCommand> {
        let trimmed = arg.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("status") {
            return Some(UserCommand::RequestLspStatus);
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();

        match sub.as_str() {
            "restart" => {
                let fam = (!rest.is_empty()).then(|| rest.to_string());
                Some(UserCommand::RestartLsp(fam))
            }
            _ => {
                self.entries.push(ChatEntry::System(
                    "### LSP Commands\n\
                     - `/lsp` or `/lsp status`  Show discovered/running LSP servers\n\
                     - `/lsp restart [lang]`  Restart all LSP servers or one language family (e.g. `rust`, `typescript`, `python`, `go`)"
                        .to_string(),
                ));
                None
            }
        }
    }

    fn parse_mcp_command(&mut self, arg: &str) -> Option<UserCommand> {
        let trimmed = arg.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("status") {
            return Some(UserCommand::RequestMcpStatus);
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();

        match sub.as_str() {
            "add" => {
                let mut add_parts = rest.splitn(2, char::is_whitespace);
                let name = add_parts.next().unwrap_or("").trim();
                let target = add_parts.next().unwrap_or("").trim();
                if name.is_empty() || target.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: `/mcp add <name> <http-url-or-command>`\n\
                         Examples:\n\
                         - `/mcp add docs https://mcp.example.com/rpc`\n\
                         - `/mcp add fs npx -y @modelcontextprotocol/server-filesystem .`"
                            .to_string(),
                    ));
                    return None;
                }
                let spec = format!("{name}={target}");
                match parse_mcp_server_spec(&spec) {
                    Ok(cfg) => Some(UserCommand::AddMcpServer(cfg)),
                    Err(err) => {
                        self.entries.push(ChatEntry::Error(format!(
                            "Invalid MCP server spec: {err}"
                        )));
                        None
                    }
                }
            }
            "remove" | "rm" | "delete" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: `/mcp remove <name>`".to_string(),
                    ));
                    None
                } else {
                    Some(UserCommand::RemoveMcpServer(rest.to_string()))
                }
            }
            _ => {
                self.entries.push(ChatEntry::System(
                    "### MCP Commands\n\
                     - `/mcp` or `/mcp status`  List connected external MCP servers and mounted tools\n\
                     - `/mcp add <name> <url-or-cmd>`  Connect & persist an MCP server in out-of-tree LanceDB\n\
                     - `/mcp remove <name>`  Disconnect & remove a configured MCP server\n\n\
                     _Run AllyH itself as an MCP server for external editors with `allyh mcp serve`._"
                        .to_string(),
                ));
                None
            }
        }
    }

    fn parse_memories_command(&mut self, arg: &str) -> Option<UserCommand> {
        let trimmed = arg.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("list") || trimmed.eq_ignore_ascii_case("ls") {
            return Some(UserCommand::RequestMemories);
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();
        match sub.as_str() {
            "add" | "new" | "save" | "remember" => self.parse_remember_command(rest),
            _ => {
                self.entries.push(ChatEntry::System(
                    "### Memories Commands\n\
                     - `/memories`  List & refresh active architectural invariants\n\
                     - `/memories add <rule>` or `/remember <rule>`  Record a new invariant (optional `[topic]` prefix)"
                        .to_string(),
                ));
                None
            }
        }
    }

    fn parse_remember_command(&mut self, arg: &str) -> Option<UserCommand> {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            self.entries.push(ChatEntry::System(
                "Usage: `/remember [topic] <rule statement>` (e.g. `/remember [storage] Always use LanceDB for state`)".to_string(),
            ));
            return None;
        }
        let (topic, rule_statement) = if let Some(after_open) = trimmed.strip_prefix('[')
            && let Some((raw_topic, rest)) = after_open.split_once(']')
            && !raw_topic.trim().is_empty()
            && !rest.trim().is_empty()
        {
            (raw_topic.trim().to_string(), rest.trim().to_string())
        } else {
            ("architecture".to_string(), trimmed.to_string())
        };
        Some(UserCommand::RecordDecision(CandidateDecision {
            topic,
            rule_statement,
            rationale: "Explicitly recorded by user in TUI".to_string(),
            affected_paths: Vec::new(),
        }))
    }

    fn parse_sessions_command(&mut self, arg: &str) -> Option<UserCommand> {
        let trimmed = arg.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("list") || trimmed.eq_ignore_ascii_case("ls") {
            return Some(UserCommand::RequestSessions);
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();
        match sub.as_str() {
            "resume" | "load" | "open" => {
                if rest.is_empty() {
                    self.entries.push(ChatEntry::System(
                        "Usage: `/sessions resume <session-id-prefix>`".to_string(),
                    ));
                    None
                } else {
                    Some(UserCommand::ResumeSession(rest.to_string()))
                }
            }
            _ => Some(UserCommand::ResumeSession(trimmed.to_string())),
        }
    }
}

fn extract_last_fenced_code_block(markdown: &str) -> Option<String> {
    let mut in_block = false;
    let mut current = Vec::new();
    let mut last_block = None;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            if !in_block {
                in_block = true;
                current.clear();
            } else {
                in_block = false;
                if !current.is_empty() {
                    last_block = Some(current.join("\n"));
                }
            }
        } else if in_block {
            current.push(line);
        }
    }
    last_block
}
