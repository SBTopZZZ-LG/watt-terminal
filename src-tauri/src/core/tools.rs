//! The agent's tools: plain Rust methods over a session, plus JSON schemas so a model can call them later.
//!
//! Read tools are always available. `run_command` starts a command, and it is refused unless the session is at an idle
//! prompt with shell integration live. `send_keys` types into the command the agent started, while it runs, and only that
//! one. Approval is not checked here; `agent::AgentCtx::call_tool` asks for it before calling these methods.

use std::cell::Cell;
use std::ops::Deref;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};

use crate::core::agent::AutoScope;
use crate::core::foreground::{self, Foreground, ForegroundKind};
use crate::core::fs_tools::{Place, Scope};
use crate::core::keys::KeyPlan;
use crate::core::llm::TurnCancel;
use crate::core::observer::{
    CallStatus, InjectRefusal, InputState, IntegrationStatus, LevelKind, LOCAL_KEY, ObserverStatus, OpenAgentRecord,
    SHELL_EXITED_TEXT, YieldSignals,
};
use crate::core::record::{Cwd, Record, RecordSummary, RecordStatus, Source};
use crate::core::session::{IntegrateOutcome, Session};
use crate::core::settings::LimitsSettings;

/// The wait `run_command` gives a command when the model gives no `wait_seconds`. A command still running at its end is
/// returned as `RunOutcome::Running`, and the shell keeps it.
pub const DEFAULT_RUN_WAIT_SECONDS: u64 = 5;
pub const DEFAULT_RUN_WAIT: Duration = Duration::from_secs(DEFAULT_RUN_WAIT_SECONDS);
/// The most logical lines `get_screen` returns with `lines`.
pub const MAX_SCREEN_LINES: usize = 200;
/// The refusal for `request_integration` while the shell in the foreground is still starting (see `Core::integration_starting`).
const STARTING_REFUSAL: &str = "cannot integrate the shell yet: it is still starting (it has printed nothing since its command began, or its \
     screen is still changing). Wait a few seconds, or use get_screen to see what it shows, then call request_integration again.";
/// The last non-blank screen rows a running `run_command` result carries.
const SCREEN_TAIL_ROWS: usize = 20;
/// How long zsh must sit at a continuation prompt (PS2) after a `run_command` line before the call returns
/// `NotRun { WaitingForInput }`. Short enough to report promptly, long enough that a multi-line command passing
/// through PS2 for a moment is not cut off.
pub const WAITING_FOR_INPUT_AFTER: Duration = Duration::from_secs(2);
/// The most `send_keys` calls one turn may make. Its own limit: it is not the run_command limit.
pub const SEND_KEYS_PER_TURN: u32 = 60;
/// The last non-blank rows a `send_keys` result carries.
const SEND_TAIL_ROWS: usize = 15;
/// After keys are sent, `send_keys` returns once the screen has been quiet for `SEND_QUIET`, or `SEND_WAIT` has passed, or the
/// command has finished. The wait is short: the agent polls with wait or get_screen for the rest.
const SEND_QUIET: Duration = Duration::from_millis(300);
const SEND_WAIT: Duration = Duration::from_millis(1500);
/// The refusal for `send_keys` while the program on the screen asks for a password or other secret. Refused even when the
/// user has approved the call: the agent never types a secret, and the user types it.
pub const KEYS_PASSWORD_REFUSAL: &str = "cannot send keys: the program is asking for a password or secret: do not type it; ask the user to type it themselves";
/// The longest one `wait` call may last, and the length when the model gives no `seconds`.
pub const MAX_WAIT_SECONDS: u64 = 120;
pub const DEFAULT_WAIT_SECONDS: u64 = 10;
/// After a screen change, `wait` returns once the screen has been quiet for `WAIT_QUIET`, or `WAIT_BURST` after the
/// first change, whichever comes first. So the snapshot is not a frame that is still being drawn.
const WAIT_QUIET: Duration = Duration::from_millis(300);
const WAIT_BURST: Duration = Duration::from_millis(1500);
const RUN_POLL: Duration = Duration::from_millis(25);
/// After a command's D, the shell's prompt (A) can take a while: the user's precmd hooks run first. `run_command` waits up
/// to this long for the prompt before it returns, so a back-to-back call is not refused in that gap.
const PROMPT_SETTLE: Duration = Duration::from_secs(3);
/// Added to a `run_command` result when the text the user had typed on the prompt was cleared (Ctrl-C) before the command ran.
/// The model reads it, so it is not surprised by the command's clean line.
pub const TYPED_CLEARED_NOTE: &str = "Text the user had typed at the prompt was cleared (Ctrl-C) before this command ran.";
/// The refusal when the prompt does not return after the clear. Nothing was submitted, so the command did not run.
const CLEAR_NO_PROMPT: &str = "the text the user had typed at the prompt was cleared (Ctrl-C), but the shell did not return to a prompt in time, so the command was not run. Use get_screen to check the shell, then try again";
/// The refusal for a `run_command` while the nested shell has not answered a submitted line (see `InputState::Unresponsive`).
pub const UNRESPONSIVE_REFUSAL: &str = "cannot run a command now: the shell is not answering (it may be busy, or the connection dropped); use get_screen, or ask the user";
/// Added to a nested `run_command` result that may be waiting for a password or other input. The agent must not type it.
pub const INPUT_WAIT_NOTE: &str = "The shell appears to be waiting for a password or other input. Do not type it. Ask the user to handle it, then use get_screen.";
/// Added to a `run_command` result whose record ended without its end marker because the shell exited while it ran.
pub const SHELL_EXIT_DURING_RUN_NOTE: &str = "The shell exited while this command ran, so its record is incomplete: its output may be cut short and its exit status is unknown. Nothing more can run in the shell: tell the user to click the \"Start new session\" button in the input bar, and do not retry.";
/// The next step, when the foreground is a shell or program without integration. Used by the refusal, the screen and the note.
pub const INTEGRATE_HINT: &str = "Call request_integration to ask for it.";
/// The refusal for `request_integration` while the shell waits for a password or passphrase: the loader must not be typed there.
pub const INTEGRATE_PASSWORD_REFUSAL: &str = "cannot integrate the shell now: it appears to be waiting for a password or other input. Do not type it. Ask the user to handle it, then call request_integration again.";
/// The refusal for `request_integration` while the foreground is an ssh or mosh that runs a program on the remote host
/// (`ssh host make`). The shell is not there to integrate, and the integration's Ctrl-C would stop that program.
pub const REMOTE_PROGRAM_REFUSAL: &str = "cannot integrate the shell now: that command runs a program on the remote host, not a shell; wait for it with wait or stop it.";
/// A remote or nested shell that has been quiet this long, after output, returns `run_command` early (see `early_reason`).
pub const REMOTE_SHELL_QUIET: Duration = Duration::from_millis(500);
/// A password-like prompt that has been quiet this long returns `run_command` early (see `early_reason`).
pub const NEEDS_USER_QUIET: Duration = Duration::from_millis(300);
const DEFAULT_LIST: usize = 10;
const DEFAULT_LIMIT: usize = 4096;
const MAX_LIMIT: usize = 64 << 10;

#[derive(Debug, Clone, Serialize)]
pub struct ScreenView {
    pub rows: Vec<String>,
    /// (row, col), zero-based.
    pub cursor: (u16, u16),
    pub alternate_screen: bool,
    /// (rows, cols)
    pub size: (u16, u16),
    pub state: InputState,
    pub observer_status: ObserverStatus,
    pub integration_status: IntegrationStatus,
    /// The foreground program hint, while a command runs (core/foreground.rs). Left out when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground: Option<Foreground>,
    /// The label of the nested shell on top (the command that started it). Left out on the local shell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Set only by `get_screen` with `lines`: `rows` are then logical lines (see `HistoryView`). Left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryView>,
}

/// What `get_screen` with `lines` says about the rows it returned.
#[derive(Debug, Clone, Serialize)]
pub struct HistoryView {
    /// How many logical lines `rows` has.
    pub lines: usize,
    /// True when older lines were left out to stay under the byte cap.
    pub truncated: bool,
    /// True on the alternate screen, which has no history: `rows` are the visible rows.
    pub no_history: bool,
}

/// The shell the agent acts in: the top level of the session. `key` is the level's key (0 is the local shell), which an
/// approval is bound to: a command approved for one key is refused if another shell is on top when it is submitted. A
/// nested level has a `location` (the command that started it) and the user, host and shell its Hello gave. The local
/// shell has none of those.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TopLevel {
    pub key: u64,
    /// The approve-all scope of the terminal this level belongs to: its stable tab id and this shell's `key`.
    pub approval: AutoScope,
    pub location: Option<String>,
    pub user: Option<String>,
    pub host: Option<String>,
    pub sh: Option<String>,
}

impl TopLevel {
    /// True when the top shell is a nested level, not the local machine's shell.
    pub fn is_nested(&self) -> bool {
        self.location.is_some()
    }
}

/// The scope one file tool call resolves to: the terminal named by its optional `terminal` argument (the chat's first
/// terminal when unnamed), read live at call time. `terminal` is the tag the approval card and control events carry
/// (Some only with two or more terminals); it is not the id the model named.
#[derive(Debug, Clone)]
pub struct FileTarget {
    pub scope: Option<Scope>,
    pub top: TopLevel,
    pub terminal: Option<String>,
}

impl FileTarget {
    pub fn place(&self) -> Place<'_> {
        if self.top.is_nested() {
            return Place::Remote { host: self.top.host.clone().unwrap_or_else(|| "another machine".to_string()) };
        }
        match &self.scope {
            Some(scope) => Place::Local(scope),
            None => Place::Unknown,
        }
    }
}

/// The command `send_keys` would type into, as the approval card names it (see `AgentTools::send_keys_precheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendTarget {
    /// The command's record id. None at the continuation of the agent's own line, which has no record (Ctrl-C only).
    pub record: Option<u64>,
    /// The command text. Empty when there is no record.
    pub command: String,
}

/// What `send_keys` gives back. `Sent` when the keys went in and the command is still running; `Finished` when the command
/// ended while the call waited (like `wait`, with the record).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SendKeysOutcome {
    Sent {
        /// The bytes written: the text, then each key.
        bytes: usize,
        /// The key names, in the order sent.
        keys: Vec<String>,
        /// The literal text, when the call typed some. Left out otherwise.
        #[serde(skip_serializing_if = "String::is_empty")]
        text: String,
        state: InputState,
        /// The last non-blank rows of the screen after the keys.
        screen_tail: Vec<String>,
    },
    Finished {
        record: Record,
    },
}

/// One page of a command's rendered output. `offset` and `limit` are byte counts, moved to character boundaries.
#[derive(Debug, Clone, Serialize)]
pub struct CommandView {
    #[serde(flatten)]
    pub record: RecordSummary,
    pub cwd: Option<Cwd>,
    pub output: String,
    pub offset: usize,
    pub total_bytes: usize,
    /// True when output continues after this page.
    pub truncated: bool,
}

/// Why a submitted line never ran, when the call returns without a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotRunReason {
    /// The line was cancelled (Ctrl-C back to the prompt) or the user finished it themselves. It will not run.
    Abandoned,
    /// zsh has been waiting for the rest of the line for `WAITING_FOR_INPUT_AFTER`. Nothing was sent. `send_keys` with
    /// Ctrl-C alone and no id cancels that line (see `Core::keys_target`).
    WaitingForInput,
    /// The turn was cancelled while the call waited. Nothing is sent to the shell to stop it: a line that was already
    /// sent keeps running, so the command may still be running; the user can Ctrl-C it in the terminal.
    Cancelled,
    /// The turn was cancelled before the line was sent. Nothing was written to the shell, so nothing is running.
    CancelledBeforeSend,
}

