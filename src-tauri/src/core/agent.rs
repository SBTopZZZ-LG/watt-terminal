//! The agent: turns one user message into tool calls and events, and gates the tools that act.
//!
//! SECURITY: command output and screen contents are untrusted input to a model. Text printed in the
//! terminal (by a program, a file, or a web page) can try to steer a real LLM (prompt injection), and both
//! can contain secrets. So `run_command` asks for approval every time by default, `send_keys` asks for the first write
//! to each command and checks the line it types, and auto-approve starts off. Auto-approve only skips the approval step; it never lets a command run
//! while the shell is busy.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::core::approval::{self, ApprovalPolicy, ManualPolicy, Reason, SendKeysCall, SendKeysMemory, Verdict};
use crate::core::chat::attachments::Attachment;
use crate::core::chat::context::ContextUsage;
use crate::core::chat::questions::{self, QuestionGate};
use crate::core::chat::todo::Todo;
use crate::core::external_tools::{ExternalApproval, ExternalToolHost};
use crate::core::foreground::{self, Foreground, ForegroundKind};
use crate::core::fs_tools::Place;
use crate::core::keys::{KeyPlan, TypedLine};
use crate::core::llm::TurnCancel;
use crate::core::observer::OpenAgentRecord;
use crate::core::record::RecordSummary;
use crate::core::session::{Session, USER_TEXT_CODE};
use crate::core::skills::SkillLevel;
use crate::core::skills::tool::{self as skill_tool, Checked};
use crate::core::tools::{AgentTools, FileTarget, SessionFacts, TopLevel, integration_result};

pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

/// Prefix of the error for a call the user did not approve: denied, cancelled, or timed out. Callers match on it to tell
/// a denial from a tool error. The text after it is for people.
pub const DENIED: &str = "not_approved";

/// The refusal for `send_keys` when the user typed into the terminal after the agent's approval. Nothing is sent. The next
/// call asks again.
const KEYS_USER_TOOK_OVER: &str = "the user typed into the terminal since your last write; they may have taken over: read \
     get_screen and decide. Nothing was sent. The next send_keys asks for approval again.";

/// The scope approve-all was switched on in: one terminal tab and one shell level within it. `tab` is the tab's stable
/// approval id; `level` is the shell level key (`TopLevel::key`) inside that tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AutoScope {
    pub tab: u64,
    pub level: u64,
}

impl AutoScope {
    /// A level-only scope for tests and fakes, which have no distinct tabs (tab 0).
    pub fn shell(level: u64) -> Self {
        Self { tab: 0, level }
    }
}

/// Whether approve-all applies to the shell on top right now (see `ApprovalGate::auto_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoState {
    /// Approve-all is off.
    Off,
    /// On, and switched on in the shell that is on top now.
    On,
    /// On, but switched on in another shell level. The calls here ask.
    Suspended,
}

/// How `run_command` is approved at this moment, for the agent's environment note (see `AgentCtx::approval_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunApproval {
    /// Every `run_command` asks the user.
    Manual,
    /// The saved allow and deny rules decide; a command the rules do not allow asks.
    Rules,
    /// Approve-all is on for the shell on top: its calls run without a card.
    ApproveAll,
    /// Approve-all is on in another shell level, so it is suspended here: calls ask.
    ApproveAllSuspended,
}

/// How a pending ask ended: the user's yes or no (a cancel counts as no), or no answer before the timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    TimedOut,
}

/// Calls waiting for an answer, keyed by call id. A call that is not answered in time counts as a denial.
struct Pending {
    requests: Mutex<HashMap<String, Sender<bool>>>,
    timeout: Duration,
}

impl Pending {
    fn new(timeout: Duration) -> Self {
        Pending { requests: Mutex::new(HashMap::new()), timeout }
    }

    /// Registers `call_id`, runs `announce` so the UI can show the request, then waits. Denial and cancel are `No`; no
    /// answer in time is `TimedOut`.
    fn ask(&self, call_id: &str, announce: impl FnOnce()) -> Answer {
        let (tx, rx) = mpsc::channel();
        self.lock().insert(call_id.to_string(), tx);
        announce();
        let answer = match rx.recv_timeout(self.timeout) {
            Ok(true) => Answer::Yes,
            Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => Answer::No,
            Err(mpsc::RecvTimeoutError::Timeout) => Answer::TimedOut,
        };
        self.lock().remove(call_id);
        answer
    }

    /// Answers a pending request. Returns false if `call_id` is not pending (already answered or timed out).
    fn decide(&self, call_id: &str, answer: bool) -> bool {
        let tx = self.lock().remove(call_id);
        tx.is_some_and(|tx| tx.send(answer).is_ok())
    }

    /// Answers every pending request with false.
    fn cancel_all(&self) {
        for (_, tx) in self.lock().drain() {
            let _ = tx.send(false);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Sender<bool>>> {
        self.requests.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Pending approvals for `run_command` and `send_keys`, keyed by call id. Also holds the `request_integration` asks
/// and the `ask_user` questions.
pub struct ApprovalGate {
    pending: Pending,
    /// The `request_integration` asks. Cancelled together with the approvals (Ctrl-C, cancel).
    integrations: IntegrationGate,
    /// The `ask_user` questions. Cancelled together with the approvals, so Ctrl-C, `cancel_turn`, a new shell and the
    /// cancel command all settle them as cancelled instead of leaving them waiting.
    questions: QuestionGate,
    /// Approve-all: None when off. When on, the tab and shell level it was switched on in. It applies only in that tab,
    /// and only while that level is on top unless nested shells follow the local rules (see `auto_state`).
    auto: Mutex<Option<AutoScope>>,
    /// What `send_keys` may do without a new card: the first write's approval and the typed line, per command.
    keys: Mutex<SendKeysMemory>,
}

impl Default for ApprovalGate {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalGate {
    pub fn new() -> Self {
        ApprovalGate {
            pending: Pending::new(APPROVAL_TIMEOUT),
            integrations: IntegrationGate::with_timeout(APPROVAL_TIMEOUT),
            // Questions wait five minutes, not two: the user may need a moment to choose.
            questions: QuestionGate::new(),
            auto: Mutex::new(None),
            keys: Mutex::new(SendKeysMemory::default()),
        }
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        ApprovalGate {
            pending: Pending::new(timeout),
            integrations: IntegrationGate::with_timeout(timeout),
            questions: QuestionGate::with_timeout(timeout),
            auto: Mutex::new(None),
            keys: Mutex::new(SendKeysMemory::default()),
        }
    }

    /// The `send_keys` memory (see `SendKeysMemory`). Hold it only for the check and the update, never across an approval.
    pub fn send_keys_memory(&self) -> MutexGuard<'_, SendKeysMemory> {
        self.keys.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Switches approve-all on or off. `scope` is the tab and shell level on top when it is switched on. The caller takes it
    /// from the session. Ignored when `on` is false.
    pub fn set_auto_approve(&self, on: bool, scope: AutoScope) {
        *self.auto_lock() = on.then_some(scope);
    }

    /// True while approve-all is on, in whatever tab and shell level it was switched on.
    pub fn auto_approve(&self) -> bool {
        self.auto_lock().is_some()
    }

    /// Approve-all as it applies to `scope` (the tab and shell level on top now): On only when equal.
    pub fn auto_state(&self, scope: AutoScope) -> AutoState {
        match *self.auto_lock() {
            None => AutoState::Off,
            Some(on_scope) if on_scope == scope => AutoState::On,
            Some(_) => AutoState::Suspended,
        }
    }

    /// Approve-all as it applies to `scope`, when nested shells follow the local rules (`across_levels`): then it is On
    /// across shell levels of the SAME tab; another tab is always Suspended. Otherwise the same as `auto_state`.
    pub fn auto_state_across(&self, scope: AutoScope, across_levels: bool) -> AutoState {
        if across_levels && self.auto_lock().is_some_and(|on| on.tab == scope.tab) {
            AutoState::On
        } else {
            self.auto_state(scope)
        }
    }

    fn auto_lock(&self) -> MutexGuard<'_, Option<AutoScope>> {
        self.auto.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers `call_id`, runs `announce` so the UI can show the request, then waits. Only an explicit approval returns
    /// true. Denial, cancel and timeout return false.
    pub fn ask(&self, call_id: &str, announce: impl FnOnce()) -> bool {
        self.pending.ask(call_id, announce) == Answer::Yes
    }

    /// Answers a pending approval. Returns false if `call_id` is not pending (already answered or timed out).
    pub fn decide(&self, call_id: &str, approve: bool) -> bool {
        self.pending.decide(call_id, approve)
    }

    /// The gate for `request_integration` asks.
    pub fn integrations(&self) -> &IntegrationGate {
        &self.integrations
    }

    /// The gate for `ask_user` questions.
    pub fn questions(&self) -> &QuestionGate {
        &self.questions
    }

    /// Denies every pending request, approvals and integration asks alike. Cancels the pending questions too, whose
    /// waits then return a cancelled result. Called when the user presses Ctrl-C.
    pub fn cancel_all(&self) {
        self.pending.cancel_all();
        self.integrations.cancel_all();
        self.questions.cancel_all();
    }
}

/// Pending `request_integration` asks, keyed by call id. Answered by `answer_integration`. A timed-out or cancelled ask is
/// declined, as an approval would be.
pub struct IntegrationGate {
    pending: Pending,
}

impl IntegrationGate {
    pub fn with_timeout(timeout: Duration) -> Self {
        IntegrationGate { pending: Pending::new(timeout) }
    }

    /// Registers `call_id`, runs `announce` (the dialog), then waits. Only an explicit accept is `Yes`; a decline or a cancel
    /// is `No`, and no answer in time is `TimedOut`.
    pub fn ask(&self, call_id: &str, announce: impl FnOnce()) -> Answer {
        self.pending.ask(call_id, announce)
    }

    /// Answers a pending ask. Returns false if `call_id` is not pending.
    pub fn decide(&self, call_id: &str, accept: bool) -> bool {
        self.pending.decide(call_id, accept)
    }

    pub fn cancel_all(&self) {
        self.pending.cancel_all();
    }
}

/// Sends user keystrokes to the PTY. With `interrupt` (the terminal's Ctrl-C belongs to the agent's turn,
/// see `Attached::interrupt_cancels_turn`), every pending approval is denied too.
pub fn user_input(session: &Session, approvals: &ApprovalGate, text: &str, interrupt: bool) -> io::Result<()> {
    if interrupt {
        approvals.cancel_all();
    }
    session.write_user(text.as_bytes())
}

/// Cancels the turn running on this session, if there is one, and denies every pending approval. Ctrl-C and the
/// cancel command both call it. Idempotent, and harmless when no turn is running. A cancelled `run_command` returns
/// at once; a command it already sent keeps running in the shell.
pub fn cancel_turn(current: &Mutex<Option<Arc<TurnCancel>>>, approvals: &ApprovalGate) {
    let token = current.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(token) = token {
        token.cancel();
    }
    approvals.cancel_all();
}

/// Runs a closure when dropped, including while a panic unwinds. Used so a turn cannot leave flags set.
pub struct OnDrop<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> OnDrop<F> {
    pub fn new(f: F) -> Self {
        OnDrop(Some(f))
    }
}

impl<F: FnOnce()> OnDrop<F> {
    /// Runs the closure now, if it has not run yet. The drop then does nothing.
    pub fn fire(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        self.fire();
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    Text { text: String },
    ToolCall { call_id: String, name: String, args: Value },
    /// `decision` says how the call was allowed or stopped: "read" (a read tool, or `todo_write`: no approval), "manual"
    /// (the user approved), "auto" (run without a card), "denied" (not approved: denied, cancelled or timed out),
    /// or "refused" (refused before it ran, without asking, or by the tool when it was run without a card).
    /// `reason` is why the call asked or ran without asking (core/approval codes). Absent for read tools, `todo_write`
    /// and calls refused before the policy.
    ToolResult {
        call_id: String,
        name: String,
        ok: bool,
        decision: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'static str>,
        result: Value,
    },
    /// A call waits for the user. `name` is the tool name, so the card can say what is being asked. `reason` is why it
    /// asks (a core/approval code). `level` is the key of the shell the card is for (0 is the local shell), and `location`
    /// is that shell's label when it is a nested one. A command approved here runs only while that shell is on top.
    ApprovalRequest {
        call_id: String,
        name: String,
        text: String,
        /// The decoded input of a `send_keys` card: the text, then the keys in short form (`echo hi⏎`, `:wq⏎`, `^C`). Left out
        /// for the other cards.
        #[serde(skip_serializing_if = "Option::is_none")]
        display: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'static str>,
        level: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        location: Option<String>,
        /// The terminal the command runs in (see `AgentTools::approval_terminal`). Absent only when the call has no
        /// terminal (for example, a chat with no terminal or a fake without one).
        #[serde(skip_serializing_if = "Option::is_none")]
        terminal: Option<String>,
    },
    /// A `request_integration` call. `phase` is `asking` (the user's answer is awaited, see `answer_integration`), `running`
    /// (the handshake is typing into the shell) or `done` (`outcome` is what the handshake gave, or `declined`). `label` is the
    /// command that holds the shell, on `asking` and `running`. The wire type is `integration_request`: `integration` is the
    /// session's shell-integration status event.
    #[serde(rename = "integration_request")]
    Integration {
        call_id: String,
        phase: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        outcome: Option<Value>,
    },
    /// A clarification question waits for the user. `call_id` is the `ask_user` call, answered by `answer_questions`;
    /// a skipped, timed-out or cancelled question still returns a result, so the turn goes on. The wire type is
    /// `question_request`.
    QuestionRequest { call_id: String, questions: Vec<questions::Question> },
    /// Streamed assistant text. `Text` is still used for whole messages.
    TextDelta { text: String },
    /// Streamed reasoning text of the model (shown live and stored redacted for the transcript). Provider-specific
    /// reasoning may also be replayed to the same provider and model. It does
    /// not change the "thinking" state.
    /// The wire type is `reasoning_delta`.
    ReasoningDelta { text: String },
    /// The model is working on a reply (true) or has produced its first output (false).
    Thinking { active: bool },
    /// The agent is in control of the shell: an approved `run_command` or `send_keys` is executing. Sent true before
    /// the call and false after it. A denied call sends nothing. A call the tool refuses (for example, the shell is
    /// busy) is bracketed too, but the bracket is immediate. `terminal` is the terminal the control is of, when the chat has
    /// two or more (see `AgentTools::terminal_id`); left out otherwise.
    AgentControl {
        active: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        terminal: Option<String>,
    },
    /// The conversation's todo list was replaced by a successful `todo_write`. `items` is the whole list.
    TodoUpdate { items: Vec<Todo> },
    /// The context usage of a model request: emitted before the request is sent, and again with the provider's own count
    /// once a reply reports it. The wire type is `context_usage` (see core/chat/context).
    ContextUsage(ContextUsage),
    /// Automatic context compaction. `phase` is "running" (a summarizer job started), "waiting" (a step blocked on
    /// it rather than pruning), "done" (its summary was applied in place) or "failed" (`message` explains why; the
    /// turn ends and the user can send a message to continue trimmed or retry). The wire type is `compaction`.
    Compaction {
        phase: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// A quiet note for the transcript (the project instructions in use, the trim note's backend cousin).
    /// Shown muted, never stored in the history.
    Notice { text: String },
    /// The model call that is on screen was discarded: a command it worked with finished before its reply was acted on, so
    /// the reply is made again (see core/chat/agent_loop). The transcript removes what that call showed: its streamed text,
    /// and its thinking block. Earlier items stay. The wire type is `reply_discarded`.
    ReplyDiscarded,
    /// Steered messages were taken into the running turn at a step boundary (see `Steer`). Their user message goes into the
    /// transcript here. `text` is the joined text of `ids`, and `attachments` is their transcript view (see
    /// `attachments::transcript_view`). The wire type is `steer_injected`.
    SteerInjected { ids: Vec<u64>, text: String, attachments: Vec<Value> },
    /// Steered messages that did not reach the turn (it ended, or was cancelled) are given back. The frontend queues them as
    /// ordinary queued messages. The wire type is `steer_returned`.
    SteerReturned { ids: Vec<u64> },
    Done,
}

/// How many waiting steers one injection takes: `All` takes them all, as one message; `One` takes the first alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SteerMode {
    #[default]
    All,
    One,
}

impl SteerMode {
    /// The mode named by the frontend: "all" or "one".
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "all" => Ok(SteerMode::All),
            "one" => Ok(SteerMode::One),
            other => Err(format!("unknown queue mode {other}")),
        }
    }
}

/// A user message sent while a turn runs, waiting for the turn's next step. `id` is the frontend's id for it.
#[derive(Debug, Clone, PartialEq)]
pub struct SteerItem {
    pub id: u64,
    pub text: String,
    pub attachments: Vec<Attachment>,
}

/// The steer mailbox of a turn: the messages sent while it runs, taken at its step boundaries (core/chat/agent_loop). It is
/// open from the start of a turn until the turn's end, and a message is accepted only while it is open. Closing it and
/// finding it empty happen under one lock (`take_or_close`), so no message can land between the last check and the end.
#[derive(Debug, Default)]
pub struct Steer {
    state: Mutex<SteerState>,
}

#[derive(Debug, Default)]
struct SteerState {
    open: bool,
    items: Vec<SteerItem>,
    /// The mode of the latest accepted message. It decides how many items a take gives.
    mode: SteerMode,
}

impl Steer {
    fn state(&self) -> MutexGuard<'_, SteerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens the mailbox for a turn that is starting.
    pub fn open(&self) {
        self.state().open = true;
    }

    pub fn is_open(&self) -> bool {
        self.state().open
    }

    /// Accepts a message, with the mode it was sent under. False when the mailbox is closed: no turn is running, the turn is
    /// ending, or a side command holds the slot (its mailbox is never opened).
    pub fn accept(&self, item: SteerItem, mode: SteerMode) -> bool {
        let mut state = self.state();
        if !state.open {
            return false;
        }
        state.mode = mode;
        state.items.push(item);
        true
    }

    /// Removes a waiting message. True when it was still waiting; false when it was already taken (or never accepted).
    pub fn withdraw(&self, id: u64) -> bool {
        let mut state = self.state();
        let before = state.items.len();
        state.items.retain(|item| item.id != id);
        state.items.len() != before
    }

    /// Whether a message is waiting.
    pub fn pending(&self) -> bool {
        !self.state().items.is_empty()
    }

    /// Takes what the mode gives from the waiting messages (none when nothing waits). The mailbox stays open.
    pub fn take(&self) -> Vec<SteerItem> {
        take_by_mode(&mut self.state())
    }

    /// The loop's last check at the end of a reply with no tool calls: takes what the mode gives, or, when nothing waits,
    /// closes the mailbox and returns None. One step under the lock, so nothing can be accepted in between.
    pub fn take_or_close(&self) -> Option<Vec<SteerItem>> {
        let mut state = self.state();
        if state.items.is_empty() {
            state.open = false;
            return None;
        }
        Some(take_by_mode(&mut state))
    }

    /// Closes the mailbox and returns everything still in it: the turn's end, or a cancel. Nothing is accepted afterwards.
    pub fn close_and_take(&self) -> Vec<SteerItem> {
        let mut state = self.state();
        state.open = false;
        std::mem::take(&mut state.items)
    }
}

/// The items the state's mode takes from the front of the waiting list.
fn take_by_mode(state: &mut SteerState) -> Vec<SteerItem> {
    let count = match state.mode {
        SteerMode::All => state.items.len(),
        SteerMode::One => state.items.len().min(1),
    };
    state.items.drain(..count).collect()
}

static NEXT_CALL: AtomicU64 = AtomicU64::new(1);

fn new_call_id() -> String {
    format!("call-{}", NEXT_CALL.fetch_add(1, Ordering::Relaxed))
}

/// Tools that never change the shell. `read_tool` accepts only these. Must match `READ_NAMES` in core/chat/agent_loop.rs.
const READ_TOOLS: [&str; 6] = ["list_commands", "get_command", "get_screen", "get_cwd", "wait", "list_terminals"];

/// Built-in tools that may run without a gate decision: the read tools, `todo_write`, `ask_user` and the file tools
/// (core/fs_tools). None of them touches the shell. `skill` is not here: it has its own gate (`call_skill`), so a call that
/// reaches this path is refused. Any other name needs a gate decision: a gated built-in, or a host tool
/// (core/external_tools). Must match the names routed in core/chat/agent_loop.rs (`run_call`).
const BUILTIN_UNGATED: [&str; 12] = [
    "list_commands",
    "get_command",
    "get_screen",
    "get_cwd",
    "wait",
    "list_terminals",
    "todo_write",
    "ask_user",
    "read_file",
    "list_dir",
    "glob",
    "grep",
];

/// What a turn reads from the saved settings when it decides. lib.rs builds one per user message. The defaults are the
/// cautious ones: a nested shell is approved as before (its allow rules ask), `request_integration` asks the user, and a
/// denied call stops the turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnRules {
    /// Approval nested = same as local: allow rules and approve-all apply in nested shells too.
    pub follow_local_in_nested: bool,
    /// Integration requests = auto: `request_integration` integrates the shell without a dialog.
    pub integrate_without_asking: bool,
    /// On denied = continue: a denied call is an error result and the turn goes on. Off: the denial stops the turn.
    pub continue_on_denied: bool,
}

/// What an agent may use during one turn: the approval gate, the approval policy, the turn's rules, and a way to report
/// events. The tools are private: the only route to them is `call_tool` (approval-gated) or `read_tool` (read-only names).
/// Every field is a shared reference or `Copy`, so a copy with other tools is cheap (see `gate_and_execute`).
#[derive(Clone, Copy)]
pub struct AgentCtx<'a> {
    tools: &'a dyn AgentTools,
    approvals: &'a ApprovalGate,
    policy: &'a dyn ApprovalPolicy,
    rules: TurnRules,
    /// The host of tools the app does not own, and the turn's cancel token it is given (see `with_external_tools`).
    external: Option<(&'a dyn ExternalToolHost, &'a TurnCancel)>,
    /// The turn's steer mailbox (see `with_steer`). None: no message can be steered into this turn.
    steer: Option<&'a Steer>,
    emit: &'a dyn Fn(AgentEvent),
}

/// The policy when none is given: every `run_command` asks. Safe by default.
static MANUAL: ManualPolicy = ManualPolicy;

impl<'a> AgentCtx<'a> {
    pub fn new(tools: &'a dyn AgentTools, approvals: &'a ApprovalGate, emit: &'a dyn Fn(AgentEvent)) -> Self {
        AgentCtx { tools, approvals, policy: &MANUAL, rules: TurnRules::default(), external: None, steer: None, emit }
    }

    /// Uses `steer` as the turn's mailbox: the messages steered into it are taken at the turn's step boundaries.
    pub fn with_steer(mut self, steer: &'a Steer) -> Self {
        self.steer = Some(steer);
        self
    }

    /// The turn's steer mailbox, if one is attached (see `with_steer`).
    pub fn steer(&self) -> Option<&'a Steer> {
        self.steer
    }

    /// Offers the tools of `host` (core/external_tools) to the model and gates their calls. `cancel` is the turn's token,
    /// given to each call. Without a host, only the built-in tools exist.
    pub fn with_external_tools(mut self, host: &'a dyn ExternalToolHost, cancel: &'a TurnCancel) -> Self {
        self.external = Some((host, cancel));
        self
    }

    /// The host of the external tools, if one is attached. The agent loop reads it per model request.
    pub fn external_tools(&self) -> Option<&'a dyn ExternalToolHost> {
        self.external.map(|(host, _)| host)
    }