/// Why a `run_command` call returned while its command was still going.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum YieldReason {
    /// The wait ran out while the command had not finished.
    Timeout,
    /// The command opened a login shell (ssh with no remote command, su, a bare shell, a container shell) and the shell has
    /// turned on bracketed paste, which shells with line editing do at their prompt. Its shell has no integration, so
    /// commands cannot run in it yet.
    RemoteShell,
    /// The last row of the screen is a password, passphrase, host-key or verification prompt, and the screen is quiet: the
    /// user must answer it.
    NeedsUser,
}

// `Finished` carries a whole Record. Boxing it would change the public RunOutcome type, so it stays inline.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RunOutcome {
    /// The command finished within the wait.
    Finished { record: Record },
    /// The command had not finished when the wait ended. The shell keeps running it; nothing is sent to stop it.
    /// `record_id` is the command's id (the handle for `wait` and `get_command`), or null when the shell has not started
    /// the command yet. `state` is the shell state at that moment: only a command that has started is still running.
    /// `screen_tail` is the last non-blank rows of the screen, and `hint` says what to do next.
    Running {
        reason: YieldReason,
        record_id: Option<u64>,
        call_id: String,
        state: InputState,
        /// The foreground program hint (see `ScreenView::foreground`). Left out when there is none.
        #[serde(skip_serializing_if = "Option::is_none")]
        foreground: Option<Foreground>,
        waited_ms: u64,
        screen_tail: Vec<String>,
        hint: String,
    },
    /// The line did not run, or is stuck waiting for input. The shell is not touched; the caller decides what to do.
    NotRun { reason: NotRunReason },
}

/// Why a `wait` returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    /// The shell was at an idle prompt when the wait began, so there was nothing to wait for.
    Idle,
    /// The session exited, when the wait began or while it ran.
    SessionExited,
    /// A command finished while the wait ran. `record` carries it.
    CommandFinished,
    /// The visible screen changed (not reported with `ignore_updates`).
    ScreenChanged,
    /// The time ran out and nothing above happened.
    Timeout,
    /// The turn was cancelled.
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct WaitView {
    pub reason: WaitReason,
    pub waited_ms: u64,
    pub state: InputState,
    pub screen: ScreenView,
    /// The command that finished, for `CommandFinished`. Serialized like `RunOutcome::Finished`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<Record>,
}

/// The session's state as the agent loop reads it for each model call (see `AgentTools::session_facts`).
#[derive(Debug, Clone)]
pub struct SessionFacts {
    pub state: InputState,
    pub integration: IntegrationStatus,
    pub observer: ObserverStatus,
    /// (rows, cols)
    pub size: (u16, u16),
    /// The local shell's directory and host (OSC 7), when known.
    pub cwd: Option<Cwd>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSchema {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

/// What the agent may do. Methods return plain data; `call` takes and returns JSON.
pub trait AgentTools {
    /// The last `n` finished commands, oldest first.
    fn list_commands(&self, n: usize) -> Vec<RecordSummary>;
    fn get_command(&self, id: u64, offset: usize, limit: usize) -> Result<CommandView, String>;
    fn get_screen(&self) -> ScreenView;
    /// The screen with its last `lines` logical lines of history (see `HistoryView`). Defaults to the visible screen, so a
    /// fake needs no change.
    fn get_screen_lines(&self, _lines: usize) -> ScreenView {
        self.get_screen()
    }
    /// The agent's own commands still open (see `OpenAgentRecord`). Read per model call. Empty by default.
    fn open_agent_records(&self) -> Vec<OpenAgentRecord> {
        Vec::new()
    }
    /// The ids of every open command, the user's and the agent's. Read per model call and while a reply streams, to see a
    /// command finish (see `finished_since` in core/chat/agent_loop). Empty by default.
    fn open_record_ids(&self) -> Vec<u64> {
        Vec::new()
    }
    /// The summary of a finished command, by id. None when there is no such finished command. Defaults to None.
    fn finished_summary(&self, _id: u64) -> Option<RecordSummary> {
        None
    }
    fn get_cwd(&self) -> Option<Cwd>;
    /// The foreground program hint, while a command runs (core/foreground.rs). A hint only, never a safety decision.
    /// Defaults to None, so a fake without a shell needs no change.
    fn foreground(&self) -> Option<Foreground> {
        None
    }
    /// How long the foreground hint's command has run (see `foreground`). Defaults to None, so a fake needs no change.
    fn foreground_age(&self) -> Option<Duration> {
        None
    }
    /// The shell on top (see `TopLevel`). Defaults to the local shell, so a fake without a shell needs no change.
    fn top_level(&self) -> TopLevel {
        TopLevel::default()
    }
    /// Runs `command` in the shell on top, and waits up to `wait` for it to finish. A command still running at the end of the
    /// wait is returned as `RunOutcome::Running`; it is not stopped. `expected_level` is the key the call was approved for:
    /// when another shell is on top by the time it is submitted, nothing is written. None means no check (tests and fakes).
    fn run_command(&self, command: &str, wait: Duration, expected_level: Option<u64>) -> Result<RunOutcome, String>;
    /// Waits up to `seconds` (already clamped to 1..=MAX_WAIT_SECONDS) for the shell to do something worth reporting. See
    /// `WaitReason`. With `record`, the wait is keyed to that command: it ends when that command finishes. Counts against
    /// the turn's wait budget, not the command limit.
    fn wait(&self, seconds: u64, ignore_updates: bool, record: Option<u64>) -> Result<WaitView, String>;
    /// Whether `run_command` would be refused now (not at an idle prompt, and the other refusals it makes before it writes).
    /// Checked before the approval card, so the user is not asked to approve a command that will be refused. Text the user
    /// typed on the prompt does not refuse it: `run_command` clears that text first. Writes nothing.
    fn run_command_precheck(&self) -> Result<(), String> {
        Ok(())
    }
    /// Whether the last `run_command` cleared the user's typed text before it ran, and resets that mark. `call` reads it right
    /// after `run_command` to add `TYPED_CLEARED_NOTE`. Defaults to false (a fake clears nothing).
    fn take_typed_cleared(&self) -> bool {
        false
    }
    /// The session's live facts, read per model call for the environment note and the exit notes (see `SessionFacts`).
    /// None for a fake without a shell, so it gets no such note.
    fn session_facts(&self) -> Option<SessionFacts> {
        None
    }
    /// Checks that `request_integration` may start now, and returns the label of the shell it would integrate (the command
    /// that holds the foreground). The error is the text the model reads. Writes nothing. A fake without a shell refuses.
    fn integration_precheck(&self) -> Result<String, String> {
        Err("shell integration is not available here".into())
    }
    /// Integrates the shell in the foreground (see `Session::integrate_shell`). Blocking. A fake without a shell fails.
    fn integrate_shell(&self) -> IntegrateOutcome {
        IntegrateOutcome::Failed { hint: "shell integration is not available here".into() }
    }
    /// Checks `send_keys` before the approval card: the cap, the target (see `send_keys`), and the password refusal. Writes
    /// nothing. A fake without a shell refuses.
    fn send_keys_precheck(&self, _plan: &KeyPlan) -> Result<SendTarget, String> {
        Err("send_keys is not available here".into())
    }
    /// How many times the user has typed into the terminal since the session started. A `send_keys` approval ends when it
    /// changes. Defaults to 0 (a fake has no user).
    fn user_writes(&self) -> u64 {
        0
    }
    /// Types `plan` into the command the agent started, when it may take keys now: a running command the agent started, on
    /// the top level. `record` is the command the call is bound to (the approved one, or the id the model named) and
    /// `expected_level` the shell key it was approved for. The result is what the model reads. A fake without a shell refuses.
    fn send_keys(&self, _plan: &KeyPlan, _record: Option<u64>, _expected_level: Option<u64>) -> Result<SendKeysOutcome, String> {
        Err("send_keys is not available here".into())
    }
    /// The view that a call of the tool `name` is for, when the tools are several terminals (core/terminals). `args` picks
    /// one. The agent gates such a call on that view (its precheck, its approval card and its level are the chosen
    /// terminal's) and runs it there. Ok(None): the tools run the call themselves. Err: the call names no terminal of this
    /// turn, and nothing runs. Defaults to Ok(None), so a single session needs no change.
    fn scoped(&self, _name: &str, _args: &Value) -> Result<Option<Box<dyn AgentTools + '_>>, String> {
        Ok(None)
    }
    /// The id of the terminal these tools act on, when the chat has two or more (see core/terminals). Left out otherwise, so
    /// the events of a single terminal do not change. None for a single session.
    fn terminal_id(&self) -> Option<String> {
        None
    }
    /// The id of the terminal an approval card names. Unlike `terminal_id`, this is set whenever the call has a concrete
    /// terminal, even when it is the chat's only one (see core/terminals `TerminalView`). None for a single session.
    fn approval_terminal(&self) -> Option<String> {
        self.terminal_id()
    }
    /// The ids of the terminals of the chat, the default first. Empty for a single session.
    fn terminal_ids(&self) -> Vec<String> {
        Vec::new()
    }
    /// The file scope of one file tool call, from its `terminal` argument. None: the single session has no per-call
    /// scope to resolve, so the caller falls back to the session's own view.
    fn fs_target(&self, _args: &Value) -> Result<Option<FileTarget>, String> {
        Ok(None)
    }

    /// Calls a tool by schema name. Optional arguments take their defaults. Does not ask for approval. `expected_level` is
    /// passed to `run_command` (see there).
    fn call(&self, name: &str, args: &Value, expected_level: Option<u64>) -> Result<Value, String> {
        match name {
            "list_commands" => to_json(self.list_commands(usize_arg(args, "n", DEFAULT_LIST)?)),
            "get_command" => {
                let id = u64_arg(args, "id")?;
                let offset = usize_arg(args, "offset", 0)?;
                let limit = usize_arg(args, "limit", DEFAULT_LIMIT)?.min(MAX_LIMIT);
                to_json(self.get_command(id, offset, limit)?)
            }
            "get_screen" => {
                let mut value = match lines_arg(args)? {
                    None => to_json(self.get_screen())?,
                    Some((lines, note)) => {
                        let mut value = to_json(self.get_screen_lines(lines))?;
                        if let Some(note) = note {
                            value["note"] = json!(note);
                        }
                        value
                    }
                };
                if let Some(running) = running_note(&self.open_agent_records(), self.foreground_age()) {
                    add_note(&mut value, &running);
                }
                Ok(value)
            }
            "get_cwd" => to_json(self.get_cwd()),
            "wait" => {
                let (seconds, note) = wait_seconds_arg(args);
                let ignore_updates = bool_arg(args, "ignore_updates", false)?;
                let record = opt_u64_arg(args, "id")?;
                let mut value = to_json(self.wait(seconds, ignore_updates, record)?)?;
                if let Some(note) = note {
                    value["note"] = json!(note);
                }
                if let Some(running) = running_note(&self.open_agent_records(), self.foreground_age()) {
                    add_note(&mut value, &running);
                }
                Ok(value)
            }
            "run_command" => {
                let command = str_arg(args, "command")?;
                let (seconds, clamp_note) = seconds_arg(args, "wait_seconds", DEFAULT_RUN_WAIT_SECONDS);
                let outcome = self.run_command(command, Duration::from_secs(seconds), expected_level)?;
                let cleared = self.take_typed_cleared();
                let reason = match &outcome {
                    RunOutcome::Running { reason, .. } => Some(*reason),
                    _ => None,
                };
                let exited_during = exited_during_run(&outcome, self.session_facts().map(|f| f.state));
                let mut value = to_json(outcome)?;
                let mut notes: Vec<String> = clamp_note.into_iter().collect();
                if cleared {
                    value["typed_text_cleared"] = json!(true);
                    notes.push(TYPED_CLEARED_NOTE.to_string());
                }
                if exited_during {
                    notes.push(SHELL_EXIT_DURING_RUN_NOTE.to_string());
                }
                // The do-not-type note. A password-like prompt always gets it. A remote shell never does: its hint says what to
                // do, and that shell is ready for a request, not waiting for input. Otherwise, in a nested shell, a call that
                // is still running or sits at a password prompt gets it, as before.
                let input_note = match reason {
                    Some(YieldReason::NeedsUser) => true,
                    Some(YieldReason::RemoteShell) => false,
                    Some(YieldReason::Timeout) => self.top_level().is_nested(),
                    None => self.top_level().is_nested() && screen_waits_for_input(&self.get_screen().rows),
                };
                if input_note {
                    notes.push(INPUT_WAIT_NOTE.to_string());
                }
                if reason.is_some()
                    && let Some(running) = running_note(&self.open_agent_records(), self.foreground_age())
                {
                    notes.push(running);
                }
                if !notes.is_empty() {
                    value["note"] = json!(notes.join(" "));
                }
                Ok(value)
            }
            "send_keys" => {
                let plan = KeyPlan::from_args(args)?;
                let record = plan.record;
                to_json(self.send_keys(&plan, record, expected_level)?)
            }
            other => Err(format!("unknown tool `{other}`")),
        }
    }
}

/// What one agent turn may spend: the wait time (`wait`) and the `send_keys` writes. The caps are per turn, so every view of
/// a turn shares one `TurnBudget`, whatever terminal it is over (see core/terminals).
pub struct TurnBudget {
    /// The most `wait` may spend in total. Past it, `wait` returns an error without waiting.
    wait_budget: Duration,
    /// Time spent in `wait` so far.
    wait_used: Mutex<Duration>,
    /// `send_keys` calls that wrote keys so far (see `SEND_KEYS_PER_TURN`).
    keys_sent: AtomicU32,
}

impl TurnBudget {
    pub fn new(wait_budget: Duration) -> Self {
        TurnBudget { wait_budget, wait_used: Mutex::new(Duration::ZERO), keys_sent: AtomicU32::new(0) }
    }

    /// Err when the turn's wait time is used up. Checked before a `wait` starts.
    pub fn check_wait(&self) -> Result<(), String> {
        let used = *self.wait_used.lock().unwrap_or_else(|e| e.into_inner());
        if used >= self.wait_budget {
            return Err(format!(
                "wait budget for this turn is used up ({} s of waiting); stop waiting and report what you have",
                used.as_secs()
            ));
        }
        Ok(())
    }

    /// Counts `spent` (the time a `wait` took) against the turn's wait time.
    pub fn spend_wait(&self, spent: Duration) {
        *self.wait_used.lock().unwrap_or_else(|e| e.into_inner()) += spent;
    }

    /// Err when the turn's `send_keys` calls that write are used up (see `SEND_KEYS_PER_TURN`).
    pub fn check_keys(&self) -> Result<(), String> {
        if self.keys_sent.load(Ordering::Relaxed) >= SEND_KEYS_PER_TURN {
            return Err(format!(
                "the send_keys limit for this turn is reached ({SEND_KEYS_PER_TURN} calls). Use wait or get_screen, or ask the user to act."
            ));
        }
        Ok(())
    }

    /// Counts one `send_keys` call that wrote keys.
    pub fn count_keys(&self) {
        self.keys_sent.fetch_add(1, Ordering::Relaxed);
    }
}

/// The session a `SessionTools` acts on: borrowed for a turn's own tools, or shared (an `Arc`) for a terminal's view, which
/// must own what it acts on (see `SessionTools::shared`).
enum SessionHandle<'a> {
    Borrowed(&'a Session),
    Shared(Arc<Session>),
}

impl Deref for SessionHandle<'_> {
    type Target = Session;

    fn deref(&self) -> &Session {
        match self {
            SessionHandle::Borrowed(session) => session,
            SessionHandle::Shared(session) => session.as_ref(),
        }
    }
}

/// The tools over one live session. The agent makes one per turn; the budget (see `TurnBudget`) is per turn too.
pub struct SessionTools<'a> {
    session: SessionHandle<'a>,
    /// The owning terminal's stable approval tab id (0 for fakes and single-session tests).
    approval_tab: u64,
    /// The continuation wait `run_command` uses. `WAITING_FOR_INPUT_AFTER` unless a test overrides it.
    input_wait: Duration,
    /// When set, `run_command` checks it while it waits and before it sends anything.
    cancel: Option<Arc<TurnCancel>>,
    /// The turn's wait and `send_keys` budget. `new` gives this view its own (the saved limits' wait budget).
    budget: Arc<TurnBudget>,
    /// Set by `run_command` when it cleared the user's typed text, and read (and reset) by `take_typed_cleared`.
    typed_cleared: Cell<bool>,
}

impl<'a> SessionTools<'a> {
    pub fn new(session: &'a Session) -> Self {
        SessionTools::with_input_wait(session, WAITING_FOR_INPUT_AFTER)
    }

    /// Like `new`, with a different continuation wait. For tests.
    pub fn with_input_wait(session: &'a Session, input_wait: Duration) -> Self {
        SessionTools::from_handle(SessionHandle::Borrowed(session), input_wait)
    }

    fn from_handle(session: SessionHandle<'a>, input_wait: Duration) -> Self {
        SessionTools {
            session,
            approval_tab: 0,
            input_wait,
            cancel: None,
            budget: Arc::new(TurnBudget::new(LimitsSettings::default().max_wait())),
            typed_cleared: Cell::new(false),
        }
    }

    /// The owning terminal's stable approval tab id, so approve-all from another terminal tab is suspended here.
    pub fn with_approval_tab(mut self, tab: u64) -> Self {
        self.approval_tab = tab;
        self
    }

    /// Like `new`, with the per-turn wait budget of the saved limits (the app) or a shorter one (tests).
    pub fn with_wait_budget(self, budget: Duration) -> Self {
        SessionTools { budget: Arc::new(TurnBudget::new(budget)), ..self }
    }

    /// Uses `budget` for this view instead of its own, so the wait and `send_keys` caps hold across the views that share it.
    pub fn with_budget(self, budget: Arc<TurnBudget>) -> Self {
        SessionTools { budget, ..self }
    }

    /// Lets the turn's cancel stop `run_command`'s wait. A cancelled call returns `NotRun { Cancelled }` within one poll.
    /// It never sends a command that has not been sent yet, and it does not stop one that was: nothing is written to the
    /// shell for a cancel.
    pub fn with_cancel(self, cancel: Arc<TurnCancel>) -> Self {
        SessionTools { cancel: Some(cancel), ..self }
    }

    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.is_cancelled())
    }
}

impl SessionTools<'static> {
    /// The tools over a shared session, for a terminal's view (core/terminals). The view owns its session, so it can be
    /// returned from a call and kept while the terminal leaves the chat. The continuation wait is the default one.
    pub fn shared(session: Arc<Session>) -> Self {
        SessionTools::from_handle(SessionHandle::Shared(session), WAITING_FOR_INPUT_AFTER)
    }
}

static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

impl AgentTools for SessionTools<'_> {
    fn list_commands(&self, n: usize) -> Vec<RecordSummary> {
        let all = self.session.records();
        all[all.len().saturating_sub(n)..].to_vec()
    }

    fn get_command(&self, id: u64, offset: usize, limit: usize) -> Result<CommandView, String> {
        let r = self.session.get_record(id).ok_or_else(|| format!("no finished command with id {id}"))?;
        let total = r.output.len();
        let start = char_floor(&r.output, offset.min(total));
        let mut end = char_floor(&r.output, start.saturating_add(limit).min(total));
        if end == start && start < total {
            // A limit smaller than one character still makes progress, so paging cannot get stuck.
            end = start + r.output[start..].chars().next().map_or(0, char::len_utf8);
        }
        Ok(CommandView {
            record: RecordSummary::from(&r),
            cwd: r.cwd.clone(),
            output: r.output[start..end].to_string(),
            offset: start,
            total_bytes: total,
            truncated: end < total,
        })
    }

    fn get_screen(&self) -> ScreenView {
        let snap = self.session.screen_snapshot();
        ScreenView {
            rows: snap.rows,
            cursor: snap.cursor,
            alternate_screen: snap.alternate_screen,
            size: snap.size,
            state: self.session.state(),
            observer_status: self.session.observer_status(),
            integration_status: self.session.integration_status(),
            foreground: self.session.foreground(),
            location: self.session.location(),
            history: None,
        }
    }

    fn get_screen_lines(&self, lines: usize) -> ScreenView {
        let history = self.session.screen_lines(lines);
        let mut screen = self.get_screen();
        screen.history = Some(HistoryView {
            lines: history.rows.len(),
            truncated: history.truncated,
            no_history: history.no_history,
        });
        screen.rows = history.rows;
        screen
    }

    fn open_agent_records(&self) -> Vec<OpenAgentRecord> {
        self.session.open_agent_records()
    }

    fn open_record_ids(&self) -> Vec<u64> {
        self.session.open_record_ids()
    }

    fn finished_summary(&self, id: u64) -> Option<RecordSummary> {
        self.session.record_summary(id)
    }

    fn get_cwd(&self) -> Option<Cwd> {
        self.session.cwd()
    }

    fn foreground(&self) -> Option<Foreground> {
        self.session.foreground()
    }

    fn foreground_age(&self) -> Option<Duration> {
        self.session.foreground_age()
    }

    fn top_level(&self) -> TopLevel {
        let levels = self.session.levels();
        let Some(top) = levels.last() else {
            return TopLevel { approval: AutoScope { tab: self.approval_tab, level: LOCAL_KEY }, ..TopLevel::default() };
        };
        let nested = top.kind == LevelKind::Remote;
        TopLevel {
            key: top.key,
            approval: AutoScope { tab: self.approval_tab, level: top.key },
            location: nested.then(|| top.label.clone()),
            user: top.user.clone(),
            host: top.host.clone(),
            sh: top.sh.clone(),
        }
    }

    fn run_command(&self, command: &str, wait: Duration, expected_level: Option<u64>) -> Result<RunOutcome, String> {
        if command.trim().is_empty() {
            return Err("command is empty".into());
        }
        // A CR or ESC inside the text would submit or escape early, so only plain newlines and tabs are allowed.
        if let Some(c) = command.chars().find(|c| c.is_control() && *c != '\n' && *c != '\t') {
            return Err(format!("command contains the control character {c:?}, which cannot be sent"));
        }
        self.typed_cleared.set(false);
        if let Some(refusal) = self.not_at_prompt() {
            return Err(refusal);
        }
        if self.cancelled() {
            return Ok(RunOutcome::NotRun { reason: NotRunReason::CancelledBeforeSend });
        }
        // Text the user typed on the prompt is cleared with Ctrl-C, so the command is submitted to a clean line. This runs
        // here, after the approval, so text typed while the card waited is cleared too. Nothing is cleared for a command
        // that is refused above or cancelled.
        if self.clear_user_text(expected_level)? {
            self.typed_cleared.set(true);
        }
        let call_id = format!("run-{}", NEXT_RUN.fetch_add(1, Ordering::Relaxed));
        // submit() re-checks the prompt, and the user's text, atomically, so a racing user submit or keystroke wins or
        // loses cleanly.
        self.session
            .submit_bound(Source::Agent { call_id: call_id.clone() }, command, expected_level)
            .map_err(|e| e.to_string())?;

        let started = Instant::now();
        let deadline = started + wait;
        loop {
            // One lock read per poll: the outcome, the shell state and the record id come from the same moment.
            match self.session.call_status(&call_id, self.input_wait) {
                CallStatus::Finished(record) => {
                    self.settle_at_prompt();
                    return Ok(RunOutcome::Finished { record: *record });
                }
                CallStatus::Abandoned => return Ok(RunOutcome::NotRun { reason: NotRunReason::Abandoned }),
                CallStatus::WaitingForInput => return Ok(RunOutcome::NotRun { reason: NotRunReason::WaitingForInput }),
                CallStatus::Pending { state, record_id } => {
                    if self.cancelled() {
                        return Ok(RunOutcome::NotRun { reason: NotRunReason::Cancelled });
                    }
                    if let Some(reason) = self.early_yield(&call_id, state) {
                        return Ok(self.yielded(&call_id, state, record_id, started.elapsed(), reason));
                    }
                    if Instant::now() >= deadline {
                        return Ok(self.yielded(&call_id, state, record_id, started.elapsed(), YieldReason::Timeout));
                    }
                }
            }
            thread::sleep(RUN_POLL);
        }
    }

    fn wait(&self, seconds: u64, ignore_updates: bool, record: Option<u64>) -> Result<WaitView, String> {
        if let Some(id) = record
            && !self.session.has_finished_record(id)
            && !self.session.record_is_open(id)
        {
            return Err(format!("no command with id {id} is running or finished in this session"));
        }
        self.budget.check_wait()?;
        let started = Instant::now();
        let view = self.wait_for(seconds, ignore_updates, record, started);
        self.budget.spend_wait(started.elapsed());
        Ok(view)
    }

    fn run_command_precheck(&self) -> Result<(), String> {
        // The same refusal run_command makes before it writes, first: a call that is doomed gets no approval card. Text the
        // user typed does not refuse: run_command clears it.
        match self.not_at_prompt() {
            Some(refusal) => Err(refusal),
            None => Ok(()),
        }
    }

    fn take_typed_cleared(&self) -> bool {
        self.typed_cleared.replace(false)
    }

    fn session_facts(&self) -> Option<SessionFacts> {
        Some(SessionFacts {
            state: self.session.state(),
            integration: self.session.integration_status(),
            observer: self.session.observer_status(),
            size: self.session.screen_snapshot().size,
            cwd: self.session.cwd(),
        })
    }

    fn integration_precheck(&self) -> Result<String, String> {
        if self.session.state() == InputState::Exited {
            return Err(format!("cannot integrate the shell now: {SHELL_EXITED_TEXT}"));
        }
        if let Some(reason) = self.session.integration_refusal() {
            return Err(integration_refusal_text(&reason));
        }
        // An ssh or mosh that runs a command runs a program on the remote host: there is no shell to integrate, and the
        // integration's Ctrl-C would stop that program.
        if self.session.foreground().is_some_and(|fg| fg.kind == ForegroundKind::Ssh) && !self.session.foreground_is_login() {
            return Err(REMOTE_PROGRAM_REFUSAL.to_string());
        }
        if screen_waits_for_input(&self.session.screen_snapshot().rows) {
            return Err(INTEGRATE_PASSWORD_REFUSAL.to_string());
        }
        if self.session.integration_starting() {
            return Err(STARTING_REFUSAL.to_string());
        }
        Ok(self.session.foreground().map(|fg| fg.command).unwrap_or_default())
    }

    fn integrate_shell(&self) -> IntegrateOutcome {
        self.session.integrate_shell()
    }

    fn send_keys_precheck(&self, plan: &KeyPlan) -> Result<SendTarget, String> {
        self.keys_budget()?;
        self.keys_target_checked(plan.record, plan)
    }

    fn user_writes(&self) -> u64 {
        self.session.user_writes()
    }

    fn send_keys(&self, plan: &KeyPlan, record: Option<u64>, expected_level: Option<u64>) -> Result<SendKeysOutcome, String> {
        self.keys_budget()?;
        let target = self.keys_target_checked(record, plan)?;
        let before = self.session.activity().screen_gen;
        let started = Instant::now();
        // The writer checks the target again, under the lock, and binds the bytes to it: a command that changed since the
        // check above is refused there, with nothing sent.
        let sent = self.session.send_keys(plan.clone(), target.record, expected_level).map_err(|e| e.to_string())?;
        self.budget.count_keys();
        match sent.record_id {
            Some(record_id) if self.settle_after_keys(record_id, before, started) => {
                self.settle_at_prompt();
                if let Some(record) = self.session.get_record(record_id) {
                    return Ok(SendKeysOutcome::Finished { record });
                }
            }
            Some(_) => {}
            // Ctrl-C cancelled the agent's line at a continuation. No command to wait for: only the prompt to return to.
            None => self.settle_at_prompt(),
        }
        Ok(SendKeysOutcome::Sent {
            bytes: sent.bytes,
            keys: plan.key_names(),
            text: plan.text.clone(),
            state: self.session.state(),
            screen_tail: self.screen_tail(SEND_TAIL_ROWS),
        })
    }
}