    /// Whether the attached host owns `name`. False without a host.
    pub fn owns_external_tool(&self, name: &str) -> bool {
        self.external.is_some_and(|(host, _)| host.owns(name))
    }

    /// Uses `policy` for the calls that are not approve-all (core/approval). lib.rs builds one per user message.
    pub fn with_policy(mut self, policy: &'a dyn ApprovalPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Uses `rules` for the nested-shell and integration decisions of this turn (see `TurnRules`).
    pub fn with_rules(mut self, rules: TurnRules) -> Self {
        self.rules = rules;
        self
    }

    /// Whether a denied call lets the turn go on (`TurnRules::continue_on_denied`).
    pub fn continue_on_denied(&self) -> bool {
        self.rules.continue_on_denied
    }

    pub fn emit(&self, ev: AgentEvent) {
        (self.emit)(ev);
    }

    pub fn say(&self, text: impl Into<String>) {
        self.emit(AgentEvent::Text { text: text.into() });
    }

    /// The foreground program hint at this moment (see `AgentTools::foreground`). The agent loop reads it per model call.
    pub fn foreground(&self) -> Option<Foreground> {
        self.tools.foreground()
    }

    /// The shell the agent acts in at this moment (see `AgentTools::top_level`). The agent loop reads it per model call.
    pub fn top_level(&self) -> TopLevel {
        self.tools.top_level()
    }

    /// The ids of the chat's terminals at this moment (see `AgentTools::terminal_ids`). Read per model call.
    pub fn terminal_ids(&self) -> Vec<String> {
        self.tools.terminal_ids()
    }

    /// The file scope of one file tool call: the terminal its `terminal` argument names, or the default. A chat with
    /// no terminal, or an unknown one, is an error, and nothing runs.
    pub fn fs_target(&self, args: &Value) -> Result<FileTarget, String> {
        if let Some(target) = self.tools.fs_target(args)? {
            return Ok(target);
        }
        Ok(FileTarget { scope: None, top: self.tools.top_level(), terminal: self.tools.terminal_id() })
    }

    /// The agent's own open commands at this moment (see `AgentTools::open_agent_records`). Read per model call.
    pub fn open_agent_records(&self) -> Vec<OpenAgentRecord> {
        self.tools.open_agent_records()
    }

    /// The ids of every open command at this moment (see `AgentTools::open_record_ids`).
    pub fn open_record_ids(&self) -> Vec<u64> {
        self.tools.open_record_ids()
    }

    /// The session's live facts at this moment (see `AgentTools::session_facts`). Read per model call. None without a shell.
    pub fn session_facts(&self) -> Option<SessionFacts> {
        self.tools.session_facts()
    }

    /// How `run_command` is approved at this moment, as the agent loop describes it: approve-all when it covers the shell on
    /// top (or is switched on in another shell and suspended here), else the saved rules, else manual.
    pub fn approval_mode(&self) -> RunApproval {
        let top = self.tools.top_level();
        match self.approvals.auto_state_across(top.approval, self.rules.follow_local_in_nested) {
            AutoState::On => RunApproval::ApproveAll,
            AutoState::Suspended => RunApproval::ApproveAllSuspended,
            AutoState::Off if self.policy.uses_rules() => RunApproval::Rules,
            AutoState::Off => RunApproval::Manual,
        }
    }

    /// A finished command's summary, by id (see `AgentTools::finished_summary`).
    pub fn finished_summary(&self, id: u64) -> Option<RecordSummary> {
        self.tools.finished_summary(id)
    }

    /// Calls a read-only tool (`list_commands`, `get_command`, `get_screen`, `get_cwd`, `wait`, `list_terminals`) and reports the call
    /// and its result. Never asks for approval. Any other name is refused without running.
    pub fn read_tool(&self, name: &str, args: Value) -> Result<Value, String> {
        if !READ_TOOLS.contains(&name) {
            return Err(format!("`{name}` is not a read-only tool; it must go through call_tool"));
        }
        self.run(name, args, false)
    }

    /// Calls a tool and reports the call and its result. `run_command` and `send_keys` wait for approval
    /// first (`run_command` skips it when auto-approve is on). A denied call returns an error and does nothing.
    pub fn call_tool(&self, name: &str, args: Value) -> Result<Value, String> {
        self.run(name, args, true)
    }

    /// Calls a write tool (`write_file`, `edit_file`; core/fs_tools). It always goes through the gate: approve-all runs it
    /// without a card, otherwise the user is asked, and the card shows `preview`. `preview` checks the write against the file
    /// as it is now; a refusal there is the tool error, and nobody is asked. `apply` checks it again and writes, after the
    /// approval, so a file that changed while the card was open is checked again. Both run in the chosen terminal's scope.
    /// A call whose scope does not resolve (no terminal, or an unknown one) is refused with no card.
    pub fn call_fs_write(
        &self,
        name: &str,
        args: &Value,
        preview: impl FnOnce(Place<'_>) -> Result<String, String>,
        apply: impl FnOnce(Place<'_>) -> Result<String, String>,
    ) -> Result<Value, String> {
        let call_id = new_call_id();
        self.emit(AgentEvent::ToolCall { call_id: call_id.clone(), name: name.to_string(), args: args.clone() });
        let target = match self.fs_target(args) {
            Ok(target) => target,
            Err(error) => {
                let value = json!({"error": &error});
                self.emit(AgentEvent::ToolResult {
                    call_id,
                    name: name.to_string(),
                    ok: false,
                    decision: "refused",
                    reason: None,
                    result: value,
                });
                return Err(error);
            }
        };
        let (decision, reason, result) = self.gate_fs_write(&call_id, name, args, &target, preview, apply);
        let (ok, value) = match &result {
            Ok(v) => (true, v.clone()),
            Err(e) => (false, json!({"error": e})),
        };
        self.emit(AgentEvent::ToolResult { call_id, name: name.to_string(), ok, decision, reason, result: value });
        result
    }

    /// Applies the gate to one write call (see `call_fs_write`). The policy decides when approve-all is off; it asks for every
    /// write (`Reason::FsWrite`). The card and approve-all are the chosen terminal's (`target`), not the default's.
    fn gate_fs_write(
        &self,
        call_id: &str,
        name: &str,
        args: &Value,
        target: &FileTarget,
        preview: impl FnOnce(Place<'_>) -> Result<String, String>,
        apply: impl FnOnce(Place<'_>) -> Result<String, String>,
    ) -> (&'static str, Option<&'static str>, Result<Value, String>) {
        let verdict = match self.approvals.auto_state_across(target.top.approval, self.rules.follow_local_in_nested) {
            AutoState::On => Verdict::Auto(Reason::ApproveAll),
            AutoState::Suspended => Verdict::Ask(Reason::ApproveAllSuspended),
            AutoState::Off => self.policy.decide(name, args, self.policy_nested(&target.top)),
        };
        match verdict {
            Verdict::Auto(reason) => {
                let result = apply(target.place()).map(Value::String);
                (if result.is_ok() { "auto" } else { "refused" }, Some(reason.code()), result)
            }
            Verdict::Ask(reason) => {
                let display = match preview(target.place()) {
                    Ok(display) => display,
                    Err(refusal) => return ("refused", None, Err(refusal)),
                };
                let approved = self.approvals.ask(call_id, || {
                    self.emit(AgentEvent::ApprovalRequest {
                        call_id: call_id.to_string(),
                        name: name.to_string(),
                        text: display.clone(),
                        display: Some(display.clone()),
                        reason: Some(reason.code()),
                        level: target.top.key,
                        location: target.top.location.clone(),
                        terminal: target.terminal.clone(),
                    })
                });
                if !approved {
                    let err = format!("{DENIED}: the user did not approve this call (denied, cancelled, or timed out)");
                    return ("denied", Some(reason.code()), Err(err));
                }
                // The user approved, so the decision stays "manual" even if the write then refuses.
                ("manual", Some(reason.code()), apply(target.place()).map(Value::String))
            }
        }
    }

    /// Calls the `skill` tool (core/skills): loads a skill's text or one of its files. `check` refuses what the tool refuses
    /// (no card) and gives the card. `granted` holds the skills the user approved this turn: their calls run with no card.
    pub fn call_skill(
        &self,
        args: &Value,
        granted: &mut HashSet<String>,
        check: impl FnOnce(&Value) -> Result<Checked, String>,
        run: impl FnOnce(&Value) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let call_id = new_call_id();
        let name = skill_tool::TOOL_NAME;
        self.emit(AgentEvent::ToolCall { call_id: call_id.clone(), name: name.to_string(), args: args.clone() });
        let (decision, reason, result) = self.gate_skill(&call_id, args, granted, check, run);
        let (ok, value) = match &result {
            Ok(v) => (true, v.clone()),
            Err(e) => (false, json!({"error": e})),
        };
        self.emit(AgentEvent::ToolResult { call_id, name: name.to_string(), ok, decision, reason, result: value });
        result
    }

    /// Applies the gate to one skill call (see `call_skill`). Approve-all runs it without a card; a skill the user approved
    /// earlier this turn runs without one; a skill set to `Auto` runs without one; otherwise the user is asked (`SkillRead`,
    /// or `ApproveAllSuspended` when approve-all is on in another shell). A decline is an ordinary error, not `DENIED`, so
    /// the turn goes on without the skill (as for a declined integration).
    fn gate_skill(
        &self,
        call_id: &str,
        args: &Value,
        granted: &mut HashSet<String>,
        check: impl FnOnce(&Value) -> Result<Checked, String>,
        run: impl FnOnce(&Value) -> Result<Value, String>,
    ) -> (&'static str, Option<&'static str>, Result<Value, String>) {
        // A refusal here is the error the skill tool always gave: no card, and the "read" decision as before.
        let checked = match check(args) {
            Ok(checked) => checked,
            Err(refusal) => return ("read", None, Err(refusal)),
        };
        // The built-in skill is Watt's own documentation, like the system prompt: no card, whatever the approval settings say.
        if checked.builtin {
            return ("read", None, run(args));
        }
        let top = self.tools.top_level();
        let reason = match self.approvals.auto_state_across(top.approval, self.rules.follow_local_in_nested) {
            AutoState::On => {
                let result = run(args);
                return (if result.is_ok() { "auto" } else { "refused" }, Some(Reason::ApproveAll.code()), result);
            }
            _ if granted.contains(&checked.name) => return ("read", None, run(args)),
            AutoState::Suspended => Reason::ApproveAllSuspended,
            AutoState::Off if checked.level == SkillLevel::Auto => return ("read", None, run(args)),
            AutoState::Off => Reason::SkillRead,
        };
        let approved = self.approvals.ask(call_id, || {
            self.emit(AgentEvent::ApprovalRequest {
                call_id: call_id.to_string(),
                name: skill_tool::TOOL_NAME.to_string(),
                text: checked.text.clone(),
                display: Some(checked.display.clone()),
                reason: Some(reason.code()),
                level: top.key,
                location: top.location.clone(),
                terminal: self.tools.approval_terminal(),
            })
        });
        if !approved {
            let err = format!(
                "the user did not approve loading skill '{}' (declined, cancelled, or timed out); carry on without it",
                checked.name
            );
            return ("denied", Some(reason.code()), Err(err));
        }
        // The user approved: this skill runs without a card for the rest of the turn. The decision stays "manual".
        granted.insert(checked.name);
        ("manual", Some(reason.code()), run(args))
    }

    /// A call to a tool that no tool of this turn offers (an unknown name, or an MCP tool whose server is off). It is reported
    /// like any call, with the "unavailable" decision and the error. Nothing runs and nobody is asked.
    pub fn unavailable_tool(&self, name: &str, args: &Value, message: String) -> Result<Value, String> {
        let call_id = new_call_id();
        self.emit(AgentEvent::ToolCall { call_id: call_id.clone(), name: name.to_string(), args: args.clone() });
        self.emit(AgentEvent::ToolResult {
            call_id,
            name: name.to_string(),
            ok: false,
            decision: "unavailable",
            reason: None,
            result: json!({"error": message.clone()}),
        });
        Err(message)
    }

    /// Runs a tool the agent loop handles itself (`todo_write`): no approval, no shell, no backend. It reports the call
    /// and its result like any tool, with the "read" decision, since no approval was asked.
    pub fn local_tool(
        &self,
        name: &str,
        args: &Value,
        run: impl FnOnce(&Value) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let call_id = new_call_id();
        self.emit(AgentEvent::ToolCall { call_id: call_id.clone(), name: name.to_string(), args: args.clone() });
        let result = run(args);
        let (ok, value) = match &result {
            Ok(v) => (true, v.clone()),
            Err(e) => (false, json!({"error": e})),
        };
        self.emit(AgentEvent::ToolResult {
            call_id,
            name: name.to_string(),
            ok,
            decision: "read",
            reason: None,
            result: value,
        });
        result
    }

    /// Asks the user clarification questions (`ask_user`, core/chat/questions): reports the call, waits for the
    /// answer, and reports the result with the "read" decision, since no approval was asked. Like `local_tool` it
    /// never touches the shell; unlike an approval, every settled outcome is a result the model reads (answered,
    /// skipped, timed_out or cancelled), never an error, so the turn goes on. Only an invalid call is an error.
    pub fn ask_user(&self, args: &Value) -> Result<Value, String> {
        let call_id = new_call_id();
        self.emit(AgentEvent::ToolCall { call_id: call_id.clone(), name: questions::TOOL_NAME.to_string(), args: args.clone() });
        let parsed = match questions::parse(args) {
            Ok(questions) => questions,
            Err(problem) => {
                self.emit(AgentEvent::ToolResult {
                    call_id,
                    name: questions::TOOL_NAME.to_string(),
                    ok: false,
                    decision: "read",
                    reason: None,
                    result: json!({"error": problem.clone()}),
                });
                return Err(problem);
            }
        };
        let result = self.approvals.questions().ask(&call_id, parsed.clone(), || {
            self.emit(AgentEvent::QuestionRequest { call_id: call_id.clone(), questions: parsed.clone() })
        });
        self.emit(AgentEvent::ToolResult {
            call_id,
            name: questions::TOOL_NAME.to_string(),
            ok: true,
            decision: "read",
            reason: None,
            result: result.clone(),
        });
        Ok(result)
    }

    fn run(&self, name: &str, args: Value, gated: bool) -> Result<Value, String> {
        let call_id = new_call_id();
        self.emit(AgentEvent::ToolCall { call_id: call_id.clone(), name: name.to_string(), args: args.clone() });
        let (decision, reason, result) = self.gate_and_execute(&call_id, name, &args, gated);
        let (ok, value) = match &result {
            Ok(v) => (true, v.clone()),
            Err(e) => (false, json!({"error": e})),
        };
        self.emit(AgentEvent::ToolResult { call_id, name: name.to_string(), ok, decision, reason, result: value });
        result
    }

    /// Applies the gate to one call and runs it if allowed. Returns the decision label, the reason (see
    /// `AgentEvent::ToolResult`) and the result. A call for one terminal of several (see `AgentTools::scoped`) is gated on
    /// that terminal's view, so the precheck, the card and the level are the terminal's own.
    fn gate_and_execute(
        &self,
        call_id: &str,
        name: &str,
        args: &Value,
        gated: bool,
    ) -> (&'static str, Option<&'static str>, Result<Value, String>) {
        match self.tools.scoped(name, args) {
            Ok(Some(view)) => AgentCtx { tools: &*view, ..*self }.gate_on_tools(call_id, name, args, gated),
            Ok(None) => self.gate_on_tools(call_id, name, args, gated),
            Err(refusal) => ("refused", None, Err(refusal)),
        }
    }

    /// `gate_and_execute` on `self.tools`: the gate and the call, as they are for a single session.
    fn gate_on_tools(
        &self,
        call_id: &str,
        name: &str,
        args: &Value,
        gated: bool,
    ) -> (&'static str, Option<&'static str>, Result<Value, String>) {
        if !gated || READ_TOOLS.contains(&name) {
            return ("read", None, self.execute(name, args, false, None));
        }
        if name == "request_integration" {
            return self.gate_integration(call_id);
        }
        // A run_command the shell cannot take now (not at an idle prompt) is refused before the approval card: the user is not
        // asked to approve it. The tool checks again when it runs, after the approval.
        if name == "run_command"
            && let Err(e) = self.tools.run_command_precheck()
        {
            return ("refused", None, Err(e));
        }
        // The shell on top now. The card and the submit are both bound to its key.
        let top = self.tools.top_level();
        if name == "send_keys" {
            return self.gate_send_keys(call_id, args, &top);
        }
        // Approve-all skips the policy for run_command. The built-in ungated names run as they always did, without a card.
        // A host tool takes the external flow. Any other name is refused: it is not run and nobody is asked.
        let verdict = match name {
            "run_command" => self.run_command_verdict(&top, args),
            _ if BUILTIN_UNGATED.contains(&name) => return self.run_ungated(name, args),
            _ => return self.gate_external(call_id, name, args, &top),
        };
        let level = (name == "run_command").then_some(top.key);
        match verdict {
            Verdict::Auto(reason) => {
                // The gate skipped the card. A tool that refuses here did not run and the user was never asked.
                let result = self.execute(name, args, true, level);
                (if result.is_ok() { "auto" } else { "refused" }, Some(reason.code()), result)
            }
            Verdict::Ask(reason) => {
                let text = args.get("command").and_then(Value::as_str).map_or_else(|| args.to_string(), str::to_string);
                let approved = self.approvals.ask(call_id, || {
                    self.emit(AgentEvent::ApprovalRequest {
                        call_id: call_id.to_string(),
                        name: name.to_string(),
                        text: text.clone(),
                        display: None,
                        reason: Some(reason.code()),
                        level: top.key,
                        location: top.location.clone(),
                        terminal: self.tools.approval_terminal(),
                    })
                });
                if !approved {
                    let err = format!("{DENIED}: the user did not approve this call (denied, cancelled, or timed out)");
                    return ("denied", Some(reason.code()), Err(err));
                }
                // The user approved, so the decision stays "manual" even if the tool then refuses.
                ("manual", Some(reason.code()), self.execute(name, args, true, level))
            }
        }
    }

    /// `send_keys`: types into the command the agent started (see `approval::send_keys_verdict`). Refused before the card when
    /// the target is wrong, the per-turn cap is reached, or the screen asks for a password (the tool checks these). The card
    /// shows the decoded input. Approve-all covers a shell the app did not integrate only when nested shells follow the local
    /// rules. The approval memory (the first write's approval, the typed line) lives in the gate, per command.
    ///
    /// Best effort, not a security boundary: the typed line is only what the agent sent, and a program may change it.
    fn gate_send_keys(&self, call_id: &str, args: &Value, top: &TopLevel) -> (&'static str, Option<&'static str>, Result<Value, String>) {
        let plan = match KeyPlan::from_args(args) {
            Ok(plan) => plan,
            Err(e) => return ("refused", None, Err(e)),
        };
        let target = match self.tools.send_keys_precheck(&plan) {
            Ok(target) => target,
            Err(e) => return ("refused", None, Err(e)),
        };
        let writes = self.tools.user_writes();
        let follow = self.rules.follow_local_in_nested;
        // A latched command whose screen looks like a shell prompt asks per Enter: the command may have exited to
        // a shell, and typing into a shell by mistake is worse than an extra card. The command-text hint is not a
        // safety signal; this visible-prompt check is the conservative one.
        let shell_like = matches!(
            foreground::classify(&target.command).kind,
            ForegroundKind::Ssh | ForegroundKind::Shell | ForegroundKind::Su | ForegroundKind::ContainerExec
        ) || foreground::looks_like_shell_prompt(&self.tools.get_screen().rows);
        let approve_all = self.approvals.auto_state_across(top.approval, follow) == AutoState::On;
        let (call, next_line) = match target.record {
            Some(record) => {
                let mut memory = self.approvals.send_keys_memory();
                if memory.observe(record, writes) {
                    return ("refused", None, Err(KEYS_USER_TOOK_OVER.to_string()));
                }
                let (lines, next_line) = memory.line(record).after(&plan);
                let call = SendKeysCall {
                    interrupt_only: plan.is_interrupt_only(),
                    has_enter: plan.has_enter(),
                    shell_like,
                    approve_all,
                    latched: memory.latched(record),
                    lines,
                };
                (call, next_line)
            }
            // The agent's line at a continuation has no record, so no latch or typed line applies. Only Ctrl-C alone gets here
            // (see `Core::keys_target`); it is an interrupt, which the verdict approves on its own.
            None => {
                let call = SendKeysCall {
                    interrupt_only: plan.is_interrupt_only(),
                    has_enter: false,
                    shell_like: false,
                    approve_all: false,
                    latched: false,
                    lines: Vec::new(),
                };
                (call, TypedLine::default())
            }
        };
        let display = plan.display();
        match approval::send_keys_verdict(self.policy, &call) {
            Verdict::Auto(reason) => {
                let result = self.execute_send_keys(&plan, target.record, top.key);
                if let (true, Some(record)) = (result.is_ok(), target.record) {
                    self.approvals.send_keys_memory().sent(record, next_line);
                }
                (if result.is_ok() { "auto" } else { "refused" }, Some(reason.code()), result)
            }
            Verdict::Ask(reason) => {
                let approved = self.approvals.ask(call_id, || {
                    self.emit(AgentEvent::ApprovalRequest {
                        call_id: call_id.to_string(),
                        name: "send_keys".to_string(),
                        text: display.clone(),
                        display: Some(display.clone()),
                        reason: Some(reason.code()),
                        level: top.key,
                        location: top.location.clone(),
                        terminal: self.tools.approval_terminal(),
                    })
                });
                if !approved {
                    let err = format!("{DENIED}: the user did not approve this call (denied, cancelled, or timed out)");
                    return ("denied", Some(reason.code()), Err(err));
                }
                // The user approved, so the decision stays "manual" even if the tool then refuses.
                let result = self.execute_send_keys(&plan, target.record, top.key);
                if let (true, Some(record)) = (result.is_ok(), target.record) {
                    let mut memory = self.approvals.send_keys_memory();
                    memory.sent(record, next_line);
                    // A first write the user approved latches the command: its later writes run without a card, until the
                    // user types. The latch uses the keystroke count from before the card, so a keystroke during the card
                    // revokes it.
                    if reason == Reason::SendKeys {
                        memory.approve_first_write(record, writes);
                    }
                }
                ("manual", Some(reason.code()), result)
            }
        }
    }

    /// Types the keys into the command `record` (None: the agent's line at a continuation, Ctrl-C only), bracketed as control
    /// of the shell (see `execute`). The tool checks the target again under its lock, and refuses with nothing sent if the
    /// command changed.
    fn execute_send_keys(&self, plan: &KeyPlan, record: Option<u64>, level: u64) -> Result<Value, String> {
        self.emit(AgentEvent::AgentControl { active: true, terminal: self.tools.terminal_id() });
        let result = self
            .tools
            .send_keys(plan, record, Some(level))
            .and_then(|outcome| serde_json::to_value(outcome).map_err(|e| e.to_string()));
        self.emit(AgentEvent::AgentControl { active: false, terminal: self.tools.terminal_id() });
        result
    }

    /// The verdict for a run_command. Approve-all decides it while it applies to the shell on top, and asks (suspended)
    /// while it was switched on in another shell. Otherwise the policy decides, and a nested shell is told so.
    fn run_command_verdict(&self, top: &TopLevel, args: &Value) -> Verdict {
        match self.approvals.auto_state_across(top.approval, self.rules.follow_local_in_nested) {
            AutoState::On => Verdict::Auto(Reason::ApproveAll),
            AutoState::Suspended => Verdict::Ask(Reason::ApproveAllSuspended),
            AutoState::Off => self.policy.decide("run_command", args, self.policy_nested(top)),
        }
    }

    /// Whether the policy treats the shell on top as nested: a nested level, unless nested shells follow the local rules.
    fn policy_nested(&self, top: &TopLevel) -> bool {
        top.is_nested() && !self.rules.follow_local_in_nested
    }

    /// `request_integration`: integrates the shell in the foreground as a new level. It never uses the command card, and
    /// approve-all does not apply to it. With `integration.agent_requests` = auto it runs at once. Otherwise the user is asked
    /// (`asking`) and the call waits for `answer_integration`. A decline, a cancel or a timeout ends the call with an error
    /// that is not a denial (no DENIED prefix), so the turn goes on: the user is away, and the agent can still work.
    fn gate_integration(&self, call_id: &str) -> (&'static str, Option<&'static str>, Result<Value, String>) {
        let label = match self.tools.integration_precheck() {
            Ok(label) => label,
            Err(refusal) => return ("refused", None, Err(refusal)),
        };
        if self.rules.integrate_without_asking {
            let result = self.run_integration(call_id, &label);
            return (if result.is_ok() { "auto" } else { "refused" }, None, result);
        }
        let answer = self.approvals.integrations().ask(call_id, || {
            self.emit(AgentEvent::Integration {
                call_id: call_id.to_string(),
                phase: "asking",
                label: Some(label.clone()),
                outcome: None,
            })
        });
        if answer != Answer::Yes {
            self.emit(AgentEvent::Integration {
                call_id: call_id.to_string(),
                phase: "done",
                label: None,
                outcome: Some(json!({"outcome": "declined"})),
            });
            // A timeout is not a decline: the user may still have been about to answer. The wording says which it was.
            let err = match answer {
                Answer::TimedOut => format!(
                    "no answer: the user did not respond to the integration request within {} minutes. Do not ask again \
                     in this turn. You can still read it with get_screen, or ask the user in your reply.",
                    APPROVAL_TIMEOUT.as_secs().div_ceil(60)
                ),
                _ => "declined: the user did not integrate this shell (declined or cancelled). Do not ask again in this turn. \
                      You can still read it with get_screen, or ask the user in your reply."
                    .to_string(),
            };
            return ("denied", None, Err(err));
        }
        // The user accepted, so the decision stays "manual" even if the handshake then fails.
        ("manual", None, self.run_integration(call_id, &label))
    }

    /// The handshake for `request_integration`, bracketed by its `running` and `done` events. The result is what the model
    /// reads: the text of an integrated shell, or the error that says what to do next.
    fn run_integration(&self, call_id: &str, label: &str) -> Result<Value, String> {
        self.emit(AgentEvent::Integration {
            call_id: call_id.to_string(),
            phase: "running",
            label: Some(label.to_string()),
            outcome: None,
        });
        let outcome = self.tools.integrate_shell();
        self.emit(AgentEvent::Integration {
            call_id: call_id.to_string(),
            phase: "done",
            label: None,
            outcome: serde_json::to_value(&outcome).ok(),
        });
        integration_result(&outcome)
    }

    /// A name in `BUILTIN_UNGATED`: no card and no policy, as it always ran.
    fn run_ungated(&self, name: &str, args: &Value) -> (&'static str, Option<&'static str>, Result<Value, String>) {
        let result = self.execute(name, args, true, None);
        (if result.is_ok() { "auto" } else { "refused" }, None, result)
    }

    /// A tool the attached host owns (core/external_tools). A name no host owns is refused, not run, with no card. A
    /// disabled tool (`Never`) is refused the same way. Otherwise, as for run_command: approve-all runs it without a card,
    /// or asks (suspended) when it was switched on in another shell; else the host's approval runs it (`Auto`) or asks (`Ask`).
    /// A denial is `DENIED`, so the turn stops, as it does for a denied run_command. The shell is not involved, so the
    /// agent is not marked in control. The host owns its own timeouts.
    fn gate_external(&self, call_id: &str, name: &str, args: &Value, top: &TopLevel) -> (&'static str, Option<&'static str>, Result<Value, String>) {
        let Some((host, cancel)) = self.external.filter(|(host, _)| host.owns(name)) else {
            return ("refused", None, Err(format!("unknown tool `{name}`")));
        };
        let approval = host.approval(name);
        if approval == ExternalApproval::Never {
            return (
                "refused",
                None,
                Err(format!("tool disabled: `{name}` is turned off (Settings > MCP, or the MCP servers button next to the message box)")),
            );
        }
        let verdict = match self.approvals.auto_state_across(top.approval, self.rules.follow_local_in_nested) {
            AutoState::On => Verdict::Auto(Reason::ApproveAll),
            AutoState::Suspended => Verdict::Ask(Reason::ApproveAllSuspended),
            AutoState::Off if approval == ExternalApproval::Auto => Verdict::Auto(Reason::ExternalTool),
            AutoState::Off => Verdict::Ask(Reason::ExternalTool),
        };
        match verdict {
            Verdict::Auto(reason) => {
                let result = Self::execute_external(host, cancel, name, args);
                (if result.is_ok() { "auto" } else { "refused" }, Some(reason.code()), result)
            }
            Verdict::Ask(reason) => {
                let shown = host.display(name, args);
                let text = serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string());
                let approved = self.approvals.ask(call_id, || {
                    self.emit(AgentEvent::ApprovalRequest {
                        call_id: call_id.to_string(),
                        name: name.to_string(),
                        text: text.clone(),
                        display: Some(format!("{}: {}", shown.server, shown.tool)),
                        reason: Some(reason.code()),
                        level: top.key,
                        location: top.location.clone(),
                        terminal: self.tools.approval_terminal(),
                    })
                });
                if !approved {
                    let err = format!("{DENIED}: the user did not approve this call (denied, cancelled, or timed out)");
                    return ("denied", Some(reason.code()), Err(err));
                }
                // The user approved, so the decision stays "manual" even if the call then fails.
                ("manual", Some(reason.code()), Self::execute_external(host, cancel, name, args))
            }
        }
    }

    /// Runs one host call. The text it returns is what the model reads, after the agent loop projects it.
    fn execute_external(host: &dyn ExternalToolHost, cancel: &TurnCancel, name: &str, args: &Value) -> Result<Value, String> {
        host.call(name, args.clone(), cancel).map(Value::String)
    }

    /// Calls the tool. For the calls that act on the shell, the agent is in control from before the call until after it.
    /// `level` is the shell the call was approved for (see `AgentTools::run_command`).
    fn execute(&self, name: &str, args: &Value, gated: bool, level: Option<u64>) -> Result<Value, String> {
        let controls_shell = gated && matches!(name, "run_command" | "send_keys");
        if controls_shell {
            self.emit(AgentEvent::AgentControl { active: true, terminal: self.tools.terminal_id() });
        }
        let result = self.tools.call(name, args, level);
        if controls_shell {
            self.emit(AgentEvent::AgentControl { active: false, terminal: self.tools.terminal_id() });
        }
        // The user sees that their typed text was cleared, so the command's clean line is not a surprise.
        if name == "run_command" && result.as_ref().is_ok_and(|v| v["typed_text_cleared"] == json!(true)) {
            self.emit(AgentEvent::Notice { text: "Cleared text you had typed at the prompt.".into() });
        }
        result
    }
}

/// One user message as an agent gets it: its text and its attachments (core/chat/attachments). A message without
/// attachments is `UserMessage::text`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserMessage {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl UserMessage {
    pub fn text(text: &str) -> Self {
        UserMessage { text: text.to_string(), attachments: Vec::new() }
    }
}

pub trait Agent {
    /// Handles one user message. Replies and tool activity go out through `ctx`.
    fn respond(&mut self, message: &UserMessage, ctx: &AgentCtx<'_>);
}

/// Runs one turn and always ends it with `Done`.
pub fn run_turn(agent: &mut dyn Agent, message: &UserMessage, ctx: &AgentCtx<'_>) {
    run_reply(agent, message, ctx);
    ctx.emit(AgentEvent::Done);
}

/// Runs the reply of one turn, without `Done`: the caller saves the history and ends the turn first, then emits `Done`
/// (see the agent thread in lib.rs). A panic in the agent is caught and not rethrown: a notice says the reply stopped,
/// so the caller still reaches its `Done`. The panic message itself is printed by the panic hook.
pub fn run_reply(agent: &mut dyn Agent, message: &UserMessage, ctx: &AgentCtx<'_>) {
    let replied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| agent.respond(message, ctx)));
    if replied.is_err() {
        ctx.emit(AgentEvent::Notice { text: "The reply stopped because of an internal error. Ask again.".into() });
    }
}

/// Deterministic keyword rules over the tools. No network, no model.
pub struct MockAgent;

const HELP: &str = "I can tell you the last command and how it ended (\"what was the last command\"), \
describe the screen (\"what do you see\"), tell you the directory (\"where am I\"), or run a command \
once you approve it (\"run `pwd`\").";

impl Agent for MockAgent {
    /// The mock answers the text only; attachments are not looked at.
    fn respond(&mut self, message: &UserMessage, ctx: &AgentCtx<'_>) {
        let text = message.text.trim();
        // ASCII lowercasing keeps byte offsets equal to those in `text`.
        let lower = text.to_ascii_lowercase();
        if let Some(cmd) = run_request(text, &lower) {
            return run_and_report(ctx, &cmd);
        }
        if ["last command", "what happened", "why did it fail"].iter().any(|k| lower.contains(k)) {
            return last_command(ctx);
        }
        if lower.contains("screen") || lower.contains("what do you see") {
            return screen(ctx);
        }
        if lower.contains("where am i") || lower.contains("cwd") {
            return where_am_i(ctx);
        }
        ctx.say(HELP);
    }
}

/// "please run `cmd`" anywhere in the message, or "run cmd" at the start.
fn run_request(text: &str, lower: &str) -> Option<String> {
    const PLEASE: &str = "please run `";
    if let Some(start) = lower.find(PLEASE) {
        let rest = &text[start + PLEASE.len()..];
        return Some(rest.split('`').next().unwrap_or_default().trim().to_string());
    }
    if lower.starts_with("run ") {
        return Some(text[4..].trim().trim_matches('`').trim().to_string());
    }
    None
}

fn run_and_report(ctx: &AgentCtx<'_>, cmd: &str) {
    if cmd.is_empty() {
        ctx.say("Tell me what to run, for example: run `pwd`.");
        return;
    }
    match ctx.call_tool("run_command", json!({"command": cmd})) {
        Ok(v) => ctx.say(outcome_text(cmd, &v)),
        Err(e) if e.starts_with(USER_TEXT_CODE) => {
            ctx.say("I can't run that: you have text typed at the prompt. Clear it (Ctrl-C) and ask again.")
        }
        Err(e) if e.starts_with(DENIED) => {
            ctx.say(format!("I did not run `{cmd}`: it was not approved (denied, cancelled, or timed out)."))
        }
        Err(e) => ctx.say(format!("I did not run `{cmd}`: {e}.")),
    }
}

/// The chat text for a `run_command` result that came back (not an error). Only a shell in the Running state is
/// described as still running. A note the tools attached (for example the shell-exited note) follows the outcome on
/// its own line, as in the stored history (see chat/project `run_command_text`).
fn outcome_text(cmd: &str, v: &Value) -> String {
    let text = match v["outcome"].as_str() {
        Some("finished") => {
            let r = &v["record"];
            format!(
                "Ran `{cmd}`: exit code {}. Output: {}.",
                code_text(&r["exit_code"]),
                output_text(r["output"].as_str().unwrap_or_default())
            )
        }
        Some("running") if !v["record_id"].is_null() => format!(
            "`{cmd}` is still running after the wait. It keeps running in the terminal; ask for the last command once it finishes."
        ),
        Some("running") => format!(
            "`{cmd}` has not started after the wait (shell state: {}). Ask for the last command to see whether it ran.",
            v["state"].as_str().unwrap_or("unknown")
        ),
        Some("not_run") if v["reason"] == "abandoned" => format!(
            "`{cmd}` did not run: the shell went back to the prompt without executing it (the input was cancelled or incomplete)."
        ),
        Some("not_run") if v["reason"] == "cancelled" => format!(
            "I stopped waiting for `{cmd}` because you cancelled it. If it had already been sent to the shell, it keeps running there; Ctrl-C in the terminal stops it."
        ),
        Some("not_run") => format!(
            "`{cmd}` did not run yet: the shell is waiting for the rest of a multi-line command (an unclosed quote or backslash). Cancel it with send_keys Ctrl-C (no id), or press Ctrl-C in the terminal, then ask again."
        ),
        _ => format!("I got an unexpected result for `{cmd}`."),
    };
    match v["note"].as_str() {
        Some(note) if !note.is_empty() => format!("{text}\n{note}"),
        _ => text,
    }
}

fn last_command(ctx: &AgentCtx<'_>) {
    let last = ctx
        .read_tool("list_commands", json!({"n": 1}))
        .ok()
        .and_then(|v| v.as_array().and_then(|a| a.last().cloned()));
    let Some(id) = last.and_then(|c| c["id"].as_u64()) else {
        ctx.say("No command has finished in this session yet.");
        return;
    };
    let view = match ctx.read_tool("get_command", json!({"id": id, "limit": 2000})) {
        Ok(v) => v,
        Err(e) => return ctx.say(format!("I could not read the last command: {e}.")),
    };
    let observer_ok = ctx.read_tool("get_screen", json!({})).ok().is_some_and(|s| s["observer_status"] == "ok");
    let cwd = match &view["cwd"] {
        Value::Null => "unknown".to_string(),
        c => c["path"].as_str().unwrap_or("?").to_string(),
    };
    ctx.say(format!(
        "Last command: `{}` (source: {}). Exit code {}. Directory: {}. Output: {}. Observer status: {}.",
        view["command"].as_str().unwrap_or_default(),
        view["source"]["kind"].as_str().unwrap_or("unknown"),
        code_text(&view["exit_code"]),
        cwd,
        output_text(view["output"].as_str().unwrap_or_default()),
        if observer_ok { "ok" } else { "desynced, so the output may be incomplete" },
    ));
}

fn screen(ctx: &AgentCtx<'_>) {
    match ctx.read_tool("get_screen", json!({})) {
        Ok(v) => {
            let rows: Vec<&str> = v["rows"]
                .as_array()
                .map(|r| r.iter().filter_map(Value::as_str).filter(|r| !r.trim().is_empty()).collect())
                .unwrap_or_default();
            let alt = if v["alternate_screen"].as_bool() == Some(true) { " (alternate screen)" } else { "" };
            ctx.say(format!("The screen{alt} shows:\n{}", rows.join("\n")));
        }
        Err(e) => ctx.say(format!("I could not read the screen: {e}.")),
    }
}

fn where_am_i(ctx: &AgentCtx<'_>) {
    match ctx.read_tool("get_cwd", json!({})) {
        Ok(Value::Null) => ctx.say("I don't know the working directory yet."),
        Ok(c) => ctx.say(format!("You are in {}.", c["path"].as_str().unwrap_or("?"))),
        Err(e) => ctx.say(format!("I could not read the directory: {e}.")),
    }
}

fn code_text(v: &Value) -> String {
    v.as_i64().map_or_else(|| "unknown".to_string(), |c| c.to_string())
}

fn output_text(out: &str) -> String {
    match out.lines().collect::<Vec<_>>().as_slice() {
        [] => "(none)".to_string(),
        [only] => format!("\"{only}\""),
        [first, .., last] => format!("first line \"{first}\", last line \"{last}\""),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::thread;

    use super::*;
    use crate::core::approval::{MAX_AUTO_PER_TURN, RegexPolicy};
    use crate::core::keys::KeyPlan;
    use crate::core::foreground::ForegroundKind;
    use crate::core::observer::{InputState, IntegrationStatus, ObserverStatus};
    use crate::core::record::{Cwd, RecordSummary};
    use crate::core::session::IntegrateOutcome;
    use crate::core::settings::{ApprovalMode, ApprovalSettings};
    use crate::core::tools::{CommandView, FileTarget, RunOutcome, ScreenView, SendKeysOutcome, SendTarget, TopLevel, WaitView};

    /// Records every tool call the agent manages to reach. Nothing here touches a shell.
    #[derive(Default)]
    struct Recorder {
        reached: Mutex<Vec<String>>,
        /// The `expected_level` each `run_command` call reached the tools with.
        bound_levels: Mutex<Vec<Option<u64>>>,
        /// What `run_command_precheck` returns as an error. None means the precheck passes.
        precheck: Option<String>,
        /// When set, a `run_command` result says the user's typed text was cleared (`typed_text_cleared`).
        typed_cleared: bool,
        /// What `foreground` reports. None means nothing runs in the foreground.
        foreground: Option<Foreground>,
        /// The shell on top. The default is the local shell; a test can change it between calls.
        top: Mutex<TopLevel>,
        /// What `get_screen` reports as its rows. Empty by default (no prompt).
        screen_rows: Mutex<Vec<String>>,
        /// When set, every `call` fails with this error after it is recorded.
        call_error: Option<String>,
        /// What `integration_precheck` refuses with. None means it passes (the shell is `ssh h`).
        integration_refusal: Option<String>,
        /// What `integrate_shell` returns. None means an integrated shell.
        integrate_outcome: Mutex<Option<IntegrateOutcome>>,
        /// How many times the handshake was run.
        integrate_calls: Mutex<usize>,
        /// The command `send_keys` targets (what `send_keys_precheck` reports). None: no command of the agent is running.
        keys_target: Mutex<Option<SendTarget>>,
        /// The user's keystroke count (what `user_writes` reports).
        user_writes: Mutex<u64>,
        /// Every `send_keys` that reached the tools.
        keys_reached: Mutex<Vec<KeysCall>>,
        /// What `fs_target` resolves a file call's `terminal` argument to. None: the default fallback, like a
        /// single session (no per-call scope).
        fs_target: Mutex<Option<Result<FileTarget, String>>>,
    }

    impl Recorder {
        fn reached(&self) -> Vec<String> {
            self.reached.lock().unwrap().clone()
        }

        fn set_top(&self, top: TopLevel) {
            *self.top.lock().unwrap() = top;
        }
    }

    /// A `send_keys` that reached the fake: its display, the record and the level it was bound to.
    type KeysCall = (String, Option<u64>, Option<u64>);

    /// A nested shell on top, as the session reports it: its key and the command that started it.
    fn nested(key: u64, label: &str) -> TopLevel {
        TopLevel { key, approval: AutoScope::shell(key), location: Some(label.to_string()), ..TopLevel::default() }
    }

    impl AgentTools for Recorder {
        fn list_commands(&self, _n: usize) -> Vec<RecordSummary> {
            Vec::new()
        }
        fn get_command(&self, _id: u64, _offset: usize, _limit: usize) -> Result<CommandView, String> {
            Err("not used".into())
        }
        fn get_screen(&self) -> ScreenView {
            ScreenView {
                rows: self.screen_rows.lock().unwrap().clone(),
                cursor: (0, 0),
                alternate_screen: false,
                size: (24, 80),
                state: InputState::Prompt,
                observer_status: ObserverStatus::Ok,
                integration_status: IntegrationStatus::Live,
                foreground: None,
                location: None,
                history: None,
            }
        }
        fn get_cwd(&self) -> Option<Cwd> {
            None
        }
        fn run_command(&self, _command: &str, _wait: Duration, _expected: Option<u64>) -> Result<RunOutcome, String> {
            Err("not used".into())
        }
        fn wait(&self, _seconds: u64, _ignore_updates: bool, _record: Option<u64>) -> Result<WaitView, String> {
            Err("not used".into())
        }
        fn send_keys_precheck(&self, _plan: &KeyPlan) -> Result<SendTarget, String> {
            self.keys_target.lock().unwrap().clone().ok_or_else(|| "nothing is running; use run_command".to_string())
        }
        fn user_writes(&self) -> u64 {
            *self.user_writes.lock().unwrap()
        }
        fn send_keys(&self, plan: &KeyPlan, record: Option<u64>, level: Option<u64>) -> Result<SendKeysOutcome, String> {
            self.reached.lock().unwrap().push("send_keys".to_string());
            self.keys_reached.lock().unwrap().push((plan.display(), record, level));
            match &self.call_error {
                Some(e) => Err(e.clone()),
                None => Ok(SendKeysOutcome::Sent {
                    bytes: 0,
                    keys: plan.key_names(),
                    text: plan.text.clone(),
                    state: InputState::Running,
                    screen_tail: Vec::new(),
                }),
            }
        }
        fn run_command_precheck(&self) -> Result<(), String> {
            self.precheck.clone().map_or(Ok(()), Err)
        }
        fn foreground(&self) -> Option<Foreground> {
            self.foreground.clone()
        }
        fn top_level(&self) -> TopLevel {
            self.top.lock().unwrap().clone()
        }
        fn fs_target(&self, _args: &Value) -> Result<Option<FileTarget>, String> {
            self.fs_target.lock().unwrap().clone().transpose()
        }
        fn integration_precheck(&self) -> Result<String, String> {
            self.integration_refusal.clone().map_or(Ok("ssh h".to_string()), Err)
        }
        fn integrate_shell(&self) -> IntegrateOutcome {
            *self.integrate_calls.lock().unwrap() += 1;
            self.integrate_outcome.lock().unwrap().clone().unwrap_or_else(integrated)
        }
        fn call(&self, name: &str, _args: &Value, expected_level: Option<u64>) -> Result<Value, String> {
            self.reached.lock().unwrap().push(name.to_string());
            if name == "run_command" {
                self.bound_levels.lock().unwrap().push(expected_level);
            }
            match &self.call_error {
                Some(e) => Err(e.clone()),
                None if name == "run_command" && self.typed_cleared => Ok(json!({"ok": true, "typed_text_cleared": true})),
                None => Ok(json!({"ok": true})),
            }
        }
    }

    /// `(name, decision, ok)` of every ToolResult, in order.
    fn decisions(log: &Mutex<Vec<AgentEvent>>) -> Vec<(String, &'static str, bool)> {
        log.lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolResult { name, decision, ok, .. } => Some((name.clone(), *decision, *ok)),
                _ => None,
            })
            .collect()
    }

    fn named(name: &str, decision: &'static str, ok: bool) -> (String, &'static str, bool) {
        (name.to_string(), decision, ok)
    }

    fn steer_item(id: u64, text: &str) -> SteerItem {
        SteerItem { id, text: text.into(), attachments: Vec::new() }
    }

    #[test]
    fn a_steer_is_accepted_only_while_the_mailbox_is_open() {
        let steer = Steer::default();
        assert!(!steer.accept(steer_item(1, "too early"), SteerMode::All), "no turn yet");
        steer.open();
        assert!(steer.accept(steer_item(2, "during"), SteerMode::All));
        assert!(steer.pending());
        // The loop's last check: the waiting steer is taken and the mailbox stays open for the next one.
        assert_eq!(steer.take_or_close().map(|batch| batch.len()), Some(1));
        assert!(steer.is_open());
        // Nothing waits: the check closes the mailbox, and a later message is refused.
        assert_eq!(steer.take_or_close(), None);
        assert!(!steer.is_open());
        assert!(!steer.accept(steer_item(3, "after the end"), SteerMode::All));
    }

    #[test]
    fn closing_returns_what_is_still_waiting_and_refuses_the_rest() {
        let steer = Steer::default();
        steer.open();
        steer.accept(steer_item(1, "a"), SteerMode::All);
        steer.accept(steer_item(2, "b"), SteerMode::All);
        let left: Vec<u64> = steer.close_and_take().iter().map(|item| item.id).collect();
        assert_eq!(left, vec![1, 2]);
        assert!(!steer.is_open());
        assert!(steer.close_and_take().is_empty(), "a second close finds nothing");
        assert!(!steer.accept(steer_item(3, "late"), SteerMode::All));
    }

    #[test]
    fn withdraw_is_true_only_while_the_message_still_waits() {
        let steer = Steer::default();
        steer.open();
        steer.accept(steer_item(1, "a"), SteerMode::All);
        assert!(steer.withdraw(1));
        assert!(!steer.withdraw(1), "already withdrawn");
        steer.accept(steer_item(2, "b"), SteerMode::All);
        assert_eq!(steer.take().iter().map(|item| item.id).collect::<Vec<_>>(), vec![2]);
        assert!(!steer.withdraw(2), "already taken into the turn");
    }

    #[test]
    fn mode_one_takes_the_first_message_and_all_takes_every_one() {
        let steer = Steer::default();
        steer.open();
        steer.accept(steer_item(1, "a"), SteerMode::One);
        steer.accept(steer_item(2, "b"), SteerMode::One);
        assert_eq!(steer.take().iter().map(|item| item.id).collect::<Vec<_>>(), vec![1]);
        assert_eq!(steer.take().iter().map(|item| item.id).collect::<Vec<_>>(), vec![2]);
        assert!(steer.take().is_empty());
        // The latest accepted message sets the mode.
        steer.accept(steer_item(3, "c"), SteerMode::One);
        steer.accept(steer_item(4, "d"), SteerMode::All);
        assert_eq!(steer.take().iter().map(|item| item.id).collect::<Vec<_>>(), vec![3, 4]);
        assert_eq!(SteerMode::parse("one"), Ok(SteerMode::One));
        assert_eq!(SteerMode::parse("all"), Ok(SteerMode::All));
        assert!(SteerMode::parse("some").is_err());
    }

    #[test]
    fn steer_events_use_the_wire_names() {
        let wire = |e: AgentEvent| serde_json::to_value(&e).unwrap();
        assert_eq!(
            wire(AgentEvent::SteerInjected { ids: vec![4, 5], text: "a\n\nb".into(), attachments: vec![json!({"kind": "file", "name": "n.txt", "bytes": 3})] }),
            json!({"type": "steer_injected", "ids": [4, 5], "text": "a\n\nb", "attachments": [{"kind": "file", "name": "n.txt", "bytes": 3}]})
        );
        assert_eq!(wire(AgentEvent::SteerReturned { ids: vec![4] }), json!({"type": "steer_returned", "ids": [4]}));
    }

    /// The terminal of a control or an approval card is on the wire only when the chat has two or more (`Some`).
    #[test]
    fn the_terminal_is_on_the_wire_only_when_it_is_set() {
        let wire = |e: AgentEvent| serde_json::to_value(&e).unwrap();
        assert_eq!(
            wire(AgentEvent::AgentControl { active: true, terminal: None }),
            json!({"type": "agent_control", "active": true})
        );
        assert_eq!(
            wire(AgentEvent::AgentControl { active: false, terminal: Some("t2".into()) }),
            json!({"type": "agent_control", "active": false, "terminal": "t2"})
        );
        let card = |terminal: Option<&str>| AgentEvent::ApprovalRequest {
            call_id: "c1".into(),
            name: "run_command".into(),
            text: "pwd".into(),
            display: None,
            reason: None,
            level: 0,
            location: None,
            terminal: terminal.map(str::to_string),
        };
        assert_eq!(
            wire(card(None)),
            json!({"type": "approval_request", "call_id": "c1", "name": "run_command", "text": "pwd", "level": 0})
        );
        assert_eq!(
            wire(card(Some("t1"))),
            json!({"type": "approval_request", "call_id": "c1", "name": "run_command", "text": "pwd", "level": 0, "terminal": "t1"})
        );
    }

    #[test]
    fn serialized_events_use_the_wire_names() {
        let wire = |e: AgentEvent| serde_json::to_value(&e).unwrap();
        assert_eq!(
            wire(AgentEvent::ApprovalRequest {
                call_id: "c1".into(),
                name: "run_command".into(),
                text: "pwd".into(),
                display: None,
                reason: None,
                level: 0,
                location: None,
                terminal: None,
            }),
            json!({"type": "approval_request", "call_id": "c1", "name": "run_command", "text": "pwd", "level": 0})
        );
        // A nested card names its shell's label.
        assert_eq!(
            wire(AgentEvent::ApprovalRequest {
                call_id: "c1".into(),
                name: "run_command".into(),
                text: "pwd".into(),
                display: None,
                reason: Some("nested_level"),
                level: 2,
                location: Some("ssh ubuntu@lidia".into()),
                terminal: None,
            }),
            json!({"type": "approval_request", "call_id": "c1", "name": "run_command", "text": "pwd", "reason": "nested_level", "level": 2, "location": "ssh ubuntu@lidia"})
        );
        assert_eq!(
            wire(AgentEvent::ToolResult {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: false,
                decision: "denied",
                reason: None,
                result: json!({"error": "x"}),
            }),
            json!({"type": "tool_result", "call_id": "c1", "name": "run_command", "ok": false, "decision": "denied", "result": {"error": "x"}})
        );
        // A reason is sent as its code, next to the decision.
        assert_eq!(
            wire(AgentEvent::ApprovalRequest {
                call_id: "c1".into(),
                name: "run_command".into(),
                text: "ls | wc".into(),
                display: None,
                reason: Some("gate_chars"),
                level: 0,
                location: None,
                terminal: None,
            }),
            json!({"type": "approval_request", "call_id": "c1", "name": "run_command", "text": "ls | wc", "reason": "gate_chars", "level": 0})
        );
        assert_eq!(
            wire(AgentEvent::ToolResult {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: true,
                decision: "auto",
                reason: Some("rule"),
                result: json!({"ok": true}),
            }),
            json!({"type": "tool_result", "call_id": "c1", "name": "run_command", "ok": true, "decision": "auto", "reason": "rule", "result": {"ok": true}})
        );
        assert_eq!(wire(AgentEvent::TextDelta { text: "Hel".into() }), json!({"type": "text_delta", "text": "Hel"}));
        assert_eq!(wire(AgentEvent::ReasoningDelta { text: "Let me".into() }), json!({"type": "reasoning_delta", "text": "Let me"}));
        assert_eq!(wire(AgentEvent::Notice { text: "Using project instructions from /r/AGENTS.md".into() }), json!({"type": "notice", "text": "Using project instructions from /r/AGENTS.md"}));
        assert_eq!(wire(AgentEvent::Thinking { active: true }), json!({"type": "thinking", "active": true}));
        assert_eq!(wire(AgentEvent::ReplyDiscarded), json!({"type": "reply_discarded"}));
        assert_eq!(wire(AgentEvent::Done), json!({"type": "done"}));
        assert_eq!(
            wire(AgentEvent::TodoUpdate {
                items: vec![Todo { content: "fix it".into(), status: crate::core::chat::todo::TodoStatus::InProgress }],
            }),
            json!({"type": "todo_update", "items": [{"content": "fix it", "status": "in_progress"}]})
        );
    }

    #[test]
    fn decision_is_read_for_read_tools() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.read_tool("get_screen", json!({})).is_ok());
        assert!(ctx.call_tool("get_cwd", json!({})).is_ok());
        assert_eq!(decisions(&log), [named("get_screen", "read", true), named("get_cwd", "read", true)]);
    }

    /// `wait` is a read tool: it goes through `read_tool` with the "read" decision, and never shows an approval card.
    #[test]
    fn wait_is_a_read_tool_and_never_asks_for_approval() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.read_tool("wait", json!({"seconds": 1})).is_ok());
        assert_eq!(decisions(&log), [named("wait", "read", true)]);
        assert_eq!(tools.reached(), ["wait"]);
        assert!(!log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ApprovalRequest { .. })));
    }

    #[test]
    fn decision_is_manual_when_the_user_approves() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        // The card's emit runs after the call is registered, so the answer is already waiting when `ask` reads it.
        let emit = |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, name, .. } = &ev {
                assert_eq!(name, "run_command", "the card names the tool");
                assert!(gate.decide(call_id, true));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        assert_eq!(decisions(&log), [named("run_command", "manual", true)]);
        assert_eq!(tools.reached(), ["run_command"]);
    }

    /// A run_command that cleared the user's typed text says so in the chat, once.
    #[test]
    fn a_run_that_cleared_typed_text_emits_one_notice() {
        let tools = Recorder { typed_cleared: true, ..Default::default() };
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        let notices: Vec<String> = log
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Notice { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(notices, ["Cleared text you had typed at the prompt."]);
    }

    #[test]
    fn decision_is_auto_when_auto_approve_skips_the_card() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        assert_eq!(decisions(&log), [named("run_command", "auto", true)]);
        assert!(!log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ApprovalRequest { .. })));
    }

    #[test]
    fn decision_is_denied_when_nobody_approves_and_the_error_says_so() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("run_command", json!({"command": "pwd"})).expect_err("timed out");
        assert!(err.starts_with(DENIED), "{err}");
        assert_eq!(decisions(&log), [named("run_command", "denied", false)]);
        assert!(tools.reached().is_empty());
    }

    #[test]
    fn decision_is_refused_when_the_precheck_refuses_without_a_card() {
        let tools = Recorder { precheck: Some("prompt_has_user_text: typed".into()), ..Default::default() };
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("run_command", json!({"command": "pwd"})).expect_err("refused");
        assert!(!err.starts_with(DENIED), "a precheck refusal is not a denial: {err}");
        assert_eq!(decisions(&log), [named("run_command", "refused", false)]);
        assert!(!log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ApprovalRequest { .. })));
    }

    #[test]
    fn decision_is_refused_when_auto_approved_tool_refuses_and_manual_when_approved_tool_refuses() {
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);

        // Auto-approve skipped the card, then the tool refused: the user never saw it, so it is "refused".
        let tools = Recorder { call_error: Some("shell is busy".into()), ..Default::default() };
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("run_command", json!({"command": "pwd"})).expect_err("tool error");
        assert!(!err.starts_with(DENIED), "{err}");
        assert_eq!(decisions(&log), [named("run_command", "refused", false)]);

        // The user approved, then the tool refused: the approval happened, so it stays "manual".
        log.lock().unwrap().clear();
        let tools = Recorder { call_error: Some("shell is busy".into()), ..Default::default() };
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let emit = |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, .. } = &ev {
                assert!(gate.decide(call_id, true));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_err());
        assert_eq!(decisions(&log), [named("run_command", "manual", false)]);
    }

    #[test]
    fn cancel_turn_cancels_the_token_and_denies_pending_approvals() {
        let slot: Mutex<Option<Arc<TurnCancel>>> = Mutex::new(None);
        let gate = ApprovalGate::new();
        // No turn running: harmless, and repeatable.
        cancel_turn(&slot, &gate);
        cancel_turn(&slot, &gate);

        let token = Arc::new(TurnCancel::new());
        *slot.lock().unwrap() = Some(token.clone());
        let approved = thread::scope(|s| {
            let (tx, rx) = mpsc::channel();
            let gate_ref = &gate;
            // The waiter reports once its request is registered, so the cancel finds it pending.
            let waiter = s.spawn(move || gate_ref.ask("pending-call", move || tx.send(()).unwrap()));
            rx.recv().unwrap();
            cancel_turn(&slot, &gate);
            waiter.join().unwrap()
        });
        assert!(!approved, "a cancelled approval must count as a denial");
        assert!(token.is_cancelled());
        cancel_turn(&slot, &gate);
        assert!(token.is_cancelled());
        assert!(!gate.decide("pending-call", true), "the cancelled request is no longer pending");
    }

    #[test]
    fn read_tool_refuses_write_tools_without_reaching_the_backend() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let emit = |_: AgentEvent| {};
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.read_tool("run_command", json!({"command": "pwd"})).is_err());
        assert!(ctx.read_tool("send_keys", json!({"bytes": [13]})).is_err());
        assert!(tools.reached().is_empty(), "a write tool reached the backend: {:?}", tools.reached());
        assert!(ctx.read_tool("get_screen", json!({})).is_ok());
        assert_eq!(tools.reached(), vec!["get_screen".to_string()]);
    }

    #[test]
    fn call_tool_never_reaches_the_backend_without_approval() {
        let tools = Recorder::default();
        // No one answers, so the request times out and counts as a denial.
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let emit = |_: AgentEvent| {};
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"bytes": [13]})).is_err());
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_err());
        assert!(tools.reached().is_empty(), "an unapproved call reached the backend: {:?}", tools.reached());
    }

    #[test]
    fn call_tool_skips_approval_for_read_tools() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let emit = |_: AgentEvent| {};
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("get_cwd", json!({})).is_ok());
        assert_eq!(tools.reached(), vec!["get_cwd".to_string()]);
    }

    /// One label per event, so the order of the calls and the control bracket can be checked in one go.
    fn labels(log: &Mutex<Vec<AgentEvent>>) -> Vec<String> {
        log.lock()
            .unwrap()
            .iter()
            .map(|e| match e {
                AgentEvent::ToolCall { name, .. } => format!("call {name}"),
                AgentEvent::ToolResult { name, .. } => format!("result {name}"),
                AgentEvent::ApprovalRequest { .. } => "approval".to_string(),
                AgentEvent::AgentControl { active, .. } => format!("control {active}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn agent_control_sits_between_an_approved_shell_call_and_its_result() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        assert_eq!(labels(&log), ["call run_command", "control true", "control false", "result run_command"]);
    }

    #[test]
    fn agent_control_is_never_sent_for_read_tools_or_unapproved_calls() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.read_tool("get_screen", json!({})).is_ok());
        assert!(ctx.call_tool("get_cwd", json!({})).is_ok());
        // Nobody answers: the approval times out and the call never reaches the tools.
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_err());
        assert!(labels(&log).iter().all(|l| !l.starts_with("control")), "{:?}", labels(&log));
        assert_eq!(tools.reached(), vec!["get_screen".to_string(), "get_cwd".to_string()]);
    }

    /// `(name, decision, reason)` of every ToolResult, in order.
    /// An emit that answers every approval card with `answer` and logs every event.
    fn answering<'a>(gate: &'a ApprovalGate, log: &'a Mutex<Vec<AgentEvent>>, answer: bool) -> impl Fn(AgentEvent) + 'a {
        move |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, .. } = &ev {
                assert!(gate.decide(call_id, answer));
            }
            log.lock().unwrap().push(ev);
        }
    }

    /// The approval cards of a log: `(name, text, display)` of each.
    fn cards(log: &Mutex<Vec<AgentEvent>>) -> Vec<(String, String, Option<String>)> {
        log.lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ApprovalRequest { name, text, display, .. } => Some((name.clone(), text.clone(), display.clone())),
                _ => None,
            })
            .collect()
    }

    fn target(record: u64, command: &str) -> Option<SendTarget> {
        Some(SendTarget { record: Some(record), command: command.to_string() })
    }

    /// The first write to a command asks; later writes to it run without a card (the latch).
    #[test]
    fn send_keys_first_write_asks_then_the_command_is_latched() {
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = target(7, "cat");
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"text": "ls"})).is_ok());
        assert!(ctx.call_tool("send_keys", json!({"text": " -l", "keys": ["Enter"]})).is_ok());
        assert_eq!(
            reasons(&log),
            [("send_keys".to_string(), "manual", Some("send_keys")), ("send_keys".to_string(), "auto", Some("latched"))]
        );
        assert_eq!(cards(&log).len(), 1, "only the first write showed a card");
        assert_eq!(tools.keys_reached.lock().unwrap().len(), 2);
    }

    /// The card shows the decoded input, names the tool, and carries the shell it is for.
    #[test]
    fn the_send_keys_card_shows_the_decoded_input() {
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = target(7, "cat");
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, false);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"text": "echo hi", "keys": ["Enter"]})).is_err());
        assert_eq!(cards(&log), [("send_keys".to_string(), "echo hi⏎".to_string(), Some("echo hi⏎".to_string()))]);
        assert_eq!(decisions(&log), [named("send_keys", "denied", false)]);
        assert!(tools.keys_reached.lock().unwrap().is_empty(), "a denied call sends nothing");
    }

    /// Ctrl-C alone is an interrupt of the agent's own command: auto, in every mode, with no card.
    #[test]
    fn ctrl_c_alone_is_auto_in_every_mode() {
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = target(7, "sleep 30");
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, false);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"keys": ["Ctrl-C"]})).is_ok());
        assert_eq!(reasons(&log), [("send_keys".to_string(), "auto", Some("interrupt"))]);
        assert!(cards(&log).is_empty());
        assert_eq!(tools.keys_reached.lock().unwrap().len(), 1);
    }

    /// At the agent's continuation the target has no record. Ctrl-C alone still goes through as an interrupt, and it reaches
    /// the tools with no record id.
    #[test]
    fn ctrl_c_at_a_continuation_has_no_record_and_is_auto() {
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = Some(SendTarget { record: None, command: String::new() });
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, false);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"keys": ["Ctrl-C"]})).is_ok());
        assert_eq!(reasons(&log), [("send_keys".to_string(), "auto", Some("interrupt"))]);
        assert!(cards(&log).is_empty());
        let reached = tools.keys_reached.lock().unwrap().clone();
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].1, None, "the call reached the tools with no record id");
    }

    /// Latches are per command: a new command asks again.
    #[test]
    fn a_latch_belongs_to_one_command() {
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = target(7, "cat");
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"text": "a"})).is_ok());
        *tools.keys_target.lock().unwrap() = target(8, "cat");
        assert!(ctx.call_tool("send_keys", json!({"text": "b"})).is_ok());
        assert_eq!(
            reasons(&log),
            [("send_keys".to_string(), "manual", Some("send_keys")), ("send_keys".to_string(), "manual", Some("send_keys"))]
        );
    }

    /// In a shell the app did not integrate, every Enter asks, latched or not. Approve-all covers it only when nested shells
    /// follow the local rules.
    #[test]
    fn an_enter_in_an_unintegrated_shell_asks_every_time_and_approve_all_follows_the_rules() {
        let tools = Recorder::default();
        tools.set_top(nested(1, "ssh ubuntu@lidia"));
        *tools.keys_target.lock().unwrap() = target(7, "ssh ubuntu@lidia");
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let enter = |text: &str| json!({"text": text, "keys": ["Enter"]});
        assert!(ctx.call_tool("send_keys", enter("echo hi")).is_ok());
        assert!(ctx.call_tool("send_keys", enter("echo two")).is_ok());
        gate.set_auto_approve(true, AutoScope::shell(0));
        assert!(ctx.call_tool("send_keys", enter("echo three")).is_ok(), "approve-all without follow still asks");
        let follow = AgentCtx::new(&tools, &gate, &emit).with_rules(TurnRules { follow_local_in_nested: true, ..TurnRules::default() });
        assert!(follow.call_tool("send_keys", enter("echo four")).is_ok());
        assert_eq!(
            reasons(&log),
            [
                ("send_keys".to_string(), "manual", Some("unintegrated_shell")),
                ("send_keys".to_string(), "manual", Some("unintegrated_shell")),
                ("send_keys".to_string(), "manual", Some("unintegrated_shell")),
                ("send_keys".to_string(), "auto", Some("approve_all")),
            ]
        );
    }

    /// A latched command whose screen looks like a shell prompt asks per Enter: the command may have exited to a
    /// shell, so the latch no longer means the agent owns the input.
    #[test]
    fn a_latched_enter_asks_when_the_screen_looks_like_a_shell_prompt() {
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = target(7, "cat");
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"text": "first"})).is_ok());
        *tools.screen_rows.lock().unwrap() = vec!["dev@host:~$".to_string()];
        assert!(ctx.call_tool("send_keys", json!({"text": "ls", "keys": ["Enter"]})).is_ok());
        assert_eq!(
            reasons(&log),
            [
                ("send_keys".to_string(), "manual", Some("send_keys")),
                ("send_keys".to_string(), "manual", Some("unintegrated_shell")),
            ]
        );
    }

    /// A line that a deny rule or the hard gate refuses asks with that reason, and nothing is sent unless the user approves.
    #[test]
    fn a_deny_rule_or_the_hard_gate_stops_a_typed_line() {
        let policy = RegexPolicy::new(&ApprovalSettings {
            mode: ApprovalMode::Regex,
            allow: Vec::new(),
            deny: vec!["echo .*".to_string()],
            ..Default::default()
        })
        .expect("the rules compile");
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = target(7, "cat");
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, false);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        assert!(ctx.call_tool("send_keys", json!({"text": "echo hi", "keys": ["Enter"]})).is_err());
        assert!(ctx.call_tool("send_keys", json!({"text": "sudo ls", "keys": ["Enter"]})).is_err());
        assert_eq!(
            reasons(&log),
            [("send_keys".to_string(), "denied", Some("deny_rule")), ("send_keys".to_string(), "denied", Some("gate_denylist"))]
        );
        assert!(tools.keys_reached.lock().unwrap().is_empty());
    }

    /// The user typing after an approval revokes the latch: the next call is refused once, and the one after it asks again.
    #[test]
    fn user_typing_revokes_the_latch_once_and_the_next_call_asks_again() {
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = target(7, "cat");
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"text": "x"})).is_ok());
        *tools.user_writes.lock().unwrap() += 1;
        let refused = ctx.call_tool("send_keys", json!({"text": "y"})).expect_err("refused once");
        assert!(refused.contains("the user typed into the terminal since your last write"), "{refused}");
        assert!(ctx.call_tool("send_keys", json!({"text": "z"})).is_ok());
        assert_eq!(
            reasons(&log),
            [
                ("send_keys".to_string(), "manual", Some("send_keys")),
                ("send_keys".to_string(), "refused", None),
                ("send_keys".to_string(), "manual", Some("send_keys")),
            ]
        );
    }

    /// No command of the agent's, or bad arguments: refused before the card, so the user is not asked.
    #[test]
    fn a_call_with_no_target_or_bad_arguments_is_refused_before_the_card() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("send_keys", json!({"text": "x"})).is_err());
        *tools.keys_target.lock().unwrap() = target(7, "cat");
        assert!(ctx.call_tool("send_keys", json!({"text": "a\nb"})).is_err());
        assert!(ctx.call_tool("send_keys", json!({})).is_err());
        assert!(ctx.call_tool("send_keys", json!({"keys": ["Hyper"]})).is_err());
        assert!(cards(&log).is_empty(), "no card for a refused call");
        assert_eq!(
            reasons(&log),
            [
                ("send_keys".to_string(), "refused", None),
                ("send_keys".to_string(), "refused", None),
                ("send_keys".to_string(), "refused", None),
                ("send_keys".to_string(), "refused", None),
            ]
        );
        assert!(tools.keys_reached.lock().unwrap().is_empty());
    }

    fn reasons(log: &Mutex<Vec<AgentEvent>>) -> Vec<(String, &'static str, Option<&'static str>)> {
        log.lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolResult { name, decision, reason, .. } => Some((name.clone(), *decision, *reason)),
                _ => None,
            })
            .collect()
    }

    fn regex_policy(allow: &[&str]) -> RegexPolicy {
        let approval = ApprovalSettings {
            mode: ApprovalMode::Regex,
            allow: allow.iter().map(|s| s.to_string()).collect(),
            deny: Vec::new(),
            ..Default::default()
        };
        RegexPolicy::new(&approval).expect("the rules compile")
    }

    #[test]
    fn a_regex_rule_runs_a_call_without_a_card_and_the_result_says_why() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let policy = regex_policy(&["echo .*"]);
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        assert!(ctx.call_tool("run_command", json!({"command": "echo hi"})).is_ok());
        assert!(ctx.read_tool("get_screen", json!({})).is_ok());
        assert_eq!(
            reasons(&log),
            [("run_command".to_string(), "auto", Some("rule")), ("get_screen".to_string(), "read", None)]
        );
        assert!(!log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ApprovalRequest { .. })));
        assert_eq!(tools.reached(), ["run_command", "get_screen"]);
    }

    #[test]
    fn a_gated_command_asks_with_the_gate_reason_and_is_manual_when_approved() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        // The rule would match, but the hard gate refuses the pipe first.
        let policy = regex_policy(&[".*"]);
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, reason, .. } = &ev {
                assert_eq!(*reason, Some("gate_chars"));
                assert!(gate.decide(call_id, true));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        assert!(ctx.call_tool("run_command", json!({"command": "ls | wc"})).is_ok());
        assert_eq!(reasons(&log), [("run_command".to_string(), "manual", Some("gate_chars"))]);
        assert_eq!(tools.reached(), ["run_command"]);
    }

    #[test]
    fn a_call_nobody_answers_is_denied_with_its_reason_and_never_reaches_the_tools() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let policy = regex_policy(&["echo .*"]);
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        let err = ctx.call_tool("run_command", json!({"command": "git status"})).expect_err("timed out");
        assert!(err.starts_with(DENIED), "{err}");
        assert_eq!(reasons(&log), [("run_command".to_string(), "denied", Some("no_rule"))]);
        assert!(tools.reached().is_empty());
    }

    #[test]
    fn approve_all_skips_the_policy_for_run_command_and_for_send_keys_in_the_shell_it_is_on() {
        let tools = Recorder::default();
        *tools.keys_target.lock().unwrap() = Some(SendTarget { record: Some(7), command: "cat".into() });
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        // No rules: the policy would ask for everything, and the gate would refuse the pipe.
        let policy = regex_policy(&[]);
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        assert!(ctx.call_tool("run_command", json!({"command": "ls | wc"})).is_ok());
        assert!(ctx.call_tool("send_keys", json!({"text": "x"})).is_ok());
        assert_eq!(
            reasons(&log),
            [("run_command".to_string(), "auto", Some("approve_all")), ("send_keys".to_string(), "auto", Some("approve_all"))]
        );
        let asked_for_run_command = log
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalRequest { name, .. } if name == "run_command"));
        assert!(!asked_for_run_command, "approve-all showed a card for run_command");
        assert_eq!(tools.reached(), ["run_command", "send_keys"]);
    }

    #[test]
    fn the_ninth_automatic_call_in_a_turn_asks_with_auto_cap() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let policy = regex_policy(&["echo .*"]);
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, reason, .. } = &ev {
                assert_eq!(*reason, Some("auto_cap"));
                assert!(gate.decide(call_id, true));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        for n in 0..MAX_AUTO_PER_TURN {
            assert!(ctx.call_tool("run_command", json!({"command": format!("echo {n}")})).is_ok());
        }
        assert!(ctx.call_tool("run_command", json!({"command": "echo over"})).is_ok());
        let got = reasons(&log);
        assert_eq!(got.len(), MAX_AUTO_PER_TURN + 1);
        assert!(got[..MAX_AUTO_PER_TURN].iter().all(|(_, d, r)| *d == "auto" && *r == Some("rule")), "{got:?}");
        assert_eq!(got[MAX_AUTO_PER_TURN], ("run_command".to_string(), "manual", Some("auto_cap")));
        assert_eq!(tools.reached().len(), MAX_AUTO_PER_TURN + 1);
    }

    /// "still running" only for a command that has started (it has a record id). Otherwise the state is named; not-run
    /// outcomes say why.
    #[test]
    fn run_command_outcomes_are_described_truthfully() {
        let text = |v: Value| outcome_text("sleep 30", &v);
        assert_eq!(
            text(json!({"outcome": "running", "record_id": 4, "state": "running"})),
            "`sleep 30` is still running after the wait. It keeps running in the terminal; ask for the last command once it finishes."
        );
        let submitted = text(json!({"outcome": "running", "record_id": null, "state": "submitted"}));
        assert!(!submitted.contains("still running"), "{submitted}");
        assert!(submitted.contains("shell state: submitted"), "{submitted}");
        let abandoned = text(json!({"outcome": "not_run", "reason": "abandoned"}));
        assert!(abandoned.contains("did not run") && abandoned.contains("went back to the prompt"), "{abandoned}");
        let waiting = text(json!({"outcome": "not_run", "reason": "waiting_for_input"}));
        assert!(waiting.contains("waiting for the rest") && waiting.contains("send_keys Ctrl-C"), "{waiting}");
        assert!(!waiting.contains("still running"), "{waiting}");
        let cancelled = text(json!({"outcome": "not_run", "reason": "cancelled"}));
        assert!(cancelled.contains("you cancelled it") && cancelled.contains("keeps running"), "{cancelled}");
        assert!(!cancelled.contains("waiting for the rest"), "{cancelled}");
        // A finished result that carries the shell-exited note keeps the base line and appends the note on its own
        // line (see chat/project `run_command_text`). An empty note adds nothing.
        let exited = text(json!({"outcome": "finished", "record": {"exit_code": null, "output": ""}, "note": "The shell exited while this command ran."}));
        assert!(exited.contains("Ran `sleep 30`: exit code unknown. Output: (none)."), "{exited}");
        assert!(exited.ends_with("\nThe shell exited while this command ran."), "{exited}");
        let bare = text(json!({"outcome": "finished", "record": {"exit_code": 0, "output": "hi"}}));
        assert_eq!(bare, "Ran `sleep 30`: exit code 0. Output: \"hi\".", "{bare}");
        let empty_note = text(json!({"outcome": "finished", "record": {"exit_code": 0, "output": "hi"}, "note": ""}));
        assert_eq!(empty_note, bare, "{empty_note}");
    }

    /// The context reads the hint from its tools each time it is asked: the agent loop asks once per model call.
    #[test]
    fn the_context_reports_the_tools_foreground_hint() {
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let emit = |_: AgentEvent| {};
        let plain = Recorder::default();
        assert_eq!(AgentCtx::new(&plain, &gate, &emit).foreground(), None);
        let ssh = Recorder {
            foreground: Some(Foreground { kind: ForegroundKind::Ssh, command: "ssh h".into() }),
            ..Default::default()
        };
        let ctx = AgentCtx::new(&ssh, &gate, &emit);
        assert_eq!(ctx.foreground().map(|f| f.command), Some("ssh h".to_string()));
        assert_eq!(ctx.foreground().map(|f| f.kind), Some(ForegroundKind::Ssh));
    }

    #[test]
    fn on_drop_runs_when_the_body_panics() {
        let ran = std::cell::Cell::new(false);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = OnDrop::new(|| ran.set(true));
            panic!("turn crashed");
        }));
        assert!(result.is_err());
        assert!(ran.get(), "the guard did not run while the panic unwound");
    }

    /// The card is for the shell on top: its key, and its label when it is a nested shell. The approved command carries the
    /// same key to the tools, so the submit can be bound to it.
    #[test]
    fn the_card_and_the_approved_call_carry_the_level_they_were_made_for() {
        let tools = Recorder::default();
        tools.set_top(nested(3, "ssh ubuntu@lidia"));
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let cards = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, level, location, .. } = &ev {
                cards.lock().unwrap().push((*level, location.clone()));
                assert!(gate.decide(call_id, true));
            }
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        assert_eq!(*cards.lock().unwrap(), [(3, Some("ssh ubuntu@lidia".to_string()))]);
        assert_eq!(*tools.bound_levels.lock().unwrap(), [Some(3)]);
    }

    /// The local shell's card has key 0 and no location, and the call is bound to key 0.
    #[test]
    fn a_local_call_is_bound_to_the_local_level() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let emit = |_: AgentEvent| {};
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        assert_eq!(*tools.bound_levels.lock().unwrap(), [Some(0)]);
    }

    /// Approve-all switched on at the local level does not run commands in a nested shell: they ask, with the suspended
    /// reason. Back on the local shell it applies again.
    #[test]
    fn approve_all_is_suspended_in_a_nested_shell_and_resumes_after_the_pop() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);

        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        tools.set_top(nested(1, "ssh h"));
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_err(), "nobody answers the card");
        tools.set_top(TopLevel::default());
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());

        assert_eq!(
            reasons(&log),
            [
                ("run_command".to_string(), "auto", Some("approve_all")),
                ("run_command".to_string(), "denied", Some("approve_all_suspended")),
                ("run_command".to_string(), "auto", Some("approve_all")),
            ]
        );
        assert_eq!(*tools.bound_levels.lock().unwrap(), [Some(0), Some(0)], "the suspended call never reached the tools");
    }

    /// Approve-all switched on inside a nested shell does not carry into a later nested shell with another key.
    #[test]
    fn approve_all_switched_on_in_a_nested_shell_does_not_carry_to_the_next_one() {
        let tools = Recorder::default();
        tools.set_top(nested(1, "ssh a"));
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(1));
        assert_eq!(gate.auto_state(AutoScope::shell(1)), AutoState::On);
        assert_eq!(gate.auto_state(AutoScope::shell(2)), AutoState::Suspended, "a new level with a new key");
        assert_eq!(gate.auto_state(AutoScope::shell(0)), AutoState::Suspended);

        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        tools.set_top(nested(2, "ssh b"));
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_err());
        assert_eq!(
            reasons(&log),
            [
                ("run_command".to_string(), "auto", Some("approve_all")),
                ("run_command".to_string(), "denied", Some("approve_all_suspended")),
            ]
        );
        gate.set_auto_approve(false, AutoScope::shell(0));
        assert_eq!(gate.auto_state(AutoScope::shell(1)), AutoState::Off);
    }

    /// Bypass belongs to one terminal tab. Another tab is Off before any bypass and Suspended after (with or without
    /// `follow`); inside the owning tab, nested shell levels are On only with `follow`.
    #[test]
    fn approve_all_is_scoped_to_one_terminal_tab() {
        let tab1 = AutoScope { tab: 1, level: 0 };
        let tab2 = AutoScope { tab: 2, level: 0 };
        let tab2_nested = AutoScope { tab: 2, level: 1 };
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        assert_eq!(gate.auto_state(tab1), AutoState::Off);
        assert_eq!(gate.auto_state_across(tab1, true), AutoState::Off);

        gate.set_auto_approve(true, tab2);
        assert_eq!(gate.auto_state(tab2), AutoState::On);
        assert_eq!(gate.auto_state_across(tab2, false), AutoState::On);
        assert_eq!(gate.auto_state_across(tab2_nested, false), AutoState::Suspended);
        assert_eq!(gate.auto_state_across(tab2_nested, true), AutoState::On);
        assert_eq!(gate.auto_state(tab1), AutoState::Suspended);
        assert_eq!(gate.auto_state_across(tab1, false), AutoState::Suspended);
        assert_eq!(gate.auto_state_across(tab1, true), AutoState::Suspended);
    }

    /// Tool calls read the terminal's approval tab from `TopLevel.approval`, not from the shared shell level key.
    #[test]
    fn a_call_in_another_tab_does_not_get_this_tabs_bypass() {
        let tools = Recorder::default();
        tools.set_top(TopLevel { approval: AutoScope { tab: 2, level: 0 }, ..TopLevel::default() });
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope { tab: 1, level: 0 });
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_err(), "the other tab asks");
        assert_eq!(reasons(&log), [("run_command".to_string(), "denied", Some("approve_all_suspended"))]);
        gate.set_auto_approve(true, AutoScope { tab: 2, level: 0 });
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok(), "the owning tab runs without a card");
        assert_eq!(reasons(&log)[1], ("run_command".to_string(), "auto", Some("approve_all")));
    }

    /// A regex allow rule runs a command on the local shell, and asks with `nested_level` in a nested one. The rule's
    /// verdict is what the card says, and nothing runs when nobody approves.
    #[test]
    fn a_regex_rule_asks_in_a_nested_shell_with_the_nested_reason() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let policy = regex_policy(&["echo .*"]);
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        assert!(ctx.call_tool("run_command", json!({"command": "echo local"})).is_ok());

        tools.set_top(nested(1, "ssh h"));
        let err = ctx.call_tool("run_command", json!({"command": "echo remote"})).expect_err("asks");
        assert!(err.starts_with(DENIED), "{err}");
        assert_eq!(
            reasons(&log),
            [
                ("run_command".to_string(), "auto", Some("rule")),
                ("run_command".to_string(), "denied", Some("nested_level")),
            ]
        );
        assert_eq!(tools.reached(), ["run_command"], "the nested call never reached the tools");
    }

    /// The card names the nested reason, and approving it runs the call bound to that level.
    #[test]
    fn an_approved_nested_call_is_bound_to_its_level() {
        let tools = Recorder::default();
        tools.set_top(nested(4, "ssh h"));
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let policy = regex_policy(&["echo .*"]);
        let reasons_shown = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, reason, .. } = &ev {
                reasons_shown.lock().unwrap().push(*reason);
                assert!(gate.decide(call_id, true));
            }
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        assert!(ctx.call_tool("run_command", json!({"command": "echo hi"})).is_ok());
        assert_eq!(*reasons_shown.lock().unwrap(), [Some("nested_level")]);
        assert_eq!(*tools.bound_levels.lock().unwrap(), [Some(4)]);
    }

    /// A deny rule still asks first, and in a nested shell its reason is the deny rule's, not the nested one.
    #[test]
    fn a_deny_rule_keeps_its_reason_in_a_nested_shell() {
        let tools = Recorder::default();
        tools.set_top(nested(1, "ssh h"));
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let approval = ApprovalSettings {
            mode: ApprovalMode::Regex,
            allow: vec![".*".into()],
            deny: vec!["cargo .*".into()],
            ..Default::default()
        };
        let policy = RegexPolicy::new(&approval).expect("the rules compile");
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy);
        assert!(ctx.call_tool("run_command", json!({"command": "cargo test"})).is_err());
        assert_eq!(reasons(&log), [("run_command".to_string(), "denied", Some("deny_rule"))]);
    }

    // ---------- request_integration and the turn rules ----------

    fn integrated() -> IntegrateOutcome {
        IntegrateOutcome::Integrated {
            key: 1,
            label: "ssh h".into(),
            sh: "bash".into(),
            user: Some("tester".into()),
            host: Some("127.0.0.1".into()),
        }
    }

    /// The phases of the integration events, in order, with whether each carries a label and its outcome.
    fn integration_events(log: &Mutex<Vec<AgentEvent>>) -> Vec<(&'static str, bool, Option<Value>)> {
        log.lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Integration { phase, label, outcome, .. } => Some((*phase, label.is_some(), outcome.clone())),
                _ => None,
            })
            .collect()
    }

    fn phases(log: &Mutex<Vec<AgentEvent>>) -> Vec<&'static str> {
        integration_events(log).into_iter().map(|e| e.0).collect()
    }

    /// With auto, the shell is integrated at once: no card, no question, and the result is the integrated text.
    #[test]
    fn request_integration_with_auto_runs_without_asking() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let rules = TurnRules { integrate_without_asking: true, ..TurnRules::default() };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_rules(rules);
        let result = ctx.call_tool("request_integration", json!({})).expect("integrated");
        assert_eq!(result, json!("Integrated ssh h (bash as tester@127.0.0.1). You can now use run_command in this shell."));
        assert_eq!(*tools.integrate_calls.lock().unwrap(), 1);
        assert_eq!(phases(&log), ["running", "done"], "no asking event");
        assert!(!log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ApprovalRequest { .. })));
        assert_eq!(decisions(&log), [named("request_integration", "auto", true)]);
    }

    /// Without auto the user is asked first. The answer is given in the emit callback: the ask is registered before its event
    /// goes out, so an answer given there is already waiting.
    #[test]
    fn request_integration_asks_first_and_runs_when_accepted() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::Integration { call_id, phase: "asking", label, .. } = &ev {
                assert_eq!(label.as_deref(), Some("ssh h"));
                assert!(gate.integrations().decide(call_id, true));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("request_integration", json!({})).is_ok());
        assert_eq!(phases(&log), ["asking", "running", "done"]);
        assert_eq!(*tools.integrate_calls.lock().unwrap(), 1);
        assert_eq!(decisions(&log), [named("request_integration", "manual", true)]);
    }

    /// A declined ask is refused: the handshake never runs, the decision is "denied", and the error says what the agent can
    /// do instead. It is not a DENIED error, so the turn does not stop (see the agent loop's tests).
    #[test]
    fn a_declined_integration_never_integrates_and_is_not_a_denial_error() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::Integration { call_id, phase: "asking", .. } = &ev {
                assert!(gate.integrations().decide(call_id, false));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("request_integration", json!({})).expect_err("declined");
        assert!(!err.starts_with(DENIED), "a declined integration must not stop the turn: {err}");
        assert!(err.starts_with("declined: the user did not integrate this shell"), "{err}");
        assert!(err.contains("Do not ask again in this turn") && err.contains("get_screen"), "{err}");
        assert_eq!(*tools.integrate_calls.lock().unwrap(), 0);
        assert_eq!(phases(&log), ["asking", "done"]);
        assert_eq!(integration_events(&log)[1].2, Some(json!({"outcome": "declined"})));
        assert_eq!(decisions(&log), [named("request_integration", "denied", false)]);
    }

    /// A cancel while the dialog is open declines it. It does not stop the turn.
    #[test]
    fn a_cancelled_integration_ask_is_declined() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if matches!(ev, AgentEvent::Integration { phase: "asking", .. }) {
                gate.cancel_all();
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("request_integration", json!({})).expect_err("cancelled");
        assert!(err.starts_with("declined: "), "{err}");
        assert!(!err.starts_with(DENIED), "{err}");
        assert_eq!(phases(&log), ["asking", "done"]);
        assert_eq!(*tools.integrate_calls.lock().unwrap(), 0);
    }

    /// An ask nobody answers in time is not a decline: the error says there was no answer, and gives the wait in minutes.
    /// The decision is still "denied", and it does not stop the turn.
    #[test]
    fn an_unanswered_integration_ask_says_no_answer_not_declined() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(30));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("request_integration", json!({})).expect_err("timed out");
        assert!(err.starts_with("no answer: the user did not respond to the integration request within 2 minutes."), "{err}");
        assert!(!err.contains("declined"), "{err}");
        assert!(!err.starts_with(DENIED), "{err}");
        assert_eq!(*tools.integrate_calls.lock().unwrap(), 0);
        assert_eq!(phases(&log), ["asking", "done"]);
        assert_eq!(decisions(&log), [named("request_integration", "denied", false)]);
    }

    /// The approval mode the environment note reads: manual by default (the default policy asks every call), approve-all on
    /// the shell it was switched on in, and suspended in another shell level.
    #[test]
    fn the_approval_mode_is_manual_then_approve_all_here_or_suspended_elsewhere() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let emit = |_: AgentEvent| {};
        assert_eq!(AgentCtx::new(&tools, &gate, &emit).approval_mode(), RunApproval::Manual);
        gate.set_auto_approve(true, AutoScope::shell(0));
        assert_eq!(AgentCtx::new(&tools, &gate, &emit).approval_mode(), RunApproval::ApproveAll);
        gate.set_auto_approve(true, AutoScope::shell(1));
        assert_eq!(AgentCtx::new(&tools, &gate, &emit).approval_mode(), RunApproval::ApproveAllSuspended);
        // A policy that uses the saved rules (any policy but the manual one) reads as rules.
        struct Rules;
        impl ApprovalPolicy for Rules {
            fn decide(&self, _tool: &str, _args: &Value, _nested: bool) -> Verdict {
                Verdict::Ask(Reason::ManualMode)
            }
        }
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&Rules);
        assert_eq!(ctx.approval_mode(), RunApproval::Rules);
    }

    /// Approve-all is for commands: it does not answer an integration ask.
    #[test]
    fn approve_all_does_not_integrate_a_shell() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::Integration { call_id, phase: "asking", .. } = &ev {
                assert!(gate.integrations().decide(call_id, false));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("request_integration", json!({})).is_err());
        assert_eq!(phases(&log), ["asking", "done"], "approve-all still asks");
        assert_eq!(*tools.integrate_calls.lock().unwrap(), 0);
    }

    /// A refused precheck is an error with no card and no question, and the handshake does not run.
    #[test]
    fn a_refused_integration_never_asks_and_says_why() {
        let tools = Recorder { integration_refusal: Some("cannot integrate the shell now: nothing".into()), ..Recorder::default() };
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("request_integration", json!({})).expect_err("refused");
        assert_eq!(err, "cannot integrate the shell now: nothing");
        assert!(phases(&log).is_empty());
        assert_eq!(*tools.integrate_calls.lock().unwrap(), 0);
        assert_eq!(decisions(&log), [named("request_integration", "refused", false)]);
    }

    /// Accepted, then the handshake fails: the user did approve, so the decision stays manual, and the result is an error that
    /// is not a denial.
    #[test]
    fn a_failed_handshake_after_acceptance_stays_manual_and_is_an_error() {
        let tools = Recorder { integrate_outcome: Mutex::new(Some(IntegrateOutcome::Timeout)), ..Recorder::default() };
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::Integration { call_id, phase: "asking", .. } = &ev {
                assert!(gate.integrations().decide(call_id, true));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("request_integration", json!({})).expect_err("timed out");
        assert!(!err.starts_with(DENIED), "{err}");
        assert!(err.contains("timed out") && err.contains("request_integration again"), "{err}");
        assert_eq!(decisions(&log), [named("request_integration", "manual", false)]);
    }

    /// The result of an integration the user accepted: the outcome and the events carry the label on the asking and running
    /// phases only.
    #[test]
    fn the_integration_events_carry_the_label_and_the_outcome() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::Integration { call_id, phase: "asking", .. } = &ev {
                assert!(gate.integrations().decide(call_id, true));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("request_integration", json!({})).is_ok());
        let events = integration_events(&log);
        assert_eq!(events[0], ("asking", true, None));
        assert_eq!(events[1], ("running", true, None));
        assert_eq!(events[2].0, "done");
        assert!(!events[2].1, "done carries no label");
        assert_eq!(events[2].2.as_ref().and_then(|o| o.get("outcome")), Some(&json!("integrated")));
    }

    /// The wire form: the type is `integration_request` (not the session's `integration` status event), and the optional
    /// fields are left out when absent.
    #[test]
    fn the_integration_event_serializes_with_its_phase_and_optional_fields() {
        let asking = AgentEvent::Integration {
            call_id: "call-9".into(),
            phase: "asking",
            label: Some("ssh h".into()),
            outcome: None,
        };
        assert_eq!(
            serde_json::to_value(&asking).unwrap(),
            json!({"type": "integration_request", "call_id": "call-9", "phase": "asking", "label": "ssh h"})
        );
        let done = AgentEvent::Integration { call_id: "call-9".into(), phase: "done", label: None, outcome: Some(json!({"outcome": "declined"})) };
        assert_eq!(
            serde_json::to_value(&done).unwrap(),
            json!({"type": "integration_request", "call_id": "call-9", "phase": "done", "outcome": {"outcome": "declined"}})
        );
    }

    /// With approval nested = same as local, an allow rule runs a command in a nested shell without a card, as it does on the
    /// local shell. The reason is the rule.
    #[test]
    fn an_allow_rule_runs_in_a_nested_shell_when_nested_follows_local() {
        let tools = Recorder::default();
        tools.set_top(nested(1, "ssh h"));
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let policy = regex_policy(&["echo .*"]);
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let rules = TurnRules { follow_local_in_nested: true, ..TurnRules::default() };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy).with_rules(rules);
        assert!(ctx.call_tool("run_command", json!({"command": "echo remote"})).is_ok());
        assert_eq!(reasons(&log), [("run_command".to_string(), "auto", Some("rule"))]);
        assert_eq!(tools.reached(), ["run_command"]);
    }

    /// Following the local rules does not loosen the floor: the hard gate and the deny rules still refuse in a nested shell.
    #[test]
    fn the_hard_gate_and_deny_rules_still_apply_when_nested_follows_local() {
        let tools = Recorder::default();
        tools.set_top(nested(1, "ssh h"));
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let policy = RegexPolicy::new(&ApprovalSettings {
            mode: ApprovalMode::Regex,
            allow: vec![".*".into()],
            deny: vec!["cargo .*".into()],
            ..ApprovalSettings::default()
        })
        .expect("rules compile");
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let rules = TurnRules { follow_local_in_nested: true, ..TurnRules::default() };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_policy(&policy).with_rules(rules);
        assert!(ctx.call_tool("run_command", json!({"command": "sudo ls"})).is_err());
        assert!(ctx.call_tool("run_command", json!({"command": "cargo test"})).is_err());
        assert_eq!(
            reasons(&log),
            [
                ("run_command".to_string(), "denied", Some("gate_denylist")),
                ("run_command".to_string(), "denied", Some("deny_rule")),
            ]
        );
        assert!(tools.reached().is_empty(), "nothing reached the tools");
    }

    /// Approve-all switched on in the local shell applies in a nested shell when nested follows local. Without that setting it
    /// is suspended there, as before.
    #[test]
    fn approve_all_carries_into_a_nested_shell_when_nested_follows_local() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        tools.set_top(nested(1, "ssh h"));

        let follow = AgentCtx::new(&tools, &gate, &emit).with_rules(TurnRules { follow_local_in_nested: true, ..TurnRules::default() });
        assert!(follow.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        assert_eq!(reasons(&log), [("run_command".to_string(), "auto", Some("approve_all"))]);

        let asking = AgentCtx::new(&tools, &gate, &emit);
        assert!(asking.call_tool("run_command", json!({"command": "pwd"})).is_err());
        assert_eq!(reasons(&log)[1], ("run_command".to_string(), "denied", Some("approve_all_suspended")));
        assert_eq!(tools.reached(), ["run_command"]);
    }

    // ---------- ask_user clarification questions ----------

    fn question_args() -> Value {
        json!({"questions": [{"question": "Which capa?", "header": "Capa",
            "options": [{"label": "a", "description": "first"}, {"label": "b"}]}]})
    }

    /// The `QuestionRequest` events of a log: the call id and the questions each carries.
    fn question_requests(log: &Mutex<Vec<AgentEvent>>) -> Vec<(String, Vec<questions::Question>)> {
        log.lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::QuestionRequest { call_id, questions } => Some((call_id.clone(), questions.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_question_request_serializes_with_its_call_and_questions() {
        let event = AgentEvent::QuestionRequest {
            call_id: "call-3".into(),
            questions: questions::parse(&question_args()).unwrap(),
        };
        let wire = serde_json::to_value(&event).unwrap();
        assert_eq!(wire["type"], "question_request");
        assert_eq!(wire["call_id"], "call-3");
        assert_eq!(wire["questions"][0]["id"], "q1");
        assert_eq!(wire["questions"][0]["options"][0]["label"], "a");
    }

    /// An answered question is a read result the model sees: no approval card, no shell bracket, no error.
    #[test]
    fn an_answered_question_is_a_read_result() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_secs(5));
        let log = Mutex::new(Vec::new());
        // The ask is registered before its event goes out, so an answer given there is already waiting.
        let emit = |ev: AgentEvent| {
            if let AgentEvent::QuestionRequest { call_id, questions } = &ev {
                assert_eq!(questions.len(), 1);
                let answers = vec![questions::AnswerInput {
                    question_id: "q1".into(),
                    selected: vec![1],
                    other: None,
                    skipped: false,
                }];
                assert!(gate.questions().decide(call_id, answers).is_ok());
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let result = ctx.ask_user(&question_args()).expect("answered");
        assert_eq!(
            result,
            json!({"answers": [{"question_id": "q1", "question": "Which capa?", "header": "Capa",
                "status": "answered", "selected": ["b"]}]})
        );
        assert_eq!(question_requests(&log).len(), 1);
        assert_eq!(decisions(&log), [named("ask_user", "read", true)]);
        assert!(!log.lock().unwrap().iter().any(|e| matches!(
            e, AgentEvent::ApprovalRequest { .. } | AgentEvent::AgentControl { .. } | AgentEvent::Integration { .. }
        )));
        assert!(tools.reached().is_empty(), "a question never reaches the backend: {:?}", tools.reached());
    }

    /// An invalid call is the one error: it reports like any tool error and never asks the user.
    #[test]
    fn an_invalid_question_is_an_error_without_a_card() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_secs(5));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.ask_user(&json!({"questions": []})).expect_err("no questions");
        assert!(!err.starts_with(DENIED), "an invalid question is not a denial: {err}");
        assert_eq!(decisions(&log), [named("ask_user", "read", false)]);
        assert!(question_requests(&log).is_empty(), "an invalid call never asks");
    }

    /// A question nobody answers is a timed-out result, not an error: the turn goes on.
    #[test]
    fn an_unanswered_question_times_out_as_a_result() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(30));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let result = ctx.ask_user(&question_args()).expect("a timeout is still a result");
        assert_eq!(result["answers"][0]["status"], "timed_out");
        assert_eq!(decisions(&log), [named("ask_user", "read", true)]);
    }

    /// Cancelling while the question waits settles it as cancelled, like Ctrl-C does through `cancel_all`.
    #[test]
    fn a_cancelled_question_is_a_cancelled_result() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_secs(5));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if matches!(ev, AgentEvent::QuestionRequest { .. }) {
                gate.cancel_all();
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let result = ctx.ask_user(&question_args()).expect("a cancel is still a result");
        assert_eq!(result["answers"][0]["status"], "cancelled");
        assert_eq!(decisions(&log), [named("ask_user", "read", true)]);
    }

    /// The gates do not answer each other: an approval answer cannot settle a question, and a question answer cannot
    /// settle an approval. The commands (`approve_tool`, `answer_questions`) only call these, so they fail the same way.
    #[test]
    fn approvals_and_questions_do_not_answer_each_other() {
        let gate = ApprovalGate::with_timeout(Duration::from_secs(5));
        let stored = questions::parse(&question_args()).unwrap();
        thread::scope(|s| {
            let gate_ref = &gate;
            let (question_tx, question_rx) = mpsc::channel();
            let question_waiter = s.spawn(move || {
                gate_ref.questions().ask("q-call", stored.clone(), move || question_tx.send(()).unwrap())
            });
            question_rx.recv().unwrap();
            assert!(!gate.decide("q-call", true), "an approval answer cannot settle a question");
            assert!(!gate.integrations().decide("q-call", true));
            let answers = vec![questions::AnswerInput {
                question_id: "q1".into(),
                selected: vec![0],
                other: None,
                skipped: false,
            }];
            assert!(gate.questions().decide("q-call", answers).is_ok());
            assert_eq!(question_waiter.join().unwrap()["answers"][0]["status"], "answered");

            let (approval_tx, approval_rx) = mpsc::channel();
            let approval_waiter = s.spawn(move || gate_ref.ask("a-call", move || approval_tx.send(()).unwrap()));
            approval_rx.recv().unwrap();
            assert!(gate_ref.questions().decide("a-call", Vec::new()).is_err(), "a question answer cannot settle an approval");
            gate_ref.cancel_all();
            assert!(!approval_waiter.join().unwrap(), "the cancelled approval counts as denied");
            assert!(gate_ref.questions().decide("a-call", Vec::new()).is_err());
        });
    }

    // External tools (core/external_tools): the gate for a tool a host owns, and for a name nobody owns.

    use crate::core::external_tools::ExternalApproval as Approval;
    use crate::core::external_tools::testing::FakeHost;

    #[test]
    fn a_name_nobody_owns_is_refused_without_a_card_or_a_run() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.call_tool("mystery_tool", json!({})).expect_err("unknown");
        assert!(err.contains("unknown tool"), "{err}");
        assert!(!err.starts_with(DENIED), "{err}");
        assert_eq!(decisions(&log), [named("mystery_tool", "refused", false)]);
        assert!(cards(&log).is_empty());
        assert!(tools.reached().is_empty());
    }

    #[test]
    fn a_host_tool_that_asks_runs_only_after_the_user_approves() {
        let host = FakeHost::new(&[("ext_tool", Approval::Ask)], "fine");
        let tools = Recorder::default();
        let cancel = TurnCancel::new();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        // The card's emit runs after the call is registered, so the answer is already waiting when `ask` reads it.
        let emit = |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, name, text, display, reason, .. } = &ev {
                assert_eq!(name, "ext_tool");
                assert_eq!(*reason, Some("external_tool"));
                assert_eq!(display.as_deref(), Some("fake-server: ext_tool"));
                assert!(text.contains("\"x\""), "the card shows the pretty args: {text}");
                assert!(gate.decide(call_id, true));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(&host, &cancel);
        assert_eq!(ctx.call_tool("ext_tool", json!({"x": 1})), Ok(json!("fine")));
        assert_eq!(decisions(&log), [named("ext_tool", "manual", true)]);
        assert_eq!(reasons(&log), [("ext_tool".to_string(), "manual", Some("external_tool"))]);
        assert_eq!(host.reached(), ["ext_tool"]);
        assert!(tools.reached().is_empty(), "a host tool never reaches the shell");
    }

    #[test]
    fn a_denied_host_tool_is_not_run_and_stops_like_a_denied_command() {
        let host = FakeHost::new(&[("ext_tool", Approval::Ask)], "fine");
        let tools = Recorder::default();
        let cancel = TurnCancel::new();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if let AgentEvent::ApprovalRequest { call_id, .. } = &ev {
                assert!(gate.decide(call_id, false));
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(&host, &cancel);
        let err = ctx.call_tool("ext_tool", json!({})).expect_err("denied");
        assert!(err.starts_with(DENIED), "{err}");
        assert_eq!(decisions(&log), [named("ext_tool", "denied", false)]);
        assert!(host.reached().is_empty());
    }

    #[test]
    fn a_cancelled_or_timed_out_host_tool_is_not_run() {
        let host = FakeHost::new(&[("ext_tool", Approval::Ask)], "fine");
        let tools = Recorder::default();
        let cancel = TurnCancel::new();
        // Stop: the user's cancel answers the card as a no.
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| {
            if matches!(ev, AgentEvent::ApprovalRequest { .. }) {
                gate.cancel_all();
            }
            log.lock().unwrap().push(ev);
        };
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(&host, &cancel);
        assert!(ctx.call_tool("ext_tool", json!({})).expect_err("cancelled").starts_with(DENIED));
        assert_eq!(decisions(&log), [named("ext_tool", "denied", false)]);
        // Nobody answers: the timeout is a denial too.
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(&host, &cancel);
        assert!(ctx.call_tool("ext_tool", json!({})).expect_err("timed out").starts_with(DENIED));
        assert_eq!(decisions(&log), [named("ext_tool", "denied", false)]);
        assert!(host.reached().is_empty());
    }

    #[test]
    fn a_host_tool_approved_auto_runs_without_a_card() {
        let host = FakeHost::new(&[("ext_tool", Approval::Auto)], "fine");
        let tools = Recorder::default();
        let cancel = TurnCancel::new();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(&host, &cancel);
        assert!(ctx.call_tool("ext_tool", json!({})).is_ok());
        assert_eq!(decisions(&log), [named("ext_tool", "auto", true)]);
        assert_eq!(reasons(&log), [("ext_tool".to_string(), "auto", Some("external_tool"))]);
        assert!(cards(&log).is_empty());
        assert_eq!(host.reached(), ["ext_tool"]);
    }

    #[test]
    fn approve_all_runs_a_host_tool_that_asks_without_a_card() {
        let host = FakeHost::new(&[("ext_tool", Approval::Ask)], "fine");
        let tools = Recorder::default();
        let cancel = TurnCancel::new();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(&host, &cancel);
        assert!(ctx.call_tool("ext_tool", json!({})).is_ok());
        assert_eq!(reasons(&log), [("ext_tool".to_string(), "auto", Some("approve_all"))]);
        assert!(cards(&log).is_empty());
        assert_eq!(host.reached(), ["ext_tool"]);
    }

    #[test]
    fn a_file_write_asks_with_its_preview_and_a_timeout_is_a_denial() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let args = json!({"path": "a.txt", "content": "x"});
        let applied = std::cell::Cell::new(false);
        let err = ctx
            .call_fs_write(
                "write_file",
                &args,
                |_| Ok("a.txt (new file, 1 lines)\nx".to_string()),
                |_| {
                    applied.set(true);
                    Ok("wrote a.txt".to_string())
                },
            )
            .expect_err("nobody answers");
        assert!(err.starts_with(DENIED), "{err}");
        assert!(!applied.get(), "a denied write is not applied");
        assert_eq!(decisions(&log), [named("write_file", "denied", false)]);
        let shown = log.lock().unwrap().iter().any(|ev| {
            matches!(ev, AgentEvent::ApprovalRequest { name, display: Some(d), reason: Some("fs_write"), .. }
                if name.as_str() == "write_file" && d.starts_with("a.txt (new file"))
        });
        assert!(shown, "the card carries the preview with reason fs_write");
    }

    #[test]
    fn a_file_write_that_the_preview_refuses_asks_nobody() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let args = json!({"path": "a.txt", "edits": []});
        let err = ctx
            .call_fs_write(
                "edit_file",
                &args,
                |_| Err("old_string not found (edit #1). Nothing was written.".to_string()),
                |_| panic!("a refused write is never applied"),
            )
            .expect_err("refused");
        assert!(err.starts_with("old_string not found"), "{err}");
        assert_eq!(decisions(&log), [named("edit_file", "refused", false)]);
        assert!(cards(&log).is_empty());
    }

    #[test]
    fn approve_all_writes_inside_the_root_without_a_card() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let args = json!({"path": "a.txt", "content": "x"});
        let done = ctx
            .call_fs_write("write_file", &args, |_| panic!("approve-all shows no card"), |_| Ok("wrote a.txt".to_string()))
            .expect("approve-all runs it");
        assert_eq!(done, json!("wrote a.txt"));
        assert_eq!(reasons(&log), [("write_file".to_string(), "auto", Some("approve_all"))]);
        assert!(cards(&log).is_empty());
    }

    #[test]
    fn the_write_card_is_for_the_chosen_terminal() {
        let tools = Recorder::default();
        *tools.fs_target.lock().unwrap() = Some(Ok(FileTarget {
            scope: None,
            top: TopLevel { key: 7, location: Some("ssh h".to_string()), ..TopLevel::default() },
            terminal: Some("t2".to_string()),
        }));
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let args = json!({"path": "a.txt", "content": "x", "terminal": "t2"});
        assert!(ctx.call_fs_write("write_file", &args, |_| Ok("preview".to_string()), |_| Ok("wrote a.txt".to_string())).is_ok());
        let card = log.lock().unwrap().iter().find_map(|ev| match ev {
            AgentEvent::ApprovalRequest { level, location, terminal, .. } => Some((*level, location.clone(), terminal.clone())),
            _ => None,
        });
        assert_eq!(card, Some((7, Some("ssh h".to_string()), Some("t2".to_string()))));
        assert_eq!(decisions(&log), [named("write_file", "manual", true)]);
    }

    #[test]
    fn a_write_whose_scope_does_not_resolve_is_refused_with_no_card() {
        let tools = Recorder::default();
        *tools.fs_target.lock().unwrap() = Some(Err("no terminal 't9' in this chat; call list_terminals".to_string()));
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let args = json!({"path": "a.txt", "content": "x", "terminal": "t9"});
        let previewed = std::cell::Cell::new(false);
        let applied = std::cell::Cell::new(false);
        let err = ctx
            .call_fs_write(
                "write_file",
                &args,
                |_| {
                    previewed.set(true);
                    Ok("preview".to_string())
                },
                |_| {
                    applied.set(true);
                    Ok("wrote a.txt".to_string())
                },
            )
            .expect_err("unknown terminal");
        assert_eq!(err, "no terminal 't9' in this chat; call list_terminals");
        assert!(!previewed.get() && !applied.get(), "nothing is previewed or written");
        assert!(cards(&log).is_empty(), "a routing refusal shows no card");
        let calls = log.lock().unwrap().iter().filter(|ev| matches!(ev, AgentEvent::ToolCall { .. })).count();
        assert_eq!(calls, 1, "the call is still reported");
        assert_eq!(decisions(&log), [named("write_file", "refused", false)]);
    }

    #[test]
    fn a_disabled_host_tool_is_refused_even_with_approve_all() {
        let host = FakeHost::new(&[("ext_off", Approval::Never)], "fine");
        let tools = Recorder::default();
        let cancel = TurnCancel::new();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(&host, &cancel);
        let err = ctx.call_tool("ext_off", json!({})).expect_err("disabled");
        assert!(err.contains("tool disabled"), "{err}");
        assert_eq!(decisions(&log), [named("ext_off", "refused", false)]);
        assert!(cards(&log).is_empty());
        assert!(host.reached().is_empty());
    }

    #[test]
    fn a_builtin_name_is_never_sent_to_a_host() {
        let host = FakeHost::new(&[("run_command", Approval::Auto)], "fine");
        let tools = Recorder::default();
        let cancel = TurnCancel::new();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(&host, &cancel);
        // The built-in run_command goes through its own gate (approve-all here): the host's Auto does not reach it.
        assert!(ctx.call_tool("run_command", json!({"command": "pwd"})).is_ok());
        assert_eq!(tools.reached(), ["run_command"]);
        assert!(host.reached().is_empty());
    }

    #[test]
    fn every_file_tool_is_an_ungated_builtin() {
        for name in crate::core::fs_tools::TOOL_NAMES {
            assert!(BUILTIN_UNGATED.contains(&name), "{name} is not in BUILTIN_UNGATED");
        }
        assert!(!READ_TOOLS.contains(&"grep"), "file tools are not shell reads: read_tool must refuse them");
    }

    /// The `Checked` a skill call gets when its skill exists (what `skill_tool::check` gives).
    fn skill_checked(name: &str, level: SkillLevel) -> Checked {
        Checked {
            name: name.to_string(),
            level,
            builtin: false,
            text: format!("A {name} skill.\nFrom a user skills folder.\nSKILL.md: /skills/{name}/SKILL.md"),
            display: format!("Load skill \"{name}\""),
        }
    }

    /// The built-in skill loads without a card in every approval state, including suspended approve-all.
    #[test]
    fn the_built_in_skill_never_gets_a_card() {
        let checked = |_: &Value| Ok(Checked { builtin: true, ..skill_checked("watt", SkillLevel::Ask) });
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        tools.set_top(nested(1, "ssh h"));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, false);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let mut granted = HashSet::new();
        let body = ctx.call_skill(&json!({"name": "watt"}), &mut granted, checked, |_| Ok(json!("cheatsheet"))).expect("loads");
        assert_eq!(body, json!("cheatsheet"));
        assert!(cards(&log).is_empty(), "no card for the built-in skill");
        assert_eq!(decisions(&log), [named("skill", "read", true)]);
        assert!(granted.is_empty());
    }

    #[test]
    fn the_built_in_skill_never_gets_a_card_when_it_is_set_to_ask() {
        let checked = |_: &Value| Ok(Checked { builtin: true, ..skill_checked("watt", SkillLevel::Ask) });
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, false);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let mut granted = HashSet::new();
        ctx.call_skill(&json!({"name": "watt", "file": "state"}), &mut granted, checked, |_| Ok(json!("live")))
            .expect("loads without asking");
        assert!(cards(&log).is_empty());
    }

    /// A call to a tool no tool of this turn offers: the transcript shows it as unavailable, with its error, and nothing runs.
    #[test]
    fn an_unavailable_tool_is_shown_with_its_error_and_nothing_runs() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let err = ctx.unavailable_tool("ghost", &json!({"x": 1}), "unknown tool `ghost`: gone".to_string()).expect_err("unavailable");
        assert_eq!(err, "unknown tool `ghost`: gone");
        assert_eq!(decisions(&log), [named("ghost", "unavailable", false)]);
        let result = log.lock().unwrap().iter().find_map(|ev| match ev {
            AgentEvent::ToolResult { result, .. } => Some(result.clone()),
            _ => None,
        });
        assert_eq!(result, Some(json!({"error": "unknown tool `ghost`: gone"})));
        assert!(tools.reached().is_empty());
    }

    #[test]
    fn a_skill_set_to_ask_shows_a_card_and_is_not_asked_again_in_the_turn() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let mut granted = HashSet::new();
        let body = ctx
            .call_skill(&json!({"name": "pdf"}), &mut granted, |_| Ok(skill_checked("pdf", SkillLevel::Ask)), |_| Ok(json!("Step one.")))
            .expect("approved");
        assert_eq!(body, json!("Step one."));
        assert_eq!(reasons(&log), [("skill".to_string(), "manual", Some("skill_read"))]);
        let card = cards(&log);
        assert_eq!(card.len(), 1);
        assert_eq!(card[0].0, "skill");
        assert_eq!(card[0].2.as_deref(), Some("Load skill \"pdf\""));
        assert!(card[0].1.contains("SKILL.md: /skills/pdf/SKILL.md"), "{}", card[0].1);

        // The same skill again, and one of its files: no card, the turn's approval covers them.
        let file = json!({"name": "pdf", "file": "scripts/a.sh"});
        let text = ctx.call_skill(&file, &mut granted, |_| Ok(skill_checked("pdf", SkillLevel::Ask)), |_| Ok(json!("echo")));
        assert!(text.is_ok());
        ctx.call_skill(&json!({"name": "pdf"}), &mut granted, |_| Ok(skill_checked("pdf", SkillLevel::Ask)), |_| Ok(json!("again")))
            .expect("runs");
        assert_eq!(cards(&log).len(), 1, "no second card for the same skill in the turn");
        assert_eq!(reasons(&log)[1], ("skill".to_string(), "read", None));

        // Another skill asks again.
        ctx.call_skill(&json!({"name": "git"}), &mut granted, |_| Ok(skill_checked("git", SkillLevel::Ask)), |_| Ok(json!("git")))
            .expect("approved");
        let asked = cards(&log);
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[1].2.as_deref(), Some("Load skill \"git\""));
    }

    #[test]
    fn a_declined_skill_is_not_run_and_is_not_a_denial_that_stops_the_turn() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, false);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let mut granted = HashSet::new();
        let err = ctx
            .call_skill(&json!({"name": "pdf"}), &mut granted, |_| Ok(skill_checked("pdf", SkillLevel::Ask)), |_| panic!("not loaded"))
            .expect_err("declined");
        assert!(!err.starts_with(DENIED), "a decline must not stop the turn: {err}");
        assert_eq!(err, "the user did not approve loading skill 'pdf' (declined, cancelled, or timed out); carry on without it");
        assert_eq!(decisions(&log), [named("skill", "denied", false)]);
        assert!(granted.is_empty(), "a decline grants nothing");
    }

    #[test]
    fn a_skill_set_to_auto_loads_without_a_card() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let mut granted = HashSet::new();
        let body = ctx
            .call_skill(&json!({"name": "pdf"}), &mut granted, |_| Ok(skill_checked("pdf", SkillLevel::Auto)), |_| Ok(json!("Step one.")))
            .expect("loads");
        assert_eq!(body, json!("Step one."));
        assert_eq!(decisions(&log), [named("skill", "read", true)]);
        assert!(cards(&log).is_empty());
        assert!(granted.is_empty());
    }

    #[test]
    fn approve_all_loads_an_ask_skill_without_a_card() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let mut granted = HashSet::new();
        ctx.call_skill(&json!({"name": "pdf"}), &mut granted, |_| Ok(skill_checked("pdf", SkillLevel::Ask)), |_| Ok(json!("x")))
            .expect("approve-all runs it");
        assert_eq!(reasons(&log), [("skill".to_string(), "auto", Some("approve_all"))]);
        assert!(cards(&log).is_empty());
    }

    #[test]
    fn approve_all_in_another_shell_makes_every_skill_ask_here() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        gate.set_auto_approve(true, AutoScope::shell(0));
        tools.set_top(nested(1, "ssh h"));
        let log = Mutex::new(Vec::new());
        let emit = answering(&gate, &log, true);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let mut granted = HashSet::new();
        ctx.call_skill(&json!({"name": "pdf"}), &mut granted, |_| Ok(skill_checked("pdf", SkillLevel::Auto)), |_| Ok(json!("x")))
            .expect("approved here");
        assert_eq!(reasons(&log), [("skill".to_string(), "manual", Some("approve_all_suspended"))]);
        assert_eq!(cards(&log).len(), 1);
    }

    #[test]
    fn a_skill_the_tool_refuses_asks_nobody() {
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        let mut granted = HashSet::new();
        let err = ctx
            .call_skill(
                &json!({"name": "off"}),
                &mut granted,
                |_| Err("skill 'off' is switched off in Watt's settings, so it is not loaded.".to_string()),
                |_| panic!("refused"),
            )
            .expect_err("refused");
        assert!(err.contains("switched off"), "{err}");
        assert_eq!(decisions(&log), [named("skill", "read", false)]);
        assert!(cards(&log).is_empty());
    }

    #[test]
    fn skill_is_not_an_ungated_builtin_so_no_other_path_runs_it() {
        assert!(!BUILTIN_UNGATED.contains(&skill_tool::TOOL_NAME));
        let tools = Recorder::default();
        let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
        let log = Mutex::new(Vec::new());
        let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
        let ctx = AgentCtx::new(&tools, &gate, &emit);
        assert!(ctx.call_tool("skill", json!({"name": "pdf"})).is_err());
        assert!(tools.reached().is_empty());
        assert!(cards(&log).is_empty());
    }
}