impl SessionTools<'_> {
    /// Waits until the top level is back at its prompt, for at most `PROMPT_SETTLE`. A finished command's D arrives before the
    /// prompt (A), which comes after the user's precmd hooks. Returns at once when the session exits. If the bound passes,
    /// the result is returned anyway; the next call is then refused as before.
    fn settle_at_prompt(&self) {
        let end = Instant::now() + PROMPT_SETTLE;
        loop {
            match self.session.state() {
                InputState::Prompt | InputState::Exited => return,
                _ if Instant::now() >= end => return,
                _ => thread::sleep(RUN_POLL),
            }
        }
    }

    /// Clears the text the user typed on the prompt line with Ctrl-C, then waits for the shell's fresh prompt, so the command
    /// is submitted to a clean line. Ok(true): text was cleared. Ok(false): there was none, and nothing was written. Err: the
    /// prompt did not come back within `PROMPT_SETTLE`, or the shell exited. The caller must not run the command then.
    fn clear_user_text(&self, expected_level: Option<u64>) -> Result<bool, String> {
        let Some(before) = self.session.clear_typed_at_prompt(expected_level).map_err(|e| e.to_string())? else {
            return Ok(false);
        };
        let end = Instant::now() + PROMPT_SETTLE;
        loop {
            let state = self.session.state();
            if state == InputState::Prompt && self.session.prompt_count() > before {
                return Ok(true);
            }
            if state == InputState::Exited || Instant::now() >= end {
                return Err(CLEAR_NO_PROMPT.into());
            }
            thread::sleep(RUN_POLL);
        }
    }

    /// The per-turn cap on `send_keys` calls that write.
    fn keys_budget(&self) -> Result<(), String> {
        self.budget.check_keys()
    }

    /// The command `send_keys` may type into now, read under one lock, and the password refusal. An interrupt-only
    /// plan (only Ctrl-C, Ctrl-D or Esc, no text) skips the password refusal but still resolves the target: it can
    /// only stop or leave the command, never type a secret into it. At the agent's continuation the target has no record
    /// (see `Core::keys_target`).
    fn keys_target_checked(&self, record: Option<u64>, plan: &KeyPlan) -> Result<SendTarget, String> {
        let id = self.session.send_keys_target(record, plan.is_ctrl_c_only()).map_err(|refusal| refusal.to_string())?;
        if !plan.is_interrupt_only() && screen_waits_for_input(&self.session.screen_snapshot().rows) {
            return Err(KEYS_PASSWORD_REFUSAL.to_string());
        }
        let command = match id {
            Some(id) => self.session.open_agent_records().into_iter().find(|r| r.id == id).map(|r| r.command).unwrap_or_default(),
            None => String::new(),
        };
        Ok(SendTarget { record: id, command })
    }

    /// Waits after keys were sent: until the screen has been quiet for `SEND_QUIET`, the command finished, the turn was
    /// cancelled, the session exited, or `SEND_WAIT` passed. `seen` is the screen generation before the write. Returns true
    /// when the command finished.
    fn settle_after_keys(&self, record_id: u64, mut seen: u64, started: Instant) -> bool {
        let mut changed_at = started;
        loop {
            let act = self.session.activity();
            let now = Instant::now();
            if act.screen_gen != seen {
                seen = act.screen_gen;
                changed_at = now;
            }
            if self.session.has_finished_record(record_id) {
                return true;
            }
            if act.state == InputState::Exited || self.cancelled() {
                return false;
            }
            if now.duration_since(changed_at) >= SEND_QUIET || now.duration_since(started) >= SEND_WAIT {
                return false;
            }
            thread::sleep(RUN_POLL);
        }
    }

    /// The last non-blank rows of the screen, at most `rows` of them.
    fn screen_tail(&self, rows: usize) -> Vec<String> {
        let mut tail: Vec<String> = self.session.screen_snapshot().rows.into_iter().filter(|r| !r.trim().is_empty()).collect();
        let keep_from = tail.len().saturating_sub(rows);
        tail.split_off(keep_from)
    }

    /// Why `run_command` cannot run now, when the shell is not live or not at an idle prompt. None when it may run.
    /// `run_command` and `run_command_precheck` both use it, so the refusals match.
    fn not_at_prompt(&self) -> Option<String> {
        // An exited shell is named first: it is not live either, and the user must start a new session, not wait.
        let state = self.session.state();
        if state == InputState::Exited {
            return Some(not_at_prompt_text(state, None, None));
        }
        if self.session.integration_status() != IntegrationStatus::Live {
            return Some("shell integration is not live, so commands cannot be run".into());
        }
        (state != InputState::Prompt).then(|| {
            // The agent's own command, when it is open: the one on top, else the innermost parked one.
            let agent = self.session.open_agent_records();
            let agent = agent.iter().find(|r| r.on_top).or(agent.last());
            not_at_prompt_text(state, self.session.foreground().as_ref(), agent)
        })
    }

    /// The early return a running command has earned now, if any (see `early_reason`). Only while the shell is Running, so
    /// a command that has not started, or is waiting for input at a prompt, is left to the wait.
    fn early_yield(&self, call_id: &str, state: InputState) -> Option<YieldReason> {
        if state != InputState::Running {
            return None;
        }
        early_reason(&self.session.yield_signals(call_id))
    }

    /// The outcome of a `run_command` whose wait ended with the command still going (or not yet started), or that returned
    /// early for `reason`. `record_id` and `state` come from the same lock read as the poll that ended the wait.
    fn yielded(&self, call_id: &str, state: InputState, record_id: Option<u64>, waited: Duration, reason: YieldReason) -> RunOutcome {
        let mut tail: Vec<String> = self.session.screen_snapshot().rows.into_iter().filter(|r| !r.trim().is_empty()).collect();
        let keep_from = tail.len().saturating_sub(SCREEN_TAIL_ROWS);
        let screen_tail = tail.split_off(keep_from);
        let foreground = self.session.foreground();
        let hint = match reason {
            YieldReason::Timeout => running_hint(record_id),
            YieldReason::RemoteShell => remote_shell_hint(foreground.as_ref().map_or("the command", |fg| fg.command.as_str())),
            YieldReason::NeedsUser => needs_user_hint(record_id),
        };
        RunOutcome::Running {
            reason,
            record_id,
            call_id: call_id.to_string(),
            state,
            foreground,
            waited_ms: u64::try_from(waited.as_millis()).unwrap_or(u64::MAX),
            screen_tail,
            hint,
        }
    }

    /// The wait itself. An idle prompt or an exited session returns at once. Otherwise the first of these ends it:
    /// the turn is cancelled, the session exits, a command finishes, the screen changes (unless `ignore_updates`, and
    /// then after its quiet period), or the time runs out. A command finishes the wait when it is the keyed one: the
    /// one `record` names, else the only agent command open at the start. Without a key, a command finishes it when the
    /// shell is back at its prompt with a newer record.
    fn wait_for(&self, seconds: u64, ignore_updates: bool, record: Option<u64>, started: Instant) -> WaitView {
        let deadline = started + Duration::from_secs(seconds);
        let start = self.session.activity();
        let key = record.or_else(|| {
            let open = self.session.open_agent_records();
            (open.len() == 1).then(|| open[0].id)
        });
        let (reason, finished) = match (key, start.state) {
            (Some(id), _) if self.session.has_finished_record(id) => (WaitReason::CommandFinished, Some(id)),
            (None, InputState::Prompt) => (WaitReason::Idle, None),
            (_, InputState::Exited) => (WaitReason::SessionExited, None),
            _ => {
                // The first and the latest time the screen was seen to change, since the wait began.
                let mut changed: Option<(Instant, Instant)> = None;
                let mut seen_gen = start.screen_gen;
                loop {
                    let now = Instant::now();
                    let act = self.session.activity();
                    if self.cancelled() {
                        break (WaitReason::Cancelled, None);
                    }
                    if act.state == InputState::Exited {
                        break (WaitReason::SessionExited, None);
                    }
                    let finished_key = match key {
                        Some(id) => self.session.has_finished_record(id).then_some(id),
                        None => (act.last_record_id > start.last_record_id && act.state == InputState::Prompt)
                            .then_some(act.last_record_id),
                    };
                    if let Some(id) = finished_key {
                        break (WaitReason::CommandFinished, Some(id));
                    }
                    if act.screen_gen != seen_gen {
                        seen_gen = act.screen_gen;
                        changed = Some(match changed {
                            Some((first, _)) => (first, now),
                            None => (now, now),
                        });
                    }
                    let settled = changed.is_some_and(|(first, last)| {
                        now.duration_since(last) >= WAIT_QUIET || now.duration_since(first) >= WAIT_BURST
                    });
                    if !ignore_updates && settled {
                        break (WaitReason::ScreenChanged, None);
                    }
                    if now >= deadline {
                        // A change seen before the deadline is reported, not lost to the timeout.
                        let reason = if !ignore_updates && changed.is_some() {
                            WaitReason::ScreenChanged
                        } else {
                            WaitReason::Timeout
                        };
                        break (reason, None);
                    }
                    thread::sleep(RUN_POLL);
                }
            }
        };
        if reason == WaitReason::CommandFinished {
            // A keyed command can finish while its shell is still drawing the prompt: settle, so the next run is not refused.
            self.settle_at_prompt();
        }
        let screen = self.get_screen();
        WaitView {
            reason,
            waited_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            state: screen.state,
            screen,
            record: finished.and_then(|id| self.session.get_record(id)),
        }
    }
}

/// The next step for a `run_command` that is still going (`RunOutcome::Running`). With an id the agent can wait for it; before
/// the shell has started the command there is no id yet.
pub fn running_hint(record_id: Option<u64>) -> String {
    match record_id {
        Some(id) => format!(
            "Still running. Call wait with id {id} to wait for it to finish, or get_screen with lines to read more of its output. \
             run_command is unavailable until it ends. {SCREEN_TAIL_NOTE}"
        ),
        None => format!(
            "The shell has not started the command yet. Call wait to wait for it, or get_screen to see the screen. \
             run_command is unavailable until the command ends. {SCREEN_TAIL_NOTE}"
        ),
    }
}

/// What the model is told about `screen_tail` on a timed-out `run_command`: the rows are the screen, not this command's output.
const SCREEN_TAIL_NOTE: &str = "screen_tail is the last visible screen rows: they may include output of earlier commands, not only this one.";

/// What the model is told to wait for, when a foreground program has no shell integration and there is nothing to integrate.
pub const WAIT_HINT: &str = "Wait for it to end (wait), or ask the user to stop it.";

/// The next step for a foreground program without shell integration: request_integration when it is a login the app can
/// integrate (see `foreground::integration_offered`), else wait for it. Used by every model-facing note about it.
pub fn foreground_next_step(fg: &Foreground) -> &'static str {
    if foreground::integration_offered(fg) { INTEGRATE_HINT } else { WAIT_HINT }
}

/// The next step when a command opened a shell that has no shell integration (`YieldReason::RemoteShell`). It names the
/// command, and never suggests typing into the shell.
pub fn remote_shell_hint(command: &str) -> String {
    format!(
        "`{command}` opened a shell that has no shell integration, so commands cannot run in it yet. Call request_integration \
         (the user is asked first), or read it with get_screen. Do not type commands into it."
    )
}

/// The next step when the shell waits for a password or other input (`YieldReason::NeedsUser`). The agent must not answer
/// it, and waits for the command after the user has.
pub fn needs_user_hint(record_id: Option<u64>) -> String {
    let then = match record_id {
        Some(id) => format!("wait with id {id} until it ends"),
        None => "wait until it ends".to_string(),
    };
    format!("The shell is waiting for a password or other input. Do not type it. Ask the user to handle it, then {then}.")
}

/// Why `run_command` may return before its wait ends, from the signals of the call's record (see `YieldSignals`). Pure.
///
/// A password-like prompt on the last row, quiet for `NEEDS_USER_QUIET`, is `NeedsUser`. A login command (ssh with no
/// remote command, su, a bare shell, a container shell) whose shell has turned on bracketed paste, with output since its
/// start and the screen quiet for `REMOTE_SHELL_QUIET`, is `RemoteShell`. Nothing else returns early. The record must be on
/// top: a parked command under a nested shell is left to the wait.
pub fn early_reason(sig: &YieldSignals) -> Option<YieldReason> {
    if !sig.on_top {
        return None;
    }
    if sig.quiet_for >= NEEDS_USER_QUIET && sig.last_row.as_deref().is_some_and(prompt_row_waits_for_input) {
        return Some(YieldReason::NeedsUser);
    }
    let remote_shell = sig.login && sig.bracketed_paste && sig.output_since_start && sig.quiet_for >= REMOTE_SHELL_QUIET;
    remote_shell.then_some(YieldReason::RemoteShell)
}

/// How long a command has been running, for the notes and refusals: seconds, then minutes, then hours.
pub fn age_text(age: Duration) -> String {
    let secs = age.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", secs / 3600)
    }
}

/// The running time for a result that reports on a command still running: one sentence per open command the agent started,
/// and the foreground program's time when no command of the agent's is on top. None when nothing is running. It is read when
/// the result is made, so each call sees the time as it is then (it is not in the system text, which must not change).
pub fn running_note(open: &[OpenAgentRecord], foreground_age: Option<Duration>) -> Option<String> {
    let mut parts: Vec<String> =
        open.iter().map(|rec| format!("Your command id {} has been running for {}.", rec.id, age_text(rec.age))).collect();
    if !open.iter().any(|rec| rec.on_top)
        && let Some(age) = foreground_age
    {
        parts.push(format!("The foreground program has been running for {}.", age_text(age)));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Adds `text` to a result's `note`, after the note it already has.
fn add_note(value: &mut Value, text: &str) {
    let note = match value["note"].as_str() {
        Some(prev) => format!("{prev} {text}"),
        None => text.to_string(),
    };
    value["note"] = json!(note);
}

/// Whether a `run_command` outcome is a record that ended without its end marker because the shell exited (`state` is the
/// shell's state after the call). Only a finished record can be incomplete this way.
pub fn exited_during_run(outcome: &RunOutcome, state: Option<InputState>) -> bool {
    matches!(outcome, RunOutcome::Finished { record } if record.status == RecordStatus::Incomplete)
        && state == Some(InputState::Exited)
}

/// The refusal for a `run_command` when the shell is not at an idle prompt. The text starts with the plain refusal
/// either way. When the agent's own command is open, the text names its id and says to wait for it. While a command runs
/// and the hint names a program, it says what runs and what the agent can do: read the screen, wait, and ask the user to
/// leave a program without shell integration.
pub fn not_at_prompt_text(state: InputState, foreground: Option<&Foreground>, agent: Option<&OpenAgentRecord>) -> String {
    if state == InputState::Exited {
        return format!("cannot run a command now: {SHELL_EXITED_TEXT}");
    }
    if state == InputState::Unresponsive {
        return UNRESPONSIVE_REFUSAL.to_string();
    }
    let mut text = format!("cannot run a command now: the session is {state:?}, not at an idle prompt");
    if let Some(rec) = agent {
        text.push_str(&format!(
            ". Your command id {id} `{cmd}` is still running ({age}). Wait for it (wait with id {id}), then run the command again.",
            id = rec.id,
            cmd = rec.command,
            age = age_text(rec.age),
        ));
    }
    let Some(fg) = foreground.filter(|_| state == InputState::Running) else {
        return text;
    };
    match fg.kind {
        // The agent's own ordinary command is named above; it is not named twice.
        ForegroundKind::Other if agent.is_some_and(|rec| rec.on_top) => text,
        ForegroundKind::Other => format!(
            "{text}. The command `{}` is still running in the shell. Wait for it to finish (wait), then run the command again.",
            fg.command
        ),
        // A login the app can integrate: the next step is request_integration.
        _ if foreground::integration_offered(fg) => format!(
            "{text}. The foreground program is `{}`: {}, without shell integration, so commands cannot run in it. \
             Read it with get_screen and wait for it to end. Ask the user to leave it, so commands can run again. {INTEGRATE_HINT}",
            fg.command,
            fg.kind.describe()
        ),
        // A remote command or a script: there is no shell to integrate. Wait for it, or stop it if it is the agent's own.
        _ => format!(
            "{text}. The foreground program is `{}`: {}, without shell integration, so commands cannot run in it. \
             Read it with get_screen and wait for it to end (wait), or ask the user to stop it.",
            fg.command,
            fg.kind.describe()
        ),
    }
}

/// The text for a refused `request_integration`: the refusal and what the agent should do next.
pub fn integration_refusal_text(reason: &InjectRefusal) -> String {
    let next = match reason {
        InjectRefusal::NotRunning => {
            "Nothing is running in the shell: ask the user to open the remote shell (for example with ssh), then call request_integration again."
        }
        InjectRefusal::AltScreen => "Ask the user to close the full-screen program, then call request_integration again.",
        InjectRefusal::NoShellProgram => {
            "Only a shell, ssh, su or a container exec can be integrated. Work from get_screen and ask the user."
        }
        InjectRefusal::TooDeep => "Ask the user to leave the nested shell first.",
        InjectRefusal::Busy => "Another integration is in progress: wait a moment, then call request_integration again.",
    };
    format!("cannot integrate the shell now: {reason}. {next}")
}

/// What the model reads for a `request_integration` outcome. An integrated shell gives its text. Every other outcome is an
/// error that says what to do next.
pub fn integration_result(outcome: &IntegrateOutcome) -> Result<Value, String> {
    match outcome {
        IntegrateOutcome::Integrated { label, sh, user, host, .. } => {
            let who = match (user, host) {
                (Some(user), Some(host)) => format!(" as {user}@{host}"),
                _ => String::new(),
            };
            Ok(Value::String(format!("Integrated {label} ({sh}{who}). You can now use run_command in this shell.")))
        }
        IntegrateOutcome::UnsupportedShell => Err(
            "This nested or remote shell is not supported: integration needs zsh, bash 4.4+ or PowerShell 5.1+; stay read-only: use get_screen and ask the user.".into(),
        ),
        IntegrateOutcome::Timeout => Err(
            "integration timed out: the shell did not answer the handshake. Ask the user to check that the shell is at its \
             prompt (not at a password or other prompt), then call request_integration again."
                .into(),
        ),
        IntegrateOutcome::Failed { hint } => Err(format!(
            "integration did not complete: {hint}. Ask the user to check that the shell is at its prompt, then call \
             request_integration again."
        )),
        IntegrateOutcome::Refused { reason } => Err(integration_refusal_text(reason)),
    }
}

/// The JSON schemas of every tool, in the form a model's tool-use API expects.
pub fn schemas() -> Vec<ToolSchema> {
    vec![
        ToolSchema {
            name: "list_terminals",
            description: "List the terminals this chat may use, oldest first: id, title, state, cwd, location (the nested shell on top, if any) and default. Pass an id as terminal to the other terminal tools. Empty when no terminal is assigned to this chat.",
            parameters: json!({"type": "object", "properties": {}}),
        },
        ToolSchema {
            name: "list_commands",
            description: "List the most recent finished commands in the session, oldest first.",
            parameters: json!({
                "type": "object",
                "properties": {"n": {"type": "integer", "minimum": 0, "default": DEFAULT_LIST}, "terminal": terminal_arg()},
            }),
        },
        ToolSchema {
            name: "get_command",
            description: "Get one finished command: its command line, exit code, cwd, and a page of its rendered output. Use offset and limit to page; truncated is true when output continues.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": {"type": "integer", "minimum": 1},
                    "offset": {"type": "integer", "minimum": 0, "default": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIMIT},
                    "terminal": terminal_arg(),
                },
                "required": ["id"],
            }),
        },
        ToolSchema {
            name: "get_screen",
            description: "Get the visible screen: rows, cursor, whether the alternate screen is active, and the observer and shell-integration status. With lines, get the last N lines instead, including output that scrolled off the top (soft-wrapped rows joined, up to 12 KB). The alternate screen has no history, so it returns the visible rows and no_history.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "lines": {"type": "integer", "minimum": 1, "maximum": MAX_SCREEN_LINES, "description": "How many of the last logical lines to return."},
                    "terminal": terminal_arg(),
                },
            }),
        },
        ToolSchema {
            name: "get_cwd",
            description: "Get the shell's current host and directory, or null if not known yet.",
            parameters: json!({"type": "object", "properties": {"terminal": terminal_arg()}}),
        },
        ToolSchema {
            name: "wait",
            description: "Wait for the shell instead of polling get_screen. Use it after run_command comes back with the command still running. Pass id (the record_id that run_command gave) to wait for that command: it returns with its record when the command finishes. Returns at once when a command finishes (with its record), and early when the screen changes unless ignore_updates is true; set ignore_updates when only the end of the command matters. Also returns on timeout, and at once when the shell is idle.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "seconds": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT_SECONDS, "default": DEFAULT_WAIT_SECONDS},
                    "ignore_updates": {"type": "boolean", "default": false},
                    "id": {"type": "integer", "minimum": 1, "description": "The record_id of a command to wait for."},
                    "terminal": terminal_arg(),
                },
            }),
        },
        ToolSchema {
            name: "run_command",
            description: "Run a command in the shell on top: the user's own shell, or a shell the user opened inside another program (such as ssh) that the app integrated. Only works at an idle prompt with shell integration live. Waits up to wait_seconds (default 5, max 120) for the command to finish. If it is still running then, the result gives its record_id and the command keeps running: use wait with that id, or get_screen with lines, until it ends. run_command is unavailable until it ends. On a timeout, screen_tail is the last visible screen rows: they may include output of earlier commands, not only this one. The result can also come back early with reason remote_shell (the command opened a shell without shell integration, such as ssh with no remote command) or needs_user (the screen shows a password or other prompt). The user approves each call unless a saved rule or auto-approve allows it.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "minLength": 1},
                    "summary": {"type": "string", "minLength": 1, "maxLength": 120, "description": "A caption of at most 10 words describing what the command does, for the user; not a repeat of the command."},
                    "wait_seconds": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT_SECONDS, "default": DEFAULT_RUN_WAIT_SECONDS},
                    "terminal": terminal_arg(),
                },
                "required": ["command", "summary"],
            }),
        },
        ToolSchema {
            name: "request_integration",
            description: "Ask the user to integrate the shell in the foreground (ssh, a nested shell, su, or a container exec) so that run_command works there. Use it when get_screen shows such a shell without shell integration. The user confirms it in a dialog, unless the user chose to let the app do it. It is refused while the shell waits for a password. After it succeeds, run_command runs commands in that shell, under the approval rules of that shell.",
            parameters: json!({"type": "object", "properties": {"terminal": terminal_arg()}}),
        },
        ToolSchema {
            name: "send_keys",
            description: "Type into a command you started that is still running, to answer its prompt, drive a pager, an editor \
                 or a REPL, or interrupt it (Ctrl-C). Only for a command run_command gave a record_id for, while it has not \
                 finished: never to start a command (at an idle prompt, use run_command). The one exception: when run_command \
                 returned not_run with reason waiting_for_input, the shell is waiting for the rest of your unclosed line, and \
                 send_keys with keys [\"Ctrl-C\"] and no id cancels it (nothing else is accepted there). Never type a password or other secret: \
                 when the program asks for one the call is refused, and the user types it. text is typed literally, up to 4096 \
                 bytes, with no control characters (use keys for Enter, Tab or Esc). keys are named keys sent in order: Enter, \
                 Tab, Esc, Backspace, Delete, Space, Up, Down, Left, Right, Home, End, PageUp, PageDown, or Ctrl-A to Ctrl-Z, up \
                 to 64 per call. Ordinary characters such as y, n or q go in text, never in keys; keys accepts only these \
                 named keys, and key names are never wrapped in angle brackets (`<Enter>` or `<y>` is not a key). The text is \
                 sent first, then the keys. The result shows the screen after the keys, or the \
                 finished command. The user approves the first call for each command, and a shell the app did not integrate \
                 asks for every Enter.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "Literal text to type. Ordinary characters such as y, n or q go here. No control characters."},
                    "keys": {"type": "array", "items": {"type": "string"}, "description": "Named keys, in order (Enter, Tab, Ctrl-C, ...). No ordinary characters or angle brackets."},
                    "id": {"type": "integer", "minimum": 1, "description": "The record_id of the command, if you want to be sure it is the one running."},
                    "summary": {"type": "string", "minLength": 1, "maxLength": 120, "description": "A caption of at most 10 words describing what the command does, for the user; not a repeat of the command."},
                    "terminal": terminal_arg(),
                },
            }),
        },
    ]
}

/// The optional `terminal` argument of the terminal tools (see core/terminals). Its text is fixed, so the schemas do not change
/// between turns.
fn terminal_arg() -> Value {
    json!({"type": "string", "description": "Terminal id from list_terminals. Default: the chat's first terminal."})
}

/// True when the last non-blank row of a screen looks like a password or passphrase prompt. Case-insensitive.
pub fn screen_waits_for_input(rows: &[String]) -> bool {
    rows.iter().rev().find(|r| !r.trim().is_empty()).is_some_and(|row| prompt_row_waits_for_input(row))
}

/// True when one row (the last non-blank row of the screen) is a prompt that wants the user's answer: a password, a
/// passphrase, an ssh host-key question, a verification or one-time code, a passcode (Duo). Each pattern ends at the colon
/// of the prompt, so a shell line that merely mentions one does not match. Case-insensitive.
pub fn prompt_row_waits_for_input(row: &str) -> bool {
    static PROMPT: OnceLock<Regex> = OnceLock::new();
    let prompt = PROMPT.get_or_init(|| {
        Regex::new(
            r"(?i)password.*:\s*$|\[sudo\] password|passphrase|\(yes/no|verification code.*:\s*$|passcode.*:\s*$|\botp\b.*:\s*$|one-time code.*:\s*$",
        )
        .expect("the prompt pattern compiles")
    });
    prompt.is_match(row.trim_end())
}

fn to_json<T: Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn usize_arg(args: &Value, key: &str, default: usize) -> Result<usize, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_u64().map(|n| n as usize).ok_or_else(|| format!("argument `{key}` must be a non-negative integer")),
    }
}

fn u64_arg(args: &Value, key: &str) -> Result<u64, String> {
    args.get(key).and_then(Value::as_u64).ok_or_else(|| format!("argument `{key}` must be a non-negative integer"))
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("argument `{key}` must be a string"))
}

fn bool_arg(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_bool().ok_or_else(|| format!("argument `{key}` must be true or false")),
    }
}

/// The `seconds` argument of `wait`, clamped to 1..=MAX_WAIT_SECONDS. A missing or non-integer value is the default.
/// The note says what was clamped, so the model learns how long it actually waited.
fn wait_seconds_arg(args: &Value) -> (u64, Option<String>) {
    seconds_arg(args, "seconds", DEFAULT_WAIT_SECONDS)
}

/// A seconds argument named `key`, clamped to 1..=MAX_WAIT_SECONDS. Missing or non-integer is `default`. The note names the
/// argument and what it was clamped to.
fn seconds_arg(args: &Value, key: &str, default: u64) -> (u64, Option<String>) {
    let requested = args.get(key).and_then(|v| v.as_i64().map(i128::from).or_else(|| v.as_u64().map(i128::from)));
    let Some(requested) = requested else {
        return (default, None);
    };
    let clamped = requested.clamp(1, i128::from(MAX_WAIT_SECONDS));
    let note = (clamped != requested)
        .then(|| format!("{key} {requested} is outside 1 to {MAX_WAIT_SECONDS}; waited {clamped} s instead"));
    (clamped as u64, note)
}

/// The `lines` argument of `get_screen`: None when absent (the visible screen, as before). Otherwise clamped to
/// 1..=MAX_SCREEN_LINES, with a note when it was. A non-integer is an error.
fn lines_arg(args: &Value) -> Result<Option<(usize, Option<String>)>, String> {
    let requested = match args.get("lines") {
        None | Some(Value::Null) => return Ok(None),
        Some(v) => v.as_i64().map(i128::from).or_else(|| v.as_u64().map(i128::from)),
    };
    let requested = requested.ok_or_else(|| "argument `lines` must be an integer".to_string())?;
    let clamped = requested.clamp(1, MAX_SCREEN_LINES as i128);
    let note = (clamped != requested)
        .then(|| format!("lines {requested} is outside 1 to {MAX_SCREEN_LINES}; showing {clamped} lines instead"));
    Ok(Some((clamped as usize, note)))
}

/// An optional non-negative integer argument: None when absent or null.
fn opt_u64_arg(args: &Value, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| format!("argument `{key}` must be a non-negative integer")),
    }
}

/// Largest index <= `i` that is a character boundary of `s`.
fn char_floor(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_seconds_are_clamped_and_the_clamp_is_noted() {
        assert_eq!(wait_seconds_arg(&json!({"seconds": 5})), (5, None));
        assert_eq!(wait_seconds_arg(&json!({"seconds": 120})), (120, None));
        assert_eq!(wait_seconds_arg(&json!({})), (DEFAULT_WAIT_SECONDS, None));
        assert_eq!(wait_seconds_arg(&json!({"seconds": "5"})), (DEFAULT_WAIT_SECONDS, None), "a string is not an integer");
        assert_eq!(wait_seconds_arg(&json!({"seconds": 2.5})), (DEFAULT_WAIT_SECONDS, None), "a fraction is not an integer");

        let (high, note) = wait_seconds_arg(&json!({"seconds": 500}));
        assert_eq!(high, MAX_WAIT_SECONDS);
        assert!(note.is_some_and(|n| n.contains("500")));
        let (huge, note) = wait_seconds_arg(&json!({"seconds": u64::MAX}));
        assert_eq!(huge, MAX_WAIT_SECONDS);
        assert!(note.is_some());
        let (zero, note) = wait_seconds_arg(&json!({"seconds": 0}));
        assert_eq!(zero, 1);
        assert!(note.is_some());
        let (negative, _) = wait_seconds_arg(&json!({"seconds": -4}));
        assert_eq!(negative, 1);
    }

    fn hint(kind: ForegroundKind, command: &str) -> Foreground {
        Foreground { kind, command: command.to_string() }
    }

    /// Without a hint, or outside Running, the refusal is the plain one, as it was before the hint existed.
    #[test]
    fn the_refusal_is_the_plain_text_without_a_running_hint() {
        let plain = "cannot run a command now: the session is Running, not at an idle prompt";
        assert_eq!(not_at_prompt_text(InputState::Running, None, None), plain);
        let ssh = hint(ForegroundKind::Ssh, "ssh ubuntu@lidia");
        assert_eq!(not_at_prompt_text(InputState::Alt, Some(&ssh), None), "cannot run a command now: the session is Alt, not at an idle prompt");
        assert_eq!(not_at_prompt_text(InputState::Submitted, Some(&ssh), None), "cannot run a command now: the session is Submitted, not at an idle prompt");
    }

    /// A program without integration: the text names it, says why commands cannot run, and says what the agent can do.
    /// The original wording is the prefix.
    #[test]
    fn the_refusal_names_a_program_without_integration_and_what_to_do() {
        let ssh = hint(ForegroundKind::Ssh, "ssh ubuntu@lidia");
        let text = not_at_prompt_text(InputState::Running, Some(&ssh), None);
        assert!(
            text.starts_with("cannot run a command now: the session is Running, not at an idle prompt"),
            "the original prefix is kept: {text}"
        );
        assert!(text.contains("`ssh ubuntu@lidia`"), "{text}");
        assert!(text.contains("a shell on another machine, without shell integration"), "{text}");
        assert!(text.contains("get_screen") && text.contains("wait"), "{text}");
        assert!(text.contains("Ask the user to leave it"), "{text}");
    }

    /// Any other command: it is still running, and the agent should wait for it.
    #[test]
    fn the_refusal_for_an_ordinary_running_command_says_it_is_still_running() {
        let sleep = hint(ForegroundKind::Other, "sleep 30");
        let text = not_at_prompt_text(InputState::Running, Some(&sleep), None);
        assert!(text.starts_with("cannot run a command now: the session is Running, not at an idle prompt"), "{text}");
        assert!(text.contains("`sleep 30` is still running"), "{text}");
        assert!(!text.contains("without shell integration"), "{text}");
    }

    /// The screen carries the hint only when there is one: the key is left out otherwise.
    #[test]
    fn the_screen_wire_has_the_foreground_only_when_present() {
        let screen = |foreground: Option<Foreground>| ScreenView {
            rows: vec!["ubuntu@lidia:~$".into()],
            cursor: (0, 0),
            alternate_screen: false,
            size: (24, 80),
            state: InputState::Running,
            observer_status: ObserverStatus::Ok,
            integration_status: IntegrationStatus::Live,
            foreground,
            location: None,
            history: None,
        };
        let without = serde_json::to_value(screen(None)).unwrap();
        assert!(without.get("foreground").is_none(), "{without}");
        let with = serde_json::to_value(screen(Some(hint(ForegroundKind::Ssh, "ssh ubuntu@lidia")))).unwrap();
        assert_eq!(with["foreground"], json!({"kind": "ssh", "command": "ssh ubuntu@lidia"}));
    }

    #[test]
    fn ignore_updates_must_be_a_boolean_and_defaults_to_false() {
        assert_eq!(bool_arg(&json!({}), "ignore_updates", false), Ok(false));
        assert_eq!(bool_arg(&json!({"ignore_updates": true}), "ignore_updates", false), Ok(true));
        assert!(bool_arg(&json!({"ignore_updates": "yes"}), "ignore_updates", false).is_err());
    }

    /// An Unresponsive nested shell refuses with its own text, which says what the agent can do instead.
    #[test]
    fn the_refusal_for_an_unresponsive_shell_says_so_and_what_to_do() {
        let text = not_at_prompt_text(InputState::Unresponsive, None, None);
        assert_eq!(text, UNRESPONSIVE_REFUSAL);
        assert!(text.starts_with("cannot run a command now: the shell is not answering"), "{text}");
        assert!(text.contains("it may be busy, or the connection dropped") && text.contains("use get_screen, or ask the user"), "{text}");
    }

    /// Only the last non-blank row is looked at, and only password-like prompts match. Case does not matter.
    #[test]
    fn a_password_prompt_on_the_last_row_is_detected() {
        let rows = |items: &[&str]| items.iter().map(|r| r.to_string()).collect::<Vec<String>>();
        assert!(screen_waits_for_input(&rows(&["ubuntu@lidia:~$ sudo ls", "[sudo] password for ubuntu:"])));
        assert!(screen_waits_for_input(&rows(&["Password: "])));
        assert!(screen_waits_for_input(&rows(&["ubuntu@lidia's PASSWORD:  ", "", ""])), "blank rows after it are skipped");
        assert!(screen_waits_for_input(&rows(&["Enter passphrase for key '/home/u/.ssh/id':"])));
        assert!(!screen_waits_for_input(&rows(&["Password: ", "ubuntu@lidia:~$"])), "the prompt is not the last row");
        assert!(!screen_waits_for_input(&rows(&["ubuntu@lidia:~$ echo password"])), "a shell prompt is not a password prompt");
        assert!(!screen_waits_for_input(&rows(&["ls", "ubuntu@lidia:~$"])));
        assert!(!screen_waits_for_input(&[]));
    }

    /// The host-key question, verification and one-time codes, and Duo's passcode prompt are prompts too. Shell lines that
    /// only mention the words do not match.
    #[test]
    fn host_key_otp_and_duo_prompts_are_detected() {
        let last = |row: &str| prompt_row_waits_for_input(row);
        assert!(last("Are you sure you want to continue connecting (yes/no/[fingerprint])? "));
        assert!(last("Are you sure you want to continue connecting (yes/no)?"));
        assert!(last("Verification code: "));
        assert!(last("Enter verification code:"));
        assert!(last("verification code: "), "case does not matter");
        assert!(last("Passcode or option (1-2): "));
        assert!(last("Enter a passcode or select one of the following options:"));
        assert!(last("OTP: "));
        assert!(last("Enter OTP:"));
        assert!(last("One-time code: "));
        assert!(last("Password: "), "the existing ones still match");

        assert!(!last("ubuntu@lidia:~$ echo passcode"), "a shell line is not a prompt");
        assert!(!last("ubuntu@lidia:~$ verification code"), "the code is not asked for on this row");
        assert!(!last("otp"), "a bare word is not a prompt: it needs the colon");
        assert!(!last("Connection closed by 127.0.0.1"));
        assert!(!last("ubuntu@lidia:~$ "));
    }

    fn signals(on_top: bool, login: bool, paste: bool, output: bool, quiet_ms: u64, row: Option<&str>) -> YieldSignals {
        YieldSignals {
            on_top,
            login,
            bracketed_paste: paste,
            output_since_start: output,
            quiet_for: Duration::from_millis(quiet_ms),
            last_row: row.map(str::to_string),
        }
    }

    /// The early return: a login with bracketed paste on, output since the start and 500 ms of quiet is `RemoteShell`. Each
    /// missing condition, a short quiet time, and a parked record leave it to the wait.
    #[test]
    fn a_remote_shell_returns_early_only_when_every_condition_holds() {
        let ready = |quiet| signals(true, true, true, true, quiet, Some("ubuntu@lidia:~$"));
        assert_eq!(early_reason(&ready(500)), Some(YieldReason::RemoteShell));
        assert_eq!(early_reason(&ready(4000)), Some(YieldReason::RemoteShell));
        assert_eq!(early_reason(&ready(499)), None, "the screen must be quiet for the full 500 ms");
        assert_eq!(early_reason(&signals(true, false, true, true, 900, Some("$ ls"))), None, "not a login");
        assert_eq!(early_reason(&signals(true, true, false, true, 900, Some("$"))), None, "bracketed paste is off (bash 4.4)");
        assert_eq!(early_reason(&signals(true, true, true, false, 900, Some("$"))), None, "no output since the start");
        assert_eq!(early_reason(&signals(false, true, true, true, 900, Some("$"))), None, "parked under a nested shell");
    }

    /// The password prompt returns early after 300 ms of quiet, whatever the command is. Quiet less than that does not.
    #[test]
    fn a_password_prompt_returns_early_after_its_quiet_time() {
        let prompt = |quiet| signals(true, false, false, true, quiet, Some("Password: "));
        assert_eq!(early_reason(&prompt(300)), Some(YieldReason::NeedsUser));
        assert_eq!(early_reason(&prompt(299)), None);
        assert_eq!(early_reason(&signals(true, false, false, true, 900, Some("ls -la"))), None, "not a prompt");
        assert_eq!(early_reason(&signals(false, false, false, true, 900, Some("Password: "))), None, "parked: left to the wait");
        assert_eq!(early_reason(&signals(true, false, false, true, 900, None)), None, "a blank screen has no prompt");
    }

    /// When the screen has never changed (`Duration::MAX`), it is quiet. A prompt then returns, and so does a remote shell.
    #[test]
    fn a_screen_that_never_changed_counts_as_quiet() {
        let never = YieldSignals {
            on_top: true,
            login: true,
            bracketed_paste: true,
            output_since_start: true,
            quiet_for: Duration::MAX,
            last_row: Some("Password: ".into()),
        };
        assert_eq!(early_reason(&never), Some(YieldReason::NeedsUser));
    }

    /// Both hints name the reason and the next step, and never suggest typing a command.
    #[test]
    fn the_remote_shell_and_needs_user_hints_say_what_to_do() {
        let hint = remote_shell_hint("ssh ubuntu@lidia");
        assert_eq!(
            hint,
            "`ssh ubuntu@lidia` opened a shell that has no shell integration, so commands cannot run in it yet. Call \
             request_integration (the user is asked first), or read it with get_screen. Do not type commands into it."
        );
        let prompt = needs_user_hint(Some(7));
        assert!(prompt.contains("Do not type it") && prompt.contains("Ask the user to handle it, then wait with id 7"), "{prompt}");
        assert!(needs_user_hint(None).contains("then wait until it ends"));
        for text in [&hint, &prompt] {
            assert!(!text.contains("send_keys"), "{text}");
        }
    }

    #[test]
    fn the_yield_reasons_are_snake_case_on_the_wire() {
        for (reason, code) in [
            (YieldReason::Timeout, "timeout"),
            (YieldReason::RemoteShell, "remote_shell"),
            (YieldReason::NeedsUser, "needs_user"),
        ] {
            assert_eq!(serde_json::to_value(reason).unwrap(), code);
        }
    }

    /// The top level of a nested shell is its label and Hello fields; the local shell has none.
    #[test]
    fn a_top_level_is_nested_only_with_a_location() {
        assert!(!TopLevel::default().is_nested());
        let remote = TopLevel { key: 1, location: Some("ssh h".into()), ..TopLevel::default() };
        assert!(remote.is_nested());
    }

    #[test]
    fn the_refusal_for_integration_names_the_reason_and_the_next_step() {
        let text = integration_refusal_text(&InjectRefusal::NotRunning);
        assert!(text.starts_with("cannot integrate the shell now: no command is running in this shell"), "{text}");
        assert!(text.contains("call request_integration again"), "{text}");
        for reason in [InjectRefusal::AltScreen, InjectRefusal::NoShellProgram, InjectRefusal::TooDeep, InjectRefusal::Busy] {
            let text = integration_refusal_text(&reason);
            assert!(text.starts_with("cannot integrate the shell now: "), "{text}");
            assert!(text.len() > 60, "a next step is given: {text}");
        }
    }

    #[test]
    fn integration_results_say_what_to_do_next() {
        let ok = integration_result(&IntegrateOutcome::Integrated {
            key: 1,
            label: "ssh ubuntu@lidia".into(),
            sh: "zsh".into(),
            user: None,
            host: None,
        });
        assert_eq!(ok, Ok(json!("Integrated ssh ubuntu@lidia (zsh). You can now use run_command in this shell.")));
        let unsupported = integration_result(&IntegrateOutcome::UnsupportedShell).unwrap_err();
        assert!(unsupported.contains("not supported") && unsupported.contains("stay read-only"), "{unsupported}");
        let timeout = integration_result(&IntegrateOutcome::Timeout).unwrap_err();
        assert!(timeout.contains("timed out") && timeout.contains("at its prompt"), "{timeout}");
        let failed = integration_result(&IntegrateOutcome::Failed { hint: "watt: Unsupported shell (promptvars off)".into() })
            .unwrap_err();
        assert!(failed.starts_with("integration did not complete: watt: Unsupported shell (promptvars off)."), "{failed}");
        let refused = integration_result(&IntegrateOutcome::Refused { reason: InjectRefusal::Busy }).unwrap_err();
        assert!(refused.starts_with("cannot integrate the shell now: another shell integration"), "{refused}");
    }

    #[test]
    fn request_integration_is_offered_with_only_the_terminal_argument() {
        let schema = schemas().into_iter().find(|s| s.name == "request_integration").expect("offered");
        assert_eq!(schema.parameters["properties"], json!({"terminal": terminal_arg()}));
        assert!(schema.description.contains("dialog"), "{}", schema.description);
    }

    /// A shell or program without integration in the foreground ends the refusal with the next step. Other programs do not.
    #[test]
    fn the_refusal_offers_request_integration_only_for_a_shell_that_can_be_integrated() {
        let ssh = hint(ForegroundKind::Ssh, "ssh ubuntu@lidia");
        assert!(not_at_prompt_text(InputState::Running, Some(&ssh), None).ends_with(INTEGRATE_HINT));
        let sleep = hint(ForegroundKind::Other, "sleep 30");
        assert!(!not_at_prompt_text(InputState::Running, Some(&sleep), None).contains("request_integration"));
    }

    /// A remote command (`ssh host make`) is not a login: the refusal says to wait for it, and does not offer request_integration.
    #[test]
    fn a_remote_command_refusal_waits_for_it_instead_of_offering_integration() {
        let make = hint(ForegroundKind::Ssh, "ssh host make");
        let text = not_at_prompt_text(InputState::Running, Some(&make), None);
        assert!(!text.contains("request_integration"), "{text}");
        assert!(text.contains("wait for it to end (wait)"), "{text}");
    }

    /// The send_keys caps and the schema: the per-turn count is its own constant, and the schema has no `bytes`.
    #[test]
    fn send_keys_has_its_own_turn_limit_and_a_text_and_keys_schema() {
        assert_eq!(SEND_KEYS_PER_TURN, 60);
        let schema = schemas().into_iter().find(|s| s.name == "send_keys").expect("offered");
        assert!(schema.parameters["properties"]["text"].is_object(), "{}", schema.parameters);
        assert!(schema.parameters["properties"]["keys"].is_object(), "{}", schema.parameters);
        assert!(schema.description.contains("never to start a command"), "{}", schema.description);
    }

    #[test]
    fn the_password_refusal_tells_the_agent_not_to_type() {
        assert!(INTEGRATE_PASSWORD_REFUSAL.contains("Do not type it"), "{INTEGRATE_PASSWORD_REFUSAL}");
        assert!(INTEGRATE_PASSWORD_REFUSAL.contains("call request_integration again"), "{INTEGRATE_PASSWORD_REFUSAL}");
    }

    #[test]
    fn run_command_wait_seconds_default_and_clamp() {
        assert_eq!(seconds_arg(&json!({}), "wait_seconds", DEFAULT_RUN_WAIT_SECONDS), (5, None));
        assert_eq!(seconds_arg(&json!({"wait_seconds": 1}), "wait_seconds", DEFAULT_RUN_WAIT_SECONDS), (1, None));
        let (high, note) = seconds_arg(&json!({"wait_seconds": 500}), "wait_seconds", DEFAULT_RUN_WAIT_SECONDS);
        assert_eq!(high, MAX_WAIT_SECONDS);
        assert!(note.is_some_and(|n| n.starts_with("wait_seconds 500 is outside 1 to 120")));
    }

    /// `lines` is absent (the visible screen), a clamped number with a note, or an error when it is not an integer.
    #[test]
    fn get_screen_lines_is_optional_clamped_and_must_be_an_integer() {
        assert_eq!(lines_arg(&json!({})), Ok(None));
        assert_eq!(lines_arg(&json!({"lines": null})), Ok(None));
        assert_eq!(lines_arg(&json!({"lines": 150})), Ok(Some((150, None))));
        let (high, note) = lines_arg(&json!({"lines": 900})).unwrap().unwrap();
        assert_eq!(high, MAX_SCREEN_LINES);
        assert!(note.is_some_and(|n| n.contains("900")));
        let (low, note) = lines_arg(&json!({"lines": 0})).unwrap().unwrap();
        assert_eq!(low, 1);
        assert!(note.is_some());
        assert!(lines_arg(&json!({"lines": "many"})).is_err());
    }

    #[test]
    fn the_running_hint_names_wait_and_get_screen_and_never_send_keys() {
        let with_id = running_hint(Some(7));
        assert!(with_id.contains("wait with id 7") && with_id.contains("get_screen with lines"), "{with_id}");
        assert!(with_id.contains("run_command is unavailable until it ends"), "{with_id}");
        assert!(!with_id.contains("send_keys"), "{with_id}");
        let without = running_hint(None);
        assert!(without.contains("has not started") && !without.contains("send_keys"), "{without}");
    }

    /// The model is told that `screen_tail` may hold earlier commands' output, with or without an id.
    #[test]
    fn the_running_hint_says_the_screen_tail_may_include_earlier_output() {
        for hint in [running_hint(Some(7)), running_hint(None)] {
            assert!(hint.contains("screen_tail is the last visible screen rows"), "{hint}");
            assert!(hint.contains("may include output of earlier commands, not only this one"), "{hint}");
        }
    }

    /// The refusal names the agent's open command and its id, and says to wait for it. A plain command the agent started is
    /// not named a second time from the foreground hint.
    #[test]
    fn the_refusal_names_the_agents_running_command_and_its_id() {
        let rec = OpenAgentRecord {
            id: 12,
            call_id: "run-3".into(),
            command: "sleep 30".into(),
            age: Duration::from_secs(190),
            on_top: true,
        };
        let sleep = hint(ForegroundKind::Other, "sleep 30");
        let text = not_at_prompt_text(InputState::Running, Some(&sleep), Some(&rec));
        assert!(text.starts_with("cannot run a command now: the session is Running, not at an idle prompt"), "{text}");
        assert!(text.contains("Your command id 12 `sleep 30` is still running (3m)"), "{text}");
        assert!(text.contains("wait with id 12"), "{text}");
        assert_eq!(text.matches("sleep 30").count(), 1, "named twice: {text}");
    }

    #[test]
    fn age_text_is_seconds_then_minutes_then_hours() {
        assert_eq!(age_text(Duration::from_secs(42)), "42s");
        assert_eq!(age_text(Duration::from_secs(180)), "3m");
        assert_eq!(age_text(Duration::from_secs(7300)), "2h");
    }

    #[test]
    fn running_note_gives_the_open_commands_and_the_foreground_time() {
        let rec = |id: u64, on_top: bool, secs: u64| OpenAgentRecord {
            id,
            call_id: "run-1".into(),
            command: "sleep 9".into(),
            age: Duration::from_secs(secs),
            on_top,
        };
        assert_eq!(running_note(&[], None), None);
        assert_eq!(
            running_note(&[], Some(Duration::from_secs(180))).as_deref(),
            Some("The foreground program has been running for 3m.")
        );
        assert_eq!(running_note(&[rec(7, true, 42)], None).as_deref(), Some("Your command id 7 has been running for 42s."));
        // The agent's own command on top is the foreground too: its time is said once, for the command.
        assert_eq!(
            running_note(&[rec(7, true, 42)], Some(Duration::from_secs(42))).as_deref(),
            Some("Your command id 7 has been running for 42s.")
        );
        // Parked under a nested shell, the foreground is not the agent's command, so its time is said as well.
        assert_eq!(
            running_note(&[rec(4, false, 12)], Some(Duration::from_secs(12))).as_deref(),
            Some("Your command id 4 has been running for 12s. The foreground program has been running for 12s.")
        );
    }

    /// The `summary` caption both write tools carry: required for `run_command`, optional for `send_keys`. It is
    /// display-only: `call` reads `command`/`wait_seconds` and `KeyPlan::from_args` reads `text`/`keys`/`id`, so a
    /// summary is never executed or used by policy.
    #[test]
    fn run_command_requires_a_summary_caption_and_send_keys_offers_it() {
        let by_name = |n: &str| schemas().into_iter().find(|s| s.name == n).expect("offered");
        let run = by_name("run_command");
        let summary = &run.parameters["properties"]["summary"];
        assert!(summary.is_object(), "{}", run.parameters);
        assert_eq!(summary["type"], "string");
        assert_eq!(summary["minLength"], 1);
        assert_eq!(summary["maxLength"], 120);
        assert!(summary["description"].as_str().is_some_and(|d| d.contains("at most 10 words")), "{}", summary);
        assert_eq!(run.parameters["required"], json!(["command", "summary"]));
        let keys = by_name("send_keys").parameters;
        let key_summary = &keys["properties"]["summary"];
        assert!(key_summary.is_object(), "{keys}");
        assert_eq!(key_summary["type"], "string");
        assert_eq!(key_summary["minLength"], 1);
        assert_eq!(key_summary["maxLength"], 120);
        assert!(key_summary["description"].as_str().is_some_and(|d| d.contains("at most 10 words")), "{keys}");
        assert!(keys.get("required").is_none_or(|r| !r.as_array().is_some_and(|r| r.contains(&json!("summary")))), "{keys}");
    }

    /// The schemas offer the new arguments, and run_command no longer promises a 30 s wait.
    #[test]
    fn the_schemas_offer_wait_seconds_lines_and_the_wait_id() {
        let by_name = |n: &str| schemas().into_iter().find(|s| s.name == n).expect("offered");
        let run = by_name("run_command");
        assert!(run.parameters["properties"]["wait_seconds"].is_object(), "{}", run.parameters);
        assert!(!run.description.contains("30 s"), "{}", run.description);
        assert!(by_name("get_screen").parameters["properties"]["lines"].is_object());
        assert!(by_name("wait").parameters["properties"]["id"].is_object());
        assert!(!by_name("send_keys").description.is_empty());
        let keys = by_name("send_keys").parameters;
        assert!(keys["properties"]["text"].is_object() && keys["properties"]["keys"].is_object(), "{keys}");
        assert!(keys["properties"].get("bytes").is_none(), "{keys}");
    }

    /// The refusal for an exited shell names the exit, the "Start new session" button and not retrying, and never the
    /// "not at an idle prompt" wording of a busy shell.
    #[test]
    fn an_exited_shell_refusal_says_to_start_a_new_session_and_not_to_retry() {
        let text = not_at_prompt_text(InputState::Exited, None, None);
        assert_eq!(text, format!("cannot run a command now: {SHELL_EXITED_TEXT}"));
        for phrase in ["exited or crashed", "\"Start new session\" button in the input bar", "Do not retry"] {
            assert!(text.contains(phrase), "{text}");
        }
        assert!(!text.contains("idle prompt") && !text.contains("Exited,"), "{text}");
    }

    fn finished_run(status: RecordStatus) -> RunOutcome {
        RunOutcome::Finished {
            record: Record {
                id: 4,
                command: "sleep 9".into(),
                source: Source::Agent { call_id: "run-4".into() },
                shell_pid: None,
                cwd: None,
                level: 0,
                location: None,
                exit_code: None,
                pipestatus: Vec::new(),
                status,
                used_alt_screen: false,
                output: String::new(),
                output_truncated: false,
                raw_head: Vec::new(),
                raw_tail: Vec::new(),
                raw_truncated: false,
                resized: None,
                approximate_other: false,
            },
        }
    }

    /// The exit note goes with an incomplete record only when the shell has exited: a record that ended some other way
    /// (a new prompt arrived first) is incomplete too, but the shell is alive.
    #[test]
    fn the_exit_note_is_for_an_incomplete_record_when_the_shell_exited() {
        let incomplete = finished_run(RecordStatus::Incomplete);
        assert!(exited_during_run(&incomplete, Some(InputState::Exited)));
        assert!(!exited_during_run(&incomplete, Some(InputState::Prompt)), "the shell is alive");
        assert!(!exited_during_run(&incomplete, None), "no shell facts, no note");
        assert!(!exited_during_run(&finished_run(RecordStatus::Complete), Some(InputState::Exited)), "a complete record");
        assert!(!exited_during_run(&RunOutcome::NotRun { reason: NotRunReason::Abandoned }, Some(InputState::Exited)));
        assert!(SHELL_EXIT_DURING_RUN_NOTE.contains("\"Start new session\" button in the input bar"));
    }
}
