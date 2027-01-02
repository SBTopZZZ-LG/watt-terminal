//! Tests for the chat agent loop (core/chat/agent_loop) against a local fake provider. No network and no keys: the
//! provider is a std TcpListener on 127.0.0.1 that answers each request with the next scripted reply and keeps the raw
//! request. The tools are a fake, so no shell is involved.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use watt_terminal_lib::core::agent::{self, AgentCtx, AgentEvent, ApprovalGate, AutoScope, Steer, SteerItem, SteerMode, TurnRules, UserMessage};
use watt_terminal_lib::core::chat::agent_loop::{agent_record_note, model_key, Conversation, LlmAgent, LlmSettings};
use watt_terminal_lib::core::chat::attachments::{Attachment, Resolver};
use watt_terminal_lib::core::chat::compaction::{self, Phase, Spawner};
use watt_terminal_lib::core::chat::context::{self, Calibrator, ContextUsage};
use watt_terminal_lib::core::chat::trim::{self, OLD_OUTPUT_NOTE, OMITTED_TURNS_NOTE, TRIM_NOTE};
use watt_terminal_lib::core::persist::attachments::{sha256_hex, AttachmentStore};
use watt_terminal_lib::core::settings::LimitsSettings;
use watt_terminal_lib::core::skills::{self, Root};
use watt_terminal_lib::core::chat::history::{History, REASONING_KEY, STEER_SKIPPED};
use watt_terminal_lib::core::chat::prompt;
use watt_terminal_lib::core::chat::questions;
use watt_terminal_lib::core::chat::redact::Redactor;
use watt_terminal_lib::core::chat::side::{self, SideCall, SUMMARY_SYSTEM};
use watt_terminal_lib::core::chat::todo;
use watt_terminal_lib::core::external_tools::{ExternalApproval, ExternalDisplay, ExternalToolHost, ExternalToolSchema};
use watt_terminal_lib::core::foreground::{Foreground, ForegroundKind};
use watt_terminal_lib::core::llm::{TurnCancel, http_client};
use watt_terminal_lib::core::keys::KeyPlan;
use watt_terminal_lib::core::observer::{InputState, IntegrationStatus, ObserverStatus, OpenAgentRecord};
use watt_terminal_lib::core::record::{Cwd, RecordStatus, RecordSummary, Source};
use watt_terminal_lib::core::session::IntegrateOutcome;
use watt_terminal_lib::core::tools::{running_note, AgentTools, CommandView, RunOutcome, ScreenView, SendKeysOutcome, SessionFacts, TopLevel, WaitView};
use serde_json::{Value, json};

const KEY: &str = "sk-or-test-SECRETVALUE-0123456789";
const MODEL: &str = "deepseek/deepseek-v4.1-flash";
/// The saved defaults (core/settings), which an agent without `with_limits` runs under.
const MAX_MODEL_CALLS: usize = 50;
const MAX_COMMANDS_PER_TURN: usize = 30;

/// One scripted provider answer.
struct Script {
    status: &'static str,
    body: String,
    /// Sent as an SSE stream, in small pieces.
    sse: bool,
    /// Sends the head (and any body), then keeps the connection open without finishing it.
    stall: bool,
}

impl Script {
    fn json(body: Value) -> Self {
        Script { status: "200 OK", body: body.to_string(), sse: false, stall: false }
    }

    fn sse(body: &str) -> Self {
        Script { status: "200 OK", body: body.to_string(), sse: true, stall: false }
    }

    fn error(status: &'static str, body: Value) -> Self {
        Script { status, body: body.to_string(), sse: false, stall: false }
    }

    fn stall() -> Self {
        Script { status: "200 OK", body: String::new(), sse: true, stall: true }
    }

    /// Sends `body` as an SSE stream, then stalls: the reply stays open after its first deltas.
    fn sse_stall(body: &str) -> Self {
        Script { status: "200 OK", body: body.to_string(), sse: true, stall: true }
    }
}

/// A fake provider: its chat URL and the raw requests it received, in order.
struct Provider {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Provider {
    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

/// Serves one script per connection, in order. Once the scripts run out the listener closes.
fn serve(scripts: Vec<Script>) -> Provider {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake provider");
    let url = format!("http://{}/v1/chat/completions", listener.local_addr().expect("local addr"));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    thread::spawn(move || {
        for script in scripts {
            let Ok((mut sock, _)) = listener.accept() else { return };
            let _ = sock.set_nodelay(true);
            let raw = read_request(&mut sock);
            log.lock().unwrap().push(raw);
            write_response(&mut sock, &script);
            if script.stall {
                thread::sleep(Duration::from_secs(5));
            }
        }
    });
    Provider { url, requests }
}

fn write_response(sock: &mut TcpStream, script: &Script) {
    let framing = if script.sse || script.stall {
        "Connection: close\r\n".to_string()
    } else {
        format!("Content-Length: {}\r\nConnection: close\r\n", script.body.len())
    };
    let content_type = if script.sse { "text/event-stream" } else { "application/json" };
    let head = format!("HTTP/1.1 {}\r\nContent-Type: {content_type}\r\n{framing}\r\n", script.status);
    let _ = sock.write_all(head.as_bytes());
    if script.sse {
        // Small pieces, so the SSE framer sees lines split across network reads.
        for piece in script.body.as_bytes().chunks(5) {
            let _ = sock.write_all(piece);
        }
    } else {
        let _ = sock.write_all(script.body.as_bytes());
    }
    let _ = sock.flush();
}

/// Reads one HTTP request (head, then Content-Length bytes of body) and returns it as text.
fn read_request(sock: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buf = [0u8; 1024];
    let header_end = loop {
        if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        match sock.read(&mut buf) {
            Ok(0) | Err(_) => break data.len(),
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    };
    let head = String::from_utf8_lossy(&data[..header_end.min(data.len())]).to_string();
    let content_length = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while data.len() < header_end + content_length {
        match sock.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&data).to_string()
}

/// The JSON body of a raw request.
fn body_of(raw: &str) -> Value {
    let (_, body) = raw.split_once("\r\n\r\n").expect("request has a body");
    serde_json::from_str(body).expect("request body is JSON")
}

/// The value of a request header (name matched without case), if present.
fn header_of(raw: &str, name: &str) -> Option<String> {
    let head = raw.split_once("\r\n\r\n").map_or(raw, |(h, _)| h);
    head.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string())
}

/// A non-streamed reply with the given tool calls, as (id, name, arguments).
fn tool_reply(calls: &[(&str, &str, &str)]) -> Value {
    let calls: Vec<Value> = calls
        .iter()
        .map(|(id, name, args)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}}))
        .collect();
    json!({"choices": [{"index": 0, "finish_reason": "tool_calls", "message": {"role": "assistant", "content": null, "tool_calls": calls}}]})
}

/// A non-streamed plain answer.
fn text_reply(text: &str) -> Value {
    json!({"choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": text}}]})
}

/// A streamed answer, one delta per part.
fn sse_text(parts: &[&str]) -> String {
    let mut s = String::new();
    for part in parts {
        s.push_str(&format!("data: {}\n\n", json!({"choices": [{"index": 0, "delta": {"content": part}}]})));
    }
    s.push_str("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n");
    s.push_str("data: [DONE]\n\n");
    s
}

/// One SSE text delta with no end: the start of a reply that a test stops partway.
fn sse_partial(text: &str) -> String {
    format!("data: {}\n\n", json!({"choices": [{"index": 0, "delta": {"content": text}}]}))
}

/// A streamed tool call to `get_cwd` with the arguments split over two deltas, then the end of the reply.
const SSE_CWD_CALL: &str = "\
data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_s1\",\"type\":\"function\",\"function\":{\"name\":\"get_cwd\",\"arguments\":\"\"}}]}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\"}}]}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"}\"}}]}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: [DONE]\n\n";

/// The mailbox, the messages (id, text) a `get_cwd` call steers in, and their mode (see `FakeTools::steer_on_cwd`).
type SteerOnCwd = (Arc<Steer>, Vec<(u64, &'static str)>, SteerMode);

/// The tools the fake agent may reach. Every call is recorded; nothing touches a shell.
#[derive(Default)]
struct FakeTools {
    reached: Mutex<Vec<String>>,
    /// When set, a `get_cwd` call cancels this token (a cancel that lands during a tool call).
    cancel_on_cwd: Option<Arc<TurnCancel>>,
    /// The output a `run_command` returns. Defaults to "hello".
    command_output: Option<String>,
    /// How many times the handshake was run (`integrate_shell`). It never is in these tests: the user declines or does not answer.
    integrations: Mutex<usize>,
    /// The agent's open commands, as `open_agent_records` reports them.
    open: Mutex<Vec<OpenAgentRecord>>,
    /// The finished command that `finished_summary` reports, when its id is asked for.
    finished: Mutex<Option<RecordSummary>>,
    /// When set, `run_command` answers "still running" with this record id instead of a finished record.
    running_record: Option<u64>,
    /// The session facts the environment note and the exit note read (`session_facts`). None: a fake without a shell.
    facts: Option<SessionFacts>,
    /// The shell on top (`top_level`): its kind, and whether it is a nested level.
    top: TopLevel,
    /// When set, the first `get_cwd` call accepts these steers (id, text) into the mailbox, under this mode (see `Steer`).
    steer_on_cwd: Option<SteerOnCwd>,
    /// Whether `steer_on_cwd` has fired.
    steered: Mutex<bool>,
    /// When set, a `get_cwd` call waits for this gate before answering (test-only synchronization).
    gate: Option<Arc<SummaryGate>>,
    /// The chat's terminal ids (`terminal_ids`). Empty: a single session.
    terminals: Vec<String>,
}

impl FakeTools {
    fn reached(&self) -> Vec<String> {
        self.reached.lock().unwrap().clone()
    }

    /// Accepts the `steer_on_cwd` messages, once: the steer arrives while a tool call runs.
    fn steer_now(&self) {
        let Some((steer, items, mode)) = &self.steer_on_cwd else { return };
        let mut fired = self.steered.lock().unwrap();
        if std::mem::replace(&mut *fired, true) {
            return;
        }
        for (id, text) in items {
            steer.accept(steering(*id, text), *mode);
        }
    }
}

/// A steered message with no attachments.
fn steering(id: u64, text: &str) -> SteerItem {
    SteerItem { id, text: text.into(), attachments: Vec::new() }
}

/// An auto-approving gate: `run_command` runs without a card.
fn auto_gate() -> ApprovalGate {
    let gate = ApprovalGate::with_timeout(Duration::from_millis(50));
    gate.set_auto_approve(true, AutoScope::shell(0));
    gate
}

/// A finished record summary for `id`, as the observer reports one.
fn finished_record(id: u64, exit: i32) -> RecordSummary {
    RecordSummary {
        id,
        command: "sleep 3".into(),
        source: Source::Agent { call_id: "run-1".into() },
        level: 0,
        location: None,
        exit_code: Some(exit),
        status: RecordStatus::Complete,
        used_alt_screen: false,
        output_bytes: 0,
        resized: None,
        approximate_other: false,
    }
}

impl AgentTools for FakeTools {
    fn terminal_ids(&self) -> Vec<String> {
        self.terminals.clone()
    }

    // The agent reaches every tool through `call`, which is overridden below, so these are never used.
    fn list_commands(&self, _n: usize) -> Vec<RecordSummary> {
        panic!("the loop calls tools by name through `call`")
    }
    fn get_command(&self, _id: u64, _offset: usize, _limit: usize) -> Result<CommandView, String> {
        panic!("the loop calls tools by name through `call`")
    }
    fn get_screen(&self) -> ScreenView {
        panic!("the loop calls tools by name through `call`")
    }
    fn get_cwd(&self) -> Option<Cwd> {
        panic!("the loop calls tools by name through `call`")
    }
    fn run_command(&self, _command: &str, _wait: Duration, _expected: Option<u64>) -> Result<RunOutcome, String> {
        panic!("the loop calls tools by name through `call`")
    }
    fn wait(&self, _seconds: u64, _ignore_updates: bool, _record: Option<u64>) -> Result<WaitView, String> {
        panic!("the loop calls tools by name through `call`")
    }
    fn send_keys(&self, _plan: &KeyPlan, _record: Option<u64>, _level: Option<u64>) -> Result<SendKeysOutcome, String> {
        panic!("the loop calls tools by name through `call`")
    }
    fn open_agent_records(&self) -> Vec<OpenAgentRecord> {
        self.open.lock().unwrap().clone()
    }
    fn open_record_ids(&self) -> Vec<u64> {
        self.open.lock().unwrap().iter().map(|r| r.id).collect()
    }
    fn finished_summary(&self, id: u64) -> Option<RecordSummary> {
        self.finished.lock().unwrap().clone().filter(|r| r.id == id)
    }
    fn session_facts(&self) -> Option<SessionFacts> {
        self.facts.clone()
    }
    fn top_level(&self) -> TopLevel {
        self.top.clone()
    }
    fn integration_precheck(&self) -> Result<String, String> {
        Ok("ssh h".to_string())
    }
    fn integrate_shell(&self) -> IntegrateOutcome {
        *self.integrations.lock().unwrap() += 1;
        IntegrateOutcome::Timeout
    }

    fn call(&self, name: &str, args: &Value, _expected_level: Option<u64>) -> Result<Value, String> {
        self.reached.lock().unwrap().push(name.to_string());
        match name {
            "get_cwd" => {
                if let Some(gate) = &self.gate {
                    gate.wait();
                }
                self.steer_now();
                if let Some(cancel) = &self.cancel_on_cwd {
                    cancel.cancel();
                }
                Ok(json!({"host": "box", "path": "/home/u"}))
            }
            "wait" => {
                let mut value = json!({
                    "reason": "timeout", "waited_ms": 5000, "state": "running",
                    "screen": {"rows": ["sleep 30"], "cursor": [1, 0], "alternate_screen": false, "size": [24, 80],
                               "state": "running", "observer_status": "ok", "integration_status": "live"},
                });
                // The running time as the real `wait` adds it (`running_note`), read from the fake's open records now.
                if let Some(running) = running_note(&self.open.lock().unwrap(), None) {
                    value["note"] = json!(running);
                }
                Ok(value)
            }
            "run_command" if self.running_record.is_some() => Ok(json!({
                "outcome": "running", "reason": "timeout", "record_id": self.running_record, "call_id": "run-1",
                "state": "running", "waited_ms": 1000, "screen_tail": ["$ sleep 3"],
                "hint": "Still running. Call wait with id 7 to wait for it to finish.",
            })),
            "run_command" => {
                let output = self.command_output.clone().unwrap_or_else(|| "hello\n".to_string());
                Ok(json!({
                    "outcome": "finished",
                    "record": {"id": 7, "exit_code": 0, "status": "complete", "cwd": {"host": "box", "path": "/home/u"}, "output": output},
                }))
            }
            other => Ok(json!({"tool": other, "args": args})),
        }
    }
}

fn settings(url: &str, stream: bool) -> LlmSettings {
    LlmSettings {
        chat_url: url.to_string(),
        api_key: KEY.to_string(),
        model: MODEL.to_string(),
        headers: Vec::new(),
        stream,
        max_tokens: None,
        context_limit: None,
        extra: None,
    }
}

fn agent_for(s: &LlmSettings, conv: &Conversation, cancel: Arc<TurnCancel>) -> LlmAgent {
    LlmAgent::new(&http_client().expect("client"), s.clone(), &conv.id(), conv.history(), conv.todos(), cancel)
        .with_no_vision(conv.no_vision())
        .with_calibration(conv.calibration())
        .with_learned_limits(conv.learned_limits())
        .with_offered_tools(conv.offered_tools())
}

/// Runs one turn and returns every event it emitted, `Done` included.
fn turn(agent: &mut LlmAgent, tools: &dyn AgentTools, gate: &ApprovalGate, text: &str) -> Vec<AgentEvent> {
    turn_message(agent, tools, gate, &UserMessage::text(text))
}

/// Runs one turn with `on_denied` = continue (the setting's saved value, passed as the turn's rules).
fn turn_continuing(agent: &mut LlmAgent, tools: &dyn AgentTools, gate: &ApprovalGate, text: &str) -> Vec<AgentEvent> {
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
    let rules = TurnRules { continue_on_denied: true, ..TurnRules::default() };
    let ctx = AgentCtx::new(tools, gate, &emit).with_rules(rules);
    agent::run_turn(agent, &UserMessage::text(text), &ctx);
    log.into_inner().unwrap()
}

/// Runs one turn with a whole user message (text and attachments) and returns every event it emitted.
fn turn_message(agent: &mut LlmAgent, tools: &dyn AgentTools, gate: &ApprovalGate, message: &UserMessage) -> Vec<AgentEvent> {
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
    let ctx = AgentCtx::new(tools, gate, &emit);
    agent::run_turn(agent, message, &ctx);
    log.into_inner().unwrap()
}

/// Runs one turn and hands each event to `hook` as it is emitted, so a test can change the fake shell during the turn (the
/// open commands). Returns every event it emitted, `Done` included.
fn turn_hooked(agent: &mut LlmAgent, tools: &dyn AgentTools, text: &str, hook: impl Fn(&AgentEvent)) -> Vec<AgentEvent> {
    let gate = no_gate();
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| {
        hook(&ev);
        log.lock().unwrap().push(ev);
    };
    let ctx = AgentCtx::new(tools, &gate, &emit);
    agent::run_turn(agent, &UserMessage::text(text), &ctx);
    log.into_inner().unwrap()
}

/// The stored history without the system message.
fn stored(history: &Arc<Mutex<History>>) -> Vec<Value> {
    history.lock().unwrap().messages("", &mut Resolver::none())[1..].to_vec()
}

/// The stored messages as they are kept, meta keys included (`stored` shows the wire view, which drops them).
fn stored_raw(history: &Arc<Mutex<History>>) -> Vec<Value> {
    history.lock().unwrap().snapshot()
}

fn texts(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn deltas(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// (name, decision, ok) of every ToolResult, in order.
fn decisions(events: &[AgentEvent]) -> Vec<(String, &'static str, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolResult { name, decision, ok, .. } => Some((name.clone(), *decision, *ok)),
            _ => None,
        })
        .collect()
}

/// True when a ToolResult event carries the raw output that includes the key (the UI's full view of the result).
fn tool_result_has_raw_output(events: &[AgentEvent]) -> bool {
    events.iter().any(|e| matches!(e, AgentEvent::ToolResult { result, .. } if result.to_string().contains(KEY)))
}

/// The content of the tool message that answers `call_id`.
fn tool_content(messages: &[Value], call_id: &str) -> String {
    messages
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == call_id)
        .and_then(|m| m["content"].as_str().map(str::to_string))
        .unwrap_or_else(|| panic!("no tool message for {call_id} in {messages:?}"))
}

/// Every assistant tool call has exactly one tool message after it, and no tool message answers nothing.
fn assert_paired(messages: &[Value]) {
    let mut calls: Vec<String> = Vec::new();
    for (i, m) in messages.iter().enumerate() {
        if m["role"] != "assistant" {
            continue;
        }
        for call in m["tool_calls"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let id = call["id"].as_str().unwrap().to_string();
            let answers = messages[i + 1..]
                .iter()
                .take_while(|n| n["role"] != "user" && n["role"] != "assistant")
                .filter(|n| n["tool_call_id"] == id.as_str())
                .count();
            assert_eq!(answers, 1, "call {id} needs exactly one result: {messages:?}");
            calls.push(id);
        }
    }
    for m in messages.iter().filter(|m| m["role"] == "tool") {
        let id = m["tool_call_id"].as_str().unwrap_or_default();
        assert!(calls.iter().any(|c| c == id), "tool message {id} answers no call");
    }
}

fn no_gate() -> ApprovalGate {
    ApprovalGate::with_timeout(Duration::from_millis(50))
}

#[test]
fn streamed_answer_emits_deltas_and_records_the_history() {
    let provider = serve(vec![Script::sse(&sse_text(&["Hel", "lo"]))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "hi");

    assert_eq!(deltas(&events), ["Hel", "lo"]);
    assert!(texts(&events).is_empty(), "a streamed reply is not also sent as one Text");
    assert!(matches!(events.first(), Some(AgentEvent::Thinking { active: true })));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Thinking { active: false })));
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
    let msgs = stored(&conv.history());
    assert_eq!(msgs, vec![json!({"role": "user", "content": "hi"}), json!({"role": "assistant", "content": "Hello"})]);
    assert_eq!(provider.requests().len(), 1);
}

#[test]
fn non_streamed_answer_emits_one_text() {
    let provider = serve(vec![Script::json(text_reply("Hi there"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "hi");

    assert_eq!(texts(&events), ["Hi there"]);
    assert!(deltas(&events).is_empty());
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
}

/// The reasoning deltas of the events, in order.
fn reasoning_deltas(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ReasoningDelta { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn mixed_stream_chunk_emits_reasoning_before_answer_and_preserves_history() {
    let sse = "\
data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Re\",\"reasoning_content\":\"Plan the response.\"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"con done.\"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";
    let provider = serve(vec![Script::sse(sse)]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "hi");
    let pieces: Vec<_> = events.iter().filter_map(|e| match e {
        AgentEvent::TextDelta { text } => Some(("text", text.as_str())),
        AgentEvent::ReasoningDelta { text } => Some(("reasoning", text.as_str())),
        _ => None,
    }).collect();
    assert_eq!(pieces, [("reasoning", "Plan the response."), ("text", "Re"), ("text", "con done.")]);
    let messages = stored_raw(&conv.history());
    let answer = messages.last().unwrap();
    assert_eq!(answer["content"], "Recon done.");
    assert_eq!(answer[REASONING_KEY], "Plan the response.");
}

#[test]
fn streamed_reasoning_comes_before_the_answer_and_keeps_thinking_active() {
    let sse = "\
data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Let me \"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think.\"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hel\"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";
    let provider = serve(vec![Script::sse(sse)]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "hi");

    assert_eq!(reasoning_deltas(&events), ["Let me ", "think."]);
    assert_eq!(deltas(&events), ["Hel", "lo"]);
    let last_reasoning = events.iter().rposition(|e| matches!(e, AgentEvent::ReasoningDelta { .. })).unwrap();
    let first_text = events.iter().position(|e| matches!(e, AgentEvent::TextDelta { .. })).unwrap();
    assert!(last_reasoning < first_text, "reasoning streams before the answer: {events:?}");
    let thinking: Vec<bool> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Thinking { active } => Some(*active),
            _ => None,
        })
        .collect();
    assert_eq!(thinking, [true, false], "reasoning does not end the thinking state early");
    let msgs = stored(&conv.history());
    assert_eq!(msgs, vec![json!({"role": "user", "content": "hi"}), json!({"role": "assistant", "content": "Hello"})]);
}

#[test]
fn non_streamed_reasoning_is_one_event_before_the_text() {
    let reply = json!({"choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": "Hi there", "reasoning_content": "Greet back."}}]});
    let provider = serve(vec![Script::json(reply)]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "hi");

    assert_eq!(reasoning_deltas(&events), ["Greet back."]);
    let reasoning = events.iter().position(|e| matches!(e, AgentEvent::ReasoningDelta { .. })).unwrap();
    let text = events.iter().position(|e| matches!(e, AgentEvent::Text { .. })).unwrap();
    assert!(reasoning < text, "{events:?}");
    assert_eq!(texts(&events), ["Hi there"]);
    assert_eq!(stored(&conv.history()), vec![json!({"role": "user", "content": "hi"}), json!({"role": "assistant", "content": "Hi there"})]);
}

#[test]
fn reasoning_round_trips_over_tool_calls_model_switch_and_reopen() {
    let mut tool = tool_reply(&[("call_1", "get_cwd", "{}")]);
    tool["choices"][0]["message"]["reasoning_content"] = json!("model A tool plan");
    let mut answer_a = text_reply("first answer");
    answer_a["choices"][0]["message"]["reasoning_content"] = json!("model A final plan");
    let mut answer_b = text_reply("second answer");
    answer_b["choices"][0]["message"]["reasoning_content"] = json!("model B plan");
    let provider = serve(vec![Script::json(tool), Script::json(answer_a), Script::json(answer_b), Script::json(text_reply("resumed"))]);
    let local_url = reqwest::Url::parse(&provider.url).unwrap();
    let port = local_url.port().unwrap();
    let address = format!("127.0.0.1:{port}").parse().unwrap();
    let client = reqwest::Client::builder().no_proxy().resolve("opencode.ai", address).build().unwrap();
    let url = format!("http://opencode.ai:{port}/v1/chat/completions");
    let mut config = settings(&url, false);
    config.model = "deepseek-a".into();
    let conv = Conversation::new().unwrap();
    let make_agent = |s: &LlmSettings| LlmAgent::new(&client, s.clone(), &conv.id(), conv.history(), conv.todos(), Arc::new(TurnCancel::new()));
    turn(&mut make_agent(&config), &FakeTools::default(), &no_gate(), "first");
    config.model = "deepseek-b".into();
    turn(&mut make_agent(&config), &FakeTools::default(), &no_gate(), "second");
    let saved = watt_terminal_lib::core::persist::conversations::redact_messages(&conv.history().lock().unwrap().snapshot(), &Redactor::new(Vec::new()));
    let bytes = serde_json::to_vec(&saved).unwrap();
    let restored = History::from_messages(serde_json::from_slice(&bytes).unwrap());
    conv.restore(conv.id(), restored, Vec::new(), false);
    config.model = "deepseek-a".into();
    turn(&mut make_agent(&config), &FakeTools::default(), &no_gate(), "third");
    let requests: Vec<Value> = provider.requests().iter().map(|raw| body_of(raw)).collect();
    assert_eq!(requests.len(), 4);
    let messages = |i: usize| requests[i]["messages"].as_array().unwrap();
    let a_tool = messages(1).iter().find(|m| m.get("tool_calls").is_some()).unwrap();
    assert_eq!(a_tool["reasoning_content"], "model A tool plan");
    let switched: Vec<_> = messages(2).iter().filter(|m| m["role"] == "assistant").collect();
    assert!(switched.iter().all(|m| m["reasoning_content"] == ""));
    let resumed: Vec<_> = messages(3).iter().filter(|m| m["role"] == "assistant").collect();
    assert_eq!(resumed[0]["reasoning_content"], "model A tool plan");
    assert_eq!(resumed[1]["reasoning_content"], "model A final plan");
    assert_eq!(resumed[2]["reasoning_content"], "");
}

#[test]
fn read_tool_result_goes_back_to_the_model_under_the_same_call_id() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "get_cwd", "{}")])),
        Script::json(text_reply("You are in box:/home/u")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &tools, &no_gate(), "where am I");

    assert_eq!(decisions(&events), [("get_cwd".to_string(), "read", true)]);
    assert_eq!(tools.reached(), ["get_cwd"]);
    assert_eq!(texts(&events), ["You are in box:/home/u"]);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let second = body_of(&requests[1]);
    let tool_msg = second["messages"].as_array().unwrap().iter().find(|m| m["role"] == "tool").unwrap().clone();
    assert_eq!(tool_msg["tool_call_id"], "call_1");
    assert_eq!(tool_msg["content"], "box:/home/u", "the projected result, not the raw JSON");
    assert_paired(&stored(&conv.history()));
}

/// `wait` goes through the loop as a read tool: no approval card, its result under its own call id, projected as text.
#[test]
fn wait_is_a_read_tool_under_its_call_id() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_w", "wait", "{\"seconds\":5}")])),
        Script::json(text_reply("it is still running")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &tools, &no_gate(), "wait a bit");

    assert_eq!(decisions(&events), [("wait".to_string(), "read", true)]);
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::ApprovalRequest { .. })), "wait asked for approval");
    assert_eq!(tools.reached(), ["wait"]);
    let msgs = stored(&conv.history());
    assert!(tool_content(&msgs, "call_w").starts_with("waited 5.0s: the wait time ran out"), "{msgs:?}");
    assert_eq!(texts(&events), ["it is still running"]);
    assert_paired(&msgs);
}

/// The per-turn command limit counts only `run_command`: waits in the same turn do not use it up, and they all run.
#[test]
fn waits_do_not_count_against_the_command_limit() {
    let mut calls: Vec<(String, &str, String)> = Vec::new();
    for i in 0..MAX_COMMANDS_PER_TURN {
        calls.push((format!("cmd_{i}"), "run_command", "{\"command\":\"pwd\"}".to_string()));
    }
    for i in 0..5 {
        calls.push((format!("wait_{i}"), "wait", "{\"seconds\":1}".to_string()));
    }
    let refs: Vec<(&str, &str, &str)> = calls.iter().map(|(id, name, args)| (id.as_str(), *name, args.as_str())).collect();
    let provider = serve(vec![Script::json(tool_reply(&refs)), Script::json(text_reply("done"))]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let gate = no_gate();
    gate.set_auto_approve(true, AutoScope::shell(0));
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &tools, &gate, "run and wait");

    let reached = tools.reached();
    assert_eq!(reached.iter().filter(|n| *n == "run_command").count(), MAX_COMMANDS_PER_TURN);
    assert_eq!(reached.iter().filter(|n| *n == "wait").count(), 5, "a wait was refused");
    let msgs = stored(&conv.history());
    assert!(!format!("{msgs:?}").contains("per-turn command limit"), "a wait counted as a command");
    assert_paired(&msgs);
}

#[test]
fn streamed_tool_call_is_accumulated_and_answered() {
    let provider = serve(vec![Script::sse(SSE_CWD_CALL), Script::sse(&sse_text(&["done"]))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "where am I");

    assert_eq!(deltas(&events), ["done"]);
    assert_eq!(decisions(&events), [("get_cwd".to_string(), "read", true)]);
    let msgs = stored(&conv.history());
    assert_eq!(msgs[1]["tool_calls"][0]["id"], "call_s1");
    assert_eq!(msgs[1]["tool_calls"][0]["function"]["arguments"], "{}");
    assert_eq!(tool_content(&msgs, "call_s1"), "box:/home/u");
    assert_eq!(msgs[3]["content"], "done");
    assert_paired(&msgs);
}

#[test]
fn denied_run_command_ends_the_turn_and_closes_the_rest() {
    let provider = serve(vec![Script::json(tool_reply(&[
        ("call_a", "run_command", "{\"command\":\"pwd\"}"),
        ("call_b", "get_cwd", "{}"),
    ]))]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    // Nobody answers the approval, so it times out as a denial.
    let events = turn(&mut agent, &tools, &no_gate(), "run pwd");

    assert_eq!(provider.requests().len(), 1, "a denial must not lead to another model call");
    assert!(tools.reached().is_empty(), "nothing ran: {:?}", tools.reached());
    assert_eq!(decisions(&events), [("run_command".to_string(), "denied", false)]);
    assert_eq!(texts(&events).len(), 1, "one notice that the command was not approved");
    let msgs = stored(&conv.history());
    assert_eq!(msgs.len(), 4, "user, assistant, and one tool result per call");
    assert!(tool_content(&msgs, "call_a").starts_with("error: not_approved"), "{msgs:?}");
    assert_eq!(tool_content(&msgs, "call_b"), "denied by the user");
    assert_paired(&msgs);
}

/// With `on_denied` = continue, a denied run_command is an error result and the turn goes on: the model is called again with
/// the guidance, the next call of the same reply runs, and the final reply is the turn's answer.
#[test]
fn a_denied_command_lets_the_turn_go_on_when_continuing() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_a", "run_command", "{\"command\":\"pwd\"}"), ("call_b", "get_cwd", "{}")])),
        Script::json(text_reply("I will work from the screen instead.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn_continuing(&mut agent, &tools, &no_gate(), "run pwd");

    assert_eq!(provider.requests().len(), 2, "the model is called again after a denial");
    assert!(provider.requests()[1].contains("Do not repeat it unchanged"), "the guidance reaches the model");
    assert_eq!(tools.reached(), ["get_cwd"], "the denied command did not run; the next call of the reply did");
    assert_eq!(decisions(&events), [("run_command".to_string(), "denied", false), ("get_cwd".to_string(), "read", true)]);
    assert_eq!(texts(&events), ["I will work from the screen instead."], "no 'stopped' notice");
    let msgs = stored(&conv.history());
    let denied = tool_content(&msgs, "call_a");
    assert!(denied.starts_with("error: not_approved"), "{msgs:?}");
    let guidance = "The user declined this call. Do not repeat it unchanged; continue with another approach or ask the user how to proceed.";
    assert!(denied.ends_with(guidance), "{denied}");
    assert_eq!(tool_content(&msgs, "call_b"), "box:/home/u");
    assert_paired(&msgs);
}

/// A cancel of the whole turn still stops it when continuing: no further model call after the cancelled tool call.
#[test]
fn cancel_during_a_tool_call_still_stops_when_continuing() {
    let provider = serve(vec![Script::json(tool_reply(&[("call_1", "get_cwd", "{}"), ("call_2", "get_cwd", "{}")]))]);
    let conv = Conversation::new().unwrap();
    let cancel = Arc::new(TurnCancel::new());
    let tools = FakeTools { cancel_on_cwd: Some(cancel.clone()), ..Default::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, cancel);
    let events = turn_continuing(&mut agent, &tools, &no_gate(), "where am I");

    assert_eq!(tools.reached(), ["get_cwd"], "the second call must not run after the cancel");
    assert_eq!(provider.requests().len(), 1);
    assert!(texts(&events).is_empty(), "a cancel says nothing in the chat: {events:?}");
    assert_paired(&stored(&conv.history()));
}

/// Denials repeated every reply when continuing are still bounded: the model-call cap ends the turn, and the denied calls
/// never reach the tools.
#[test]
fn repeated_denials_when_continuing_end_at_the_model_call_cap() {
    let scripts: Vec<Script> = (1..=(MAX_MODEL_CALLS + 1))
        .map(|n| Script::json(tool_reply(&[(&format!("call_{n}"), "run_command", "{\"command\":\"pwd\"}")])))
        .collect();
    let provider = serve(scripts);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn_continuing(&mut agent, &tools, &no_gate(), "keep trying");

    assert_eq!(provider.requests().len(), MAX_MODEL_CALLS + 1, "the cap lets MAX_MODEL_CALLS replies run");
    assert!(tools.reached().is_empty(), "no denied command ran: {:?}", tools.reached());
    assert_eq!(
        texts(&events),
        [format!("I stopped after {MAX_MODEL_CALLS} model calls in one turn. The limit can be changed in Settings > Limits.")]
    );
    assert_paired(&stored(&conv.history()));
}

/// The user declines `request_integration`: the handshake does not run, the error goes back to the model, and the turn
/// goes on. The next call of the same reply runs, and the model is called again.
#[test]
fn a_declined_integration_does_not_end_the_turn() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_a", "request_integration", "{}"), ("call_b", "get_cwd", "{}")])),
        Script::json(text_reply("I will read the screen instead.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let gate = no_gate();
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| {
        if let AgentEvent::Integration { call_id, phase: "asking", .. } = &ev {
            assert!(gate.integrations().decide(call_id, false), "the ask is waiting");
        }
        log.lock().unwrap().push(ev);
    };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let ctx = AgentCtx::new(&tools, &gate, &emit);
    agent::run_turn(&mut agent, &UserMessage::text("integrate the ssh shell"), &ctx);
    let events = log.into_inner().unwrap();

    assert_eq!(*tools.integrations.lock().unwrap(), 0, "a declined shell is not integrated");
    assert_eq!(tools.reached(), ["get_cwd"], "the call after the decline ran");
    assert_eq!(provider.requests().len(), 2, "the model is called again after a decline");
    assert_eq!(decisions(&events), [("request_integration".to_string(), "denied", false), ("get_cwd".to_string(), "read", true)]);
    assert_eq!(texts(&events), ["I will read the screen instead."], "no 'stopped' notice");
    let msgs = stored(&conv.history());
    assert!(tool_content(&msgs, "call_a").starts_with("error: declined: the user did not integrate this shell"), "{msgs:?}");
    assert_eq!(tool_content(&msgs, "call_b"), "box:/home/u");
    assert_paired(&msgs);
}

/// Nobody answers `request_integration`: it times out as a decline, and the turn goes on as it does after a decline.
#[test]
fn an_unanswered_integration_does_not_end_the_turn() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_a", "request_integration", "{}"), ("call_b", "get_cwd", "{}")])),
        Script::json(text_reply("Nobody answered, so I will work from the screen.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &tools, &no_gate(), "integrate the ssh shell");

    assert_eq!(*tools.integrations.lock().unwrap(), 0);
    assert_eq!(tools.reached(), ["get_cwd"]);
    assert_eq!(provider.requests().len(), 2);
    assert_eq!(texts(&events), ["Nobody answered, so I will work from the screen."]);
    let msgs = stored(&conv.history());
    assert!(tool_content(&msgs, "call_a").starts_with("error: no answer: the user did not respond"), "{msgs:?}");
    assert_paired(&msgs);
}

#[test]
fn invalid_json_arguments_go_back_as_an_error_and_the_model_is_called_again() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "get_cwd", "{not json")])),
        Script::json(text_reply("Sorry, let me try again.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &tools, &no_gate(), "where am I");

    assert!(tools.reached().is_empty());
    assert_eq!(decisions(&events), Vec::new(), "a call that never parsed is not a tool call in the UI");
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let msgs = stored(&conv.history());
    assert_eq!(tool_content(&msgs, "call_1"), "error: arguments were not valid JSON");
    assert_paired(&msgs);
}

/// An unknown tool is an error the model sees. send_keys is no longer refused by the loop: it reaches the approval gate, which
/// refuses this call before any card, because no command of the agent's is running in the fake.
#[test]
fn unknown_tool_is_an_error_and_send_keys_goes_to_the_gate() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "frobnicate", "{}"), ("call_2", "send_keys", "{\"keys\":[\"Enter\"]}")])),
        Script::json(text_reply("Understood.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &tools, &no_gate(), "do things");

    assert!(tools.reached().is_empty(), "neither call reached the tools: {:?}", tools.reached());
    assert_eq!(provider.requests().len(), 2);
    let msgs = stored(&conv.history());
    assert!(
        tool_content(&msgs, "call_1").starts_with("error: unknown tool `frobnicate`: no tool with this name is available right now."),
        "{}",
        tool_content(&msgs, "call_1")
    );
    // The transcript shows the unknown call as unavailable, with its error (not as a missing row).
    assert!(
        events.iter().any(|ev| matches!(ev, AgentEvent::ToolResult { name, ok: false, decision, .. } if name == "frobnicate" && *decision == "unavailable")),
        "{events:?}"
    );
    assert_eq!(tool_content(&msgs, "call_2"), "error: send_keys is not available here");
    assert_paired(&msgs);
}

#[test]
fn provider_400_is_one_message_and_the_next_turn_works() {
    let provider = serve(vec![
        Script::error("400 Bad Request", json!({"error": {"message": "no-such-model is not a valid model ID", "code": 400}})),
        Script::json(text_reply("second answer")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let first = turn(&mut agent, &FakeTools::default(), &no_gate(), "first");

    assert_eq!(texts(&first), ["The provider returned HTTP 400: no-such-model is not a valid model ID"]);
    assert!(matches!(first.last(), Some(AgentEvent::Done)));
    assert_eq!(stored(&conv.history()), vec![json!({"role": "user", "content": "first"})]);

    let second = turn(&mut agent, &FakeTools::default(), &no_gate(), "second");
    assert_eq!(texts(&second), ["second answer"]);
    let requests = provider.requests();
    let roles: Vec<String> = body_of(&requests[1])["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(roles, ["system", "user", "user"], "the failed turn left its user message and nothing pending");
}

#[test]
fn cancel_during_the_model_call_returns_promptly_and_keeps_the_history_valid() {
    let provider = serve(vec![Script::stall()]);
    let conv = Conversation::new().unwrap();
    let cancel = Arc::new(TurnCancel::new());
    let mut agent = agent_for(&settings(&provider.url, true), &conv, cancel.clone());
    let canceller = {
        let cancel = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            cancel.cancel();
        })
    };
    let started = Instant::now();
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "hi");
    canceller.join().unwrap();

    assert!(started.elapsed() < Duration::from_secs(2), "cancel took {:?}", started.elapsed());
    assert!(texts(&events).is_empty() && deltas(&events).is_empty(), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Thinking { active: false })), "thinking must stop on cancel");
    assert_eq!(stored(&conv.history()), vec![json!({"role": "user", "content": "hi"})]);
}

#[test]
fn cancel_during_a_tool_call_closes_the_rest_without_another_model_call() {
    let provider = serve(vec![Script::json(tool_reply(&[("call_1", "get_cwd", "{}"), ("call_2", "get_cwd", "{}")]))]);
    let conv = Conversation::new().unwrap();
    let cancel = Arc::new(TurnCancel::new());
    let tools = FakeTools { cancel_on_cwd: Some(cancel.clone()), ..Default::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, cancel);
    let events = turn(&mut agent, &tools, &no_gate(), "where am I");

    assert_eq!(tools.reached(), ["get_cwd"], "the second call must not run after the cancel");
    assert_eq!(provider.requests().len(), 1);
    assert!(texts(&events).is_empty(), "a cancel says nothing in the chat: {events:?}");
    let msgs = stored(&conv.history());
    assert_eq!(tool_content(&msgs, "call_1"), "box:/home/u");
    assert_eq!(tool_content(&msgs, "call_2"), "cancelled");
    assert_paired(&msgs);
}

/// A fake shell whose command 7 is open, and whose finished summary of 7 exits 0.
fn shell_with_command_7() -> FakeTools {
    FakeTools {
        open: Mutex::new(vec![open_on_top(7)]),
        finished: Mutex::new(Some(finished_record(7, 0))),
        ..Default::default()
    }
}

#[test]
fn a_command_finishing_mid_stream_discards_the_partial_reply_and_asks_again() {
    let provider = serve(vec![Script::sse_stall(&sse_partial("Let me check")), Script::sse(&sse_text(&["Done."]))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    let tools = shell_with_command_7();
    // Command 7 exits as soon as the first text is on screen.
    let events = turn_hooked(&mut agent, &tools, "hi", |ev| {
        if matches!(ev, AgentEvent::TextDelta { .. }) {
            tools.open.lock().unwrap().clear();
        }
    });

    let shown = events.iter().position(|e| matches!(e, AgentEvent::TextDelta { text } if text == "Let me check"));
    let discard = events.iter().position(|e| matches!(e, AgentEvent::ReplyDiscarded));
    let redone = events.iter().position(|e| matches!(e, AgentEvent::TextDelta { text } if text == "Done."));
    let (shown, discard, redone) = (shown.unwrap(), discard.unwrap(), redone.unwrap());
    assert!(shown < discard && discard < redone, "the discard comes between the two replies: {events:?}");
    assert_eq!(
        stored(&conv.history()),
        vec![json!({"role": "user", "content": "hi"}), json!({"role": "assistant", "content": "Done."})],
        "the discarded text is not in the history"
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        system_of(&requests[1]).contains("Command 7 finished (exit 0) while you were replying."),
        "{}",
        system_of(&requests[1])
    );
    assert!(!requests[1].contains("Let me check"), "the discarded text is not sent again");
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
}

#[test]
fn a_command_finishing_after_the_stream_discards_the_reply_before_its_tool_calls_run() {
    let provider = serve(vec![Script::sse(SSE_CWD_CALL), Script::sse(&sse_text(&["All set."]))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    let tools = shell_with_command_7();
    // The streamed call is complete when the thinking state ends; command 7 exits then, before its call runs.
    let events = turn_hooked(&mut agent, &tools, "where am I", |ev| {
        if matches!(ev, AgentEvent::Thinking { active: false }) {
            tools.open.lock().unwrap().clear();
        }
    });

    assert!(events.iter().any(|e| matches!(e, AgentEvent::ReplyDiscarded)), "{events:?}");
    assert!(tools.reached().is_empty(), "the discarded call must not run: {:?}", tools.reached());
    assert_eq!(provider.requests().len(), 2);
    let msgs = stored(&conv.history());
    assert_eq!(
        msgs,
        vec![json!({"role": "user", "content": "where am I"}), json!({"role": "assistant", "content": "All set."})]
    );
    assert_paired(&msgs);
}

#[test]
fn a_command_finishing_during_a_non_streamed_reply_discards_it() {
    let provider = serve(vec![Script::json(text_reply("Let me check")), Script::json(text_reply("Done."))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let tools = shell_with_command_7();
    let events = turn_hooked(&mut agent, &tools, "hi", |ev| {
        if matches!(ev, AgentEvent::Thinking { active: false }) {
            tools.open.lock().unwrap().clear();
        }
    });

    let shown = events.iter().position(|e| matches!(e, AgentEvent::Text { text } if text == "Let me check"));
    let discard = events.iter().position(|e| matches!(e, AgentEvent::ReplyDiscarded));
    assert!(shown.unwrap() < discard.unwrap(), "{events:?}");
    assert_eq!(texts(&events), ["Let me check", "Done."]);
    assert_eq!(
        stored(&conv.history()),
        vec![json!({"role": "user", "content": "hi"}), json!({"role": "assistant", "content": "Done."})]
    );
    assert_eq!(provider.requests().len(), 2);
}

#[test]
fn a_command_still_open_when_the_reply_ends_does_not_discard_it() {
    let provider = serve(vec![Script::sse(&sse_text(&["Hel", "lo"]))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    let tools = FakeTools { open: Mutex::new(vec![open_on_top(7)]), ..Default::default() };
    let events = turn_hooked(&mut agent, &tools, "hi", |_| {});

    assert!(!events.iter().any(|e| matches!(e, AgentEvent::ReplyDiscarded)), "{events:?}");
    assert_eq!(deltas(&events), ["Hel", "lo"]);
    assert_eq!(provider.requests().len(), 1);
}

#[test]
fn after_three_discards_the_next_reply_stands() {
    let provider = serve(vec![
        Script::sse(SSE_CWD_CALL),
        Script::sse(SSE_CWD_CALL),
        Script::sse(SSE_CWD_CALL),
        Script::sse(SSE_CWD_CALL),
        Script::sse(&sse_text(&["Done."])),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    let tools = shell_with_command_7();
    // Each request starts with command 7 open, and it exits when the call is complete. A discard opens it again, so
    // the next request starts the same way. The fourth reply is the one that stands.
    let events = turn_hooked(&mut agent, &tools, "where am I", |ev| match ev {
        AgentEvent::Thinking { active: false } => tools.open.lock().unwrap().clear(),
        AgentEvent::ReplyDiscarded => tools.open.lock().unwrap().push(open_on_top(7)),
        _ => {}
    });

    let discards = events.iter().filter(|e| matches!(e, AgentEvent::ReplyDiscarded)).count();
    assert_eq!(discards, 3, "{events:?}");
    assert_eq!(tools.reached(), ["get_cwd"], "the fourth reply's call runs");
    assert_eq!(provider.requests().len(), 5);
    assert_eq!(deltas(&events), ["Done."]);
    assert_paired(&stored(&conv.history()));
}

#[test]
fn a_cancel_with_a_finished_command_keeps_the_partial_reply_as_before() {
    let provider = serve(vec![Script::sse_stall(&sse_partial("Let me check"))]);
    let conv = Conversation::new().unwrap();
    let cancel = Arc::new(TurnCancel::new());
    let mut agent = agent_for(&settings(&provider.url, true), &conv, cancel.clone());
    let tools = shell_with_command_7();
    // The user cancels and command 7 exits in the same moment. The cancel wins: the partial reply is kept, as for a cancel.
    let events = turn_hooked(&mut agent, &tools, "hi", |ev| {
        if matches!(ev, AgentEvent::TextDelta { .. }) {
            cancel.cancel();
            tools.open.lock().unwrap().clear();
        }
    });

    assert!(!events.iter().any(|e| matches!(e, AgentEvent::ReplyDiscarded)), "{events:?}");
    assert_eq!(
        stored(&conv.history()),
        vec![
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "Let me check\n\n[reply interrupted]"}),
        ]
    );
    assert_eq!(provider.requests().len(), 1);
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
}

/// One SSE reasoning delta with no end: the start of a reply that a test stops during its reasoning.
fn sse_reasoning(text: &str) -> String {
    format!("data: {}\n\n", json!({"choices": [{"index": 0, "delta": {"reasoning_content": text}}]}))
}

#[test]
fn a_cancel_during_reasoning_keeps_the_reasoning_with_the_marker_and_never_sends_it() {
    let provider = serve(vec![Script::sse_stall(&sse_reasoning("Let me think")), Script::sse(&sse_text(&["Ok"]))]);
    let conv = Conversation::new().unwrap();
    let cancel = Arc::new(TurnCancel::new());
    let mut agent = agent_for(&settings(&provider.url, true), &conv, cancel.clone());
    let events = turn_hooked(&mut agent, &FakeTools::default(), "hi", |ev| {
        if matches!(ev, AgentEvent::ReasoningDelta { .. }) {
            cancel.cancel();
        }
    });

    assert!(texts(&events).is_empty() && deltas(&events).is_empty(), "{events:?}");
    assert_eq!(
        stored_raw(&conv.history()),
        vec![
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "[reply interrupted]", (REASONING_KEY): "Let me think"}),
        ]
    );
    // The next request has the marker and not the reasoning.
    let mut next = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    turn(&mut next, &FakeTools::default(), &no_gate(), "again");
    let body = &provider.requests()[1];
    assert!(body.contains("[reply interrupted]"), "{body}");
    assert!(!body.contains("Let me think") && !body.contains(REASONING_KEY), "{body}");
}

#[test]
fn a_cancel_after_text_keeps_the_reasoning_with_the_partial_text() {
    let body = format!("{}{}", sse_reasoning("Let me check"), sse_partial("Checking"));
    let provider = serve(vec![Script::sse_stall(&body)]);
    let conv = Conversation::new().unwrap();
    let cancel = Arc::new(TurnCancel::new());
    let mut agent = agent_for(&settings(&provider.url, true), &conv, cancel.clone());
    turn_hooked(&mut agent, &FakeTools::default(), "hi", |ev| {
        if matches!(ev, AgentEvent::TextDelta { .. }) {
            cancel.cancel();
        }
    });

    assert_eq!(
        stored_raw(&conv.history()),
        vec![
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "Checking\n\n[reply interrupted]", (REASONING_KEY): "Let me check"}),
        ]
    );
}

#[test]
fn a_completed_reply_keeps_its_reasoning_in_the_history_but_not_on_the_wire() {
    let sse = "\
data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Let me think.\"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done\"}}]}\n\n\
data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";
    let provider = serve(vec![Script::sse(sse), Script::sse(&sse_text(&["Next"]))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &FakeTools::default(), &no_gate(), "hi");
    assert_eq!(
        stored_raw(&conv.history())[1],
        json!({"role": "assistant", "content": "Done", (REASONING_KEY): "Let me think."})
    );
    turn(&mut agent, &FakeTools::default(), &no_gate(), "again");
    let body = &provider.requests()[1];
    assert!(!body.contains("Let me think") && !body.contains(REASONING_KEY), "{body}");
    assert!(body.contains("Done"), "{body}");
}

#[test]
fn the_command_past_the_per_turn_cap_gets_the_limit_error() {
    // One more call than the cap, all in one reply: the last one is refused, the others run.
    let over = MAX_COMMANDS_PER_TURN + 1;
    let calls: Vec<(String, &str, String)> =
        (1..=over).map(|n| (format!("call_{n}"), "run_command", format!("{{\"command\":\"echo {n}\"}}"))).collect();
    let call_refs: Vec<(&str, &str, &str)> = calls.iter().map(|(id, name, args)| (id.as_str(), *name, args.as_str())).collect();
    let provider = serve(vec![Script::json(tool_reply(&call_refs)), Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let gate = no_gate();
    gate.set_auto_approve(true, AutoScope::shell(0));
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &tools, &gate, "run too many things");

    assert_eq!(tools.reached().iter().filter(|n| *n == "run_command").count(), MAX_COMMANDS_PER_TURN);
    let msgs = stored(&conv.history());
    assert!(tool_content(&msgs, &format!("call_{MAX_COMMANDS_PER_TURN}")).starts_with('{'), "the last allowed one ran");
    assert_eq!(
        tool_content(&msgs, &format!("call_{over}")),
        "error: per-turn command limit reached; ask the user to continue"
    );
    assert_paired(&msgs);
}

#[test]
fn the_model_call_cap_stops_the_turn_and_runs_nothing_after_it() {
    let scripts: Vec<Script> = (1..=(MAX_MODEL_CALLS + 1))
        .map(|n| Script::json(tool_reply(&[(&format!("call_{n}"), "get_cwd", "{}")])))
        .collect();
    let provider = serve(scripts);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &tools, &no_gate(), "keep looking");

    assert_eq!(provider.requests().len(), MAX_MODEL_CALLS + 1, "the cap lets MAX_MODEL_CALLS replies run");
    assert_eq!(tools.reached().len(), MAX_MODEL_CALLS, "the last reply's calls are not run");
    assert_eq!(
        texts(&events),
        [format!("I stopped after {MAX_MODEL_CALLS} model calls in one turn. The limit can be changed in Settings > Limits.")]
    );
    let msgs = stored(&conv.history());
    let last = msgs.last().unwrap();
    assert_eq!(last["role"], "tool");
    assert!(last["content"].as_str().unwrap().contains("model call limit"), "{last}");
    assert_paired(&msgs);
}

/// Runs one turn with `steer` as its mailbox (the caller opens it). `on_event` sees each event as it is emitted, so a test
/// can steer at a given point. Returns every event, `Done` included.
fn turn_steered(
    agent: &mut LlmAgent,
    tools: &dyn AgentTools,
    steer: &Steer,
    text: &str,
    on_event: impl Fn(&AgentEvent),
) -> Vec<AgentEvent> {
    let gate = no_gate();
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| {
        on_event(&ev);
        log.lock().unwrap().push(ev);
    };
    let ctx = AgentCtx::new(tools, &gate, &emit).with_steer(steer);
    agent::run_turn(agent, &UserMessage::text(text), &ctx);
    log.into_inner().unwrap()
}

/// The ids and texts of the `steer_injected` events, in order.
fn injections(events: &[AgentEvent]) -> Vec<(Vec<u64>, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SteerInjected { ids, text, .. } => Some((ids.clone(), text.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_steer_during_a_call_skips_the_calls_after_it_and_goes_in_before_the_next_model_call() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "get_cwd", "{}"), ("call_2", "get_cwd", "{}")])),
        Script::json(text_reply("changing course")),
    ]);
    let conv = Conversation::new().unwrap();
    let steer = Arc::new(Steer::default());
    steer.open();
    let tools = FakeTools { steer_on_cwd: Some((steer.clone(), vec![(7, "change of plan")], SteerMode::All)), ..FakeTools::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn_steered(&mut agent, &tools, &steer, "where am I", |_| {});

    assert_eq!(tools.reached(), ["get_cwd"], "the call after the steer is not run");
    assert_eq!(texts(&events), ["changing course"]);
    assert_eq!(injections(&events), [(vec![7], "change of plan".to_string())]);
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let messages = body_of(&requests[1])["messages"].as_array().unwrap().clone();
    assert_paired(&messages);
    assert_eq!(tool_content(&messages, "call_1"), "box:/home/u", "the running call finished with its result");
    assert_eq!(tool_content(&messages, "call_2"), STEER_SKIPPED);
    assert_eq!(messages[messages.len() - 2]["tool_call_id"], "call_2", "the steer comes after the tool results");
    assert_eq!(messages.last().unwrap(), &json!({"role": "user", "content": "change of plan"}), "no steer marker goes to the provider");
    // `stored` is the wire copy, which leaves the marker out; the saved snapshot keeps it.
    assert!(conv.history().lock().unwrap().snapshot().iter().any(|m| m["steer"] == json!(true)), "the steer is stored, marked");
}

#[test]
fn a_steer_sent_during_a_plain_reply_is_answered_by_one_more_model_call() {
    let provider = serve(vec![
        Script::json(text_reply("first answer")),
        Script::json(text_reply("answer to the steer")),
    ]);
    let conv = Conversation::new().unwrap();
    let steer = Steer::default();
    steer.open();
    // The steer lands while the first reply is being shown, so it is waiting when the reply ends.
    let fired = std::cell::Cell::new(false);
    let events = turn_steered(&mut agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &steer, "hello", |ev| {
        if matches!(ev, AgentEvent::Text { .. }) && !fired.replace(true) {
            steer.accept(steering(7, "also this"), SteerMode::All);
        }
    });

    assert_eq!(texts(&events), ["first answer", "answer to the steer"]);
    assert_eq!(injections(&events), [(vec![7], "also this".to_string())]);
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "the turn went on: one more model call");
    let messages = body_of(&requests[1])["messages"].as_array().unwrap().clone();
    assert_eq!(messages.last().unwrap(), &json!({"role": "user", "content": "also this"}));
    assert_eq!(messages[messages.len() - 2]["content"], "first answer");
    assert!(!steer.pending(), "nothing is left waiting");
}

#[test]
fn mode_one_takes_one_waiting_steer_per_step() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "get_cwd", "{}")])),
        Script::json(text_reply("reply to first")),
        Script::json(text_reply("reply to second")),
    ]);
    let conv = Conversation::new().unwrap();
    let steer = Arc::new(Steer::default());
    steer.open();
    let tools = FakeTools {
        steer_on_cwd: Some((steer.clone(), vec![(7, "first"), (8, "second")], SteerMode::One)),
        ..FakeTools::default()
    };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn_steered(&mut agent, &tools, &steer, "start", |_| {});

    assert_eq!(injections(&events), [(vec![7], "first".to_string()), (vec![8], "second".to_string())]);
    assert_eq!(texts(&events), ["reply to first", "reply to second"]);
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    let last_of = |raw: &String| body_of(raw)["messages"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last_of(&requests[1]), json!({"role": "user", "content": "first"}));
    assert_eq!(last_of(&requests[2]), json!({"role": "user", "content": "second"}));
}

#[test]
fn mode_all_takes_every_waiting_steer_as_one_message() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "get_cwd", "{}")])),
        Script::json(text_reply("reply to both")),
    ]);
    let conv = Conversation::new().unwrap();
    let steer = Arc::new(Steer::default());
    steer.open();
    let tools = FakeTools {
        steer_on_cwd: Some((steer.clone(), vec![(7, "first"), (8, "second")], SteerMode::All)),
        ..FakeTools::default()
    };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn_steered(&mut agent, &tools, &steer, "start", |_| {});

    assert_eq!(injections(&events), [(vec![7, 8], "first\n\nsecond".to_string())]);
    assert_eq!(provider.requests().len(), 2);
}

#[test]
fn a_cancelled_turn_leaves_its_waiting_steers_to_be_given_back() {
    let provider = serve(vec![Script::json(tool_reply(&[("call_1", "get_cwd", "{}"), ("call_2", "get_cwd", "{}")]))]);
    let conv = Conversation::new().unwrap();
    let cancel = Arc::new(TurnCancel::new());
    let steer = Arc::new(Steer::default());
    steer.open();
    let tools = FakeTools {
        cancel_on_cwd: Some(cancel.clone()),
        steer_on_cwd: Some((steer.clone(), vec![(7, "never sent")], SteerMode::All)),
        ..FakeTools::default()
    };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, cancel);
    let events = turn_steered(&mut agent, &tools, &steer, "start", |_| {});

    assert_eq!(tools.reached(), ["get_cwd"], "the cancel stops the calls after the first");
    assert!(injections(&events).is_empty());
    assert_eq!(provider.requests().len(), 1, "no model call after a cancel");
    // What the app does on a cancel and at the turn's end: the mailbox closes and gives back what waits.
    let returned: Vec<u64> = steer.close_and_take().iter().map(|item| item.id).collect();
    assert_eq!(returned, vec![7]);
    assert!(!steer.accept(steering(8, "late"), SteerMode::All), "a closed mailbox refuses");
    assert_paired(&stored(&conv.history()));
}

#[test]
fn a_failed_turn_leaves_its_waiting_steers_to_be_given_back() {
    let provider = serve(vec![Script::error("400 Bad Request", json!({"error": {"message": "no-such-model", "code": 400}}))]);
    let conv = Conversation::new().unwrap();
    let steer = Steer::default();
    steer.open();
    // The steer lands before the request is sent (the context usage event comes first), so the failing reply leaves it waiting.
    let fired = std::cell::Cell::new(false);
    let events = turn_steered(&mut agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &steer, "hello", |ev| {
        if matches!(ev, AgentEvent::ContextUsage(_)) && !fired.replace(true) {
            steer.accept(steering(7, "waiting"), SteerMode::All);
        }
    });

    assert!(injections(&events).is_empty());
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
    let returned: Vec<u64> = steer.close_and_take().iter().map(|item| item.id).collect();
    assert_eq!(returned, vec![7]);
}

#[test]
fn a_steer_does_not_lift_the_model_call_cap() {
    let scripts: Vec<Script> = (1..=(MAX_MODEL_CALLS + 1))
        .map(|n| Script::json(tool_reply(&[(&format!("call_{n}"), "get_cwd", "{}")])))
        .collect();
    let provider = serve(scripts);
    let conv = Conversation::new().unwrap();
    let steer = Arc::new(Steer::default());
    steer.open();
    let tools = FakeTools { steer_on_cwd: Some((steer.clone(), vec![(7, "keep going")], SteerMode::All)), ..FakeTools::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn_steered(&mut agent, &tools, &steer, "keep looking", |_| {});

    assert_eq!(injections(&events).len(), 1, "the steer went in once");
    assert_eq!(provider.requests().len(), MAX_MODEL_CALLS + 1, "the steer's model call counts against the cap");
    assert_eq!(
        texts(&events),
        [format!("I stopped after {MAX_MODEL_CALLS} model calls in one turn. The limit can be changed in Settings > Limits.")]
    );
    assert_paired(&stored(&conv.history()));
}

/// One of the agent's own commands, open and on top, as the observer reports it while it runs.
fn open_on_top(id: u64) -> OpenAgentRecord {
    OpenAgentRecord { id, call_id: "run-1".into(), command: "sleep 30".into(), age: Duration::from_secs(20), on_top: true }
}

/// Model calls per turn: a lowered cap lets that many replies run and stops the turn at the next one, and the
/// notice names the cap and its value.
#[test]
fn a_lowered_model_call_cap_stops_at_that_many_replies() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "get_cwd", "{}")])),
        Script::json(tool_reply(&[("call_2", "get_cwd", "{}")])),
        Script::json(tool_reply(&[("call_3", "get_cwd", "{}")])),
        Script::json(tool_reply(&[("call_4", "get_cwd", "{}")])),
        Script::json(text_reply("never asked for")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let limits = LimitsSettings { max_model_calls: 3, ..LimitsSettings::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_limits(limits);
    let events = turn(&mut agent, &tools, &no_gate(), "keep looking");

    assert_eq!(provider.requests().len(), 4, "the fourth reply reached the cap");
    assert_eq!(tools.reached(), ["get_cwd", "get_cwd", "get_cwd"], "the fourth reply's call is not run");
    assert_eq!(
        texts(&events),
        ["I stopped after 3 model calls in one turn. The limit can be changed in Settings > Limits."]
    );
    assert!(tool_content(&stored(&conv.history()), "call_4").contains("model call limit"));
    assert_paired(&stored(&conv.history()));
}

/// An unlimited model-call cap does not stop at 50, nor at any other number: the turn ends when the model answers.
#[test]
fn an_unlimited_model_call_cap_does_not_stop_at_fifty() {
    let mut scripts: Vec<Script> = (1..=54).map(|n| Script::json(tool_reply(&[(&format!("call_{n}"), "get_cwd", "{}")]))).collect();
    scripts.push(Script::json(text_reply("done")));
    let provider = serve(scripts);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let limits = LimitsSettings { model_calls_unlimited: true, ..LimitsSettings::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_limits(limits);
    let events = turn(&mut agent, &tools, &no_gate(), "keep looking");

    assert_eq!(provider.requests().len(), 55, "more than the default cap of 50 model calls ran");
    assert_eq!(tools.reached().len(), 54, "every reply's calls ran");
    assert_eq!(texts(&events), ["done"], "no limit notice");
    assert_paired(&stored(&conv.history()));
}

/// While the agent's command runs, a reply whose calls are all wait, get_screen or send_keys is a polling reply. Those do not
/// count toward the model-call cap, which is set low here: the turn runs five of them under a cap of three.
#[test]
fn polling_replies_do_not_count_toward_the_model_call_cap() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "wait", "{\"seconds\":1}")])),
        Script::json(tool_reply(&[("call_2", "get_screen", "{}")])),
        Script::json(tool_reply(&[("call_3", "wait", "{\"seconds\":1}"), ("call_4", "send_keys", "{\"keys\":[\"Enter\"]}")])),
        Script::json(tool_reply(&[("call_5", "wait", "{\"seconds\":1}")])),
        Script::json(tool_reply(&[("call_6", "get_screen", "{}")])),
        Script::json(text_reply("done")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    tools.open.lock().unwrap().push(open_on_top(7));
    let limits = LimitsSettings { max_model_calls: 3, ..LimitsSettings::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_limits(limits);
    let events = turn(&mut agent, &tools, &no_gate(), "watch it");

    assert_eq!(provider.requests().len(), 6, "five polling replies and the answer");
    assert_eq!(tools.reached(), ["wait", "get_screen", "wait", "wait", "get_screen"]);
    assert_eq!(texts(&events), ["done"], "no limit notice");
    assert_paired(&stored(&conv.history()));
}

/// The polling cap stops the turn at its own value, and the notice says it is the polling cap. The model-call cap is left at
/// 10 here, so a reply that counted there would not stop the turn: the stop is the polling one.
#[test]
fn polling_replies_stop_at_the_polling_cap() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "wait", "{\"seconds\":1}")])),
        Script::json(tool_reply(&[("call_2", "get_screen", "{}")])),
        Script::json(tool_reply(&[("call_3", "wait", "{\"seconds\":1}")])),
        Script::json(tool_reply(&[("call_4", "wait", "{\"seconds\":1}")])),
        Script::json(text_reply("never asked for")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    tools.open.lock().unwrap().push(open_on_top(7));
    let limits = LimitsSettings { max_model_calls: 10, max_poll_calls: 3, ..LimitsSettings::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_limits(limits);
    let events = turn(&mut agent, &tools, &no_gate(), "watch it");

    assert_eq!(provider.requests().len(), 4, "the fourth polling reply reached the polling cap");
    assert_eq!(tools.reached(), ["wait", "get_screen", "wait"], "the fourth reply's call is not run");
    assert_eq!(
        texts(&events),
        [
            "I stopped after 3 polling calls in one turn (wait, get_screen or send_keys while a command you started is running). \
             The limit can be changed in Settings > Limits."
        ]
    );
    let msgs = stored(&conv.history());
    assert!(tool_content(&msgs, "call_4").contains("polling call limit"), "{msgs:?}");
    assert_paired(&msgs);
}

/// A reply with any call that is not a polling call counts toward the model-call cap, not the polling cap. Here the middle reply
/// mixes a wait with get_cwd, so the cap of two model calls lets two counted replies run and stops the turn at the fourth reply.
#[test]
fn a_mixed_reply_counts_as_a_model_call() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "wait", "{\"seconds\":1}")])),
        Script::json(tool_reply(&[("call_2", "wait", "{\"seconds\":1}"), ("call_3", "get_cwd", "{}")])),
        Script::json(tool_reply(&[("call_4", "get_cwd", "{}")])),
        Script::json(tool_reply(&[("call_5", "get_cwd", "{}")])),
        Script::json(text_reply("never asked for")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    tools.open.lock().unwrap().push(open_on_top(7));
    let limits = LimitsSettings { max_model_calls: 2, max_poll_calls: 10, ..LimitsSettings::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_limits(limits);
    let events = turn(&mut agent, &tools, &no_gate(), "watch it");

    assert_eq!(provider.requests().len(), 4);
    assert_eq!(tools.reached(), ["wait", "wait", "get_cwd", "get_cwd"], "the fourth reply's call is not run");
    assert_eq!(
        texts(&events),
        ["I stopped after 2 model calls in one turn. The limit can be changed in Settings > Limits."]
    );
    assert_paired(&stored(&conv.history()));
}

/// Without a command of the agent's running, a wait is an ordinary model call: it counts toward the model-call cap.
#[test]
fn a_wait_with_no_agent_command_running_is_a_model_call() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "wait", "{\"seconds\":1}")])),
        Script::json(tool_reply(&[("call_2", "wait", "{\"seconds\":1}")])),
        Script::json(tool_reply(&[("call_3", "wait", "{\"seconds\":1}")])),
        Script::json(text_reply("never asked for")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let limits = LimitsSettings { max_model_calls: 2, max_poll_calls: 10, ..LimitsSettings::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_limits(limits);
    let events = turn(&mut agent, &tools, &no_gate(), "wait a bit");

    assert_eq!(provider.requests().len(), 3, "the third reply reached the model-call cap");
    assert_eq!(tools.reached(), ["wait", "wait"], "the third reply's call is not run");
    assert_eq!(
        texts(&events),
        ["I stopped after 2 model calls in one turn. The limit can be changed in Settings > Limits."]
    );
}

/// The saved commands cap is the one that applies: a cap of 4 lets four run_command calls through, not the default 30.
#[test]
fn the_saved_commands_cap_is_used() {
    let calls: Vec<(String, &str, String)> =
        (1..=6).map(|n| (format!("call_{n}"), "run_command", format!("{{\"command\":\"echo {n}\"}}"))).collect();
    let call_refs: Vec<(&str, &str, &str)> = calls.iter().map(|(id, name, args)| (id.as_str(), *name, args.as_str())).collect();
    let provider = serve(vec![Script::json(tool_reply(&call_refs)), Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let gate = no_gate();
    gate.set_auto_approve(true, AutoScope::shell(0));
    let limits = LimitsSettings { max_commands_per_turn: 4, ..LimitsSettings::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_limits(limits);
    turn(&mut agent, &tools, &gate, "run six things");

    assert_eq!(tools.reached().iter().filter(|n| *n == "run_command").count(), 4);
    let msgs = stored(&conv.history());
    assert!(tool_content(&msgs, "call_4").starts_with('{'), "the fourth ran");
    assert_eq!(tool_content(&msgs, "call_5"), "error: per-turn command limit reached; ask the user to continue");
    assert_paired(&msgs);
}

#[test]
fn the_request_carries_the_system_prompt_tools_auth_session_header_and_history() {
    let provider = serve(vec![Script::json(text_reply("first answer")), Script::json(text_reply("second answer"))]);
    let conv = Conversation::new().unwrap();
    let mut s = settings(&provider.url, false);
    s.headers = vec![("x-opencode-session".to_string(), "{session_id}".to_string())];
    let mut agent = agent_for(&s, &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &FakeTools::default(), &no_gate(), "first question");
    turn(&mut agent, &FakeTools::default(), &no_gate(), "second question");

    let requests = provider.requests();
    assert_eq!(header_of(&requests[1], "authorization"), Some(format!("Bearer {KEY}")));
    assert_eq!(header_of(&requests[1], "x-opencode-session"), Some(conv.id()), "the placeholder is the conversation id");
    assert!(conv.id().starts_with("ses_") && conv.id().len() == 36);
    assert!(header_of(&requests[1], "user-agent").is_some_and(|ua| ua.starts_with("watt-terminal/")));

    let first = body_of(&requests[0]);
    assert_eq!(first["model"], MODEL);
    assert_eq!(first["stream"], false);
    let names: Vec<&str> = first["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"get_cwd") && names.contains(&"run_command"), "{names:?}");
    assert!(names.contains(&"send_keys"), "send_keys is advertised: {names:?}");
    assert_eq!(names.len(), prompt::tool_definitions().len());

    let second = body_of(&requests[1]);
    let messages = second["messages"].as_array().unwrap();
    assert_eq!(messages[0], json!({"role": "system", "content": prompt::system_prompt()}));
    assert_eq!(messages[1], json!({"role": "user", "content": "first question"}));
    assert_eq!(messages[2], json!({"role": "assistant", "content": "first answer"}));
    assert_eq!(messages[3], json!({"role": "user", "content": "second question"}));
}

#[test]
fn the_system_text_names_the_terminals_only_when_there_are_two_or_more() {
    let line = "Terminals: t1 (default), t2. Pass `terminal` to pick one; the default is the first, not the last one used. File tools use that terminal's project folder. The environment, project instructions and skills describe the default terminal.";
    let cases = [(vec![], None), (vec!["t1".to_string()], None), (vec!["t1".to_string(), "t2".to_string()], Some(line))];
    for (ids, expected) in cases {
        let provider = serve(vec![Script::json(text_reply("a"))]);
        let conv = Conversation::new().unwrap();
        let s = settings(&provider.url, false);
        let mut agent = agent_for(&s, &conv, Arc::new(TurnCancel::new()));
        let tools = FakeTools { terminals: ids.clone(), ..FakeTools::default() };
        turn(&mut agent, &tools, &no_gate(), "hi");

        let system = body_of(&provider.requests()[0])["messages"][0]["content"].as_str().unwrap().to_string();
        let want = match expected {
            Some(line) => format!("{}\n\n{line}", prompt::system_prompt()),
            None => prompt::system_prompt(),
        };
        assert_eq!(system, want, "terminals {ids:?}");
    }
}

#[test]
fn the_key_never_reaches_events_or_history() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_1", "run_command", "{\"command\":\"echo token\"}")])),
        Script::json(text_reply("done")),
        Script::error("401 Unauthorized", json!({"error": {"message": format!("invalid key {KEY}"), "code": 401}})),
    ]);
    let conv = Conversation::new().unwrap();
    // The command's output contains the key, as if a program printed it.
    let tools = FakeTools { command_output: Some(format!("token is {KEY} end\n")), ..Default::default() };
    let gate = no_gate();
    gate.set_auto_approve(true, AutoScope::shell(0));
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));

    let mut all_events = Vec::new();
    all_events.extend(turn(&mut agent, &tools, &gate, "print the token"));
    all_events.extend(turn(&mut agent, &tools, &gate, "thanks"));
    all_events.extend(turn(&mut agent, &tools, &gate, "again"));
    // The ToolResult event carries the tool's full result by design (the UI shows what the terminal shows), so the
    // printed copy of the key is allowed there. Every other event must be free of it.
    let other_events: Vec<&AgentEvent> = all_events.iter().filter(|e| !matches!(e, AgentEvent::ToolResult { .. })).collect();
    let serialized_events = serde_json::to_string(&other_events).unwrap();
    assert!(!serialized_events.contains(KEY), "the key reached an event other than the raw tool result");
    assert!(tool_result_has_raw_output(&all_events), "the UI's ToolResult keeps the full result");
    assert!(texts(&all_events).iter().any(|t| t.starts_with("The provider returned HTTP 401")));

    let stored_text = serde_json::to_string(&stored(&conv.history())).unwrap();
    assert!(!stored_text.contains(KEY), "the key reached the history");
    assert!(stored_text.contains("[REDACTED]"), "the printed key was replaced in the tool result");

    let requests = provider.requests();
    let body_after_tool = requests[1].split_once("\r\n\r\n").unwrap().1;
    assert!(!body_after_tool.contains(KEY), "the key reached the model");
}

#[test]
fn new_conversation_clears_the_history_and_rotates_the_id() {
    let provider = serve(vec![Script::json(text_reply("one"))]);
    let conv = Conversation::new().unwrap();
    let before = conv.id();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &FakeTools::default(), &no_gate(), "hello");
    assert_eq!(stored(&conv.history()).len(), 2);

    conv.reset().unwrap();
    assert!(stored(&conv.history()).is_empty());
    assert_ne!(conv.id(), before);
}

/// The arguments of a `todo_write` call, as the model sends them (a JSON string).
fn todo_args(items: &[(&str, &str)]) -> String {
    let items: Vec<Value> = items.iter().map(|(content, status)| json!({"content": content, "status": status})).collect();
    json!({"items": items}).to_string()
}

/// The system message of a request, as the provider received it.
fn system_of(raw: &str) -> String {
    body_of(raw)["messages"][0]["content"].as_str().expect("system content").to_string()
}

const LIST_BLOCK: &str = "Your todo list (update it with todo_write):\nCurrent: fix the bug\nDone: read the code\nPending: run the tests";

#[test]
fn todo_write_replaces_the_list_is_shown_on_the_next_call_and_is_reported_as_a_tool() {
    let args = todo_args(&[("read the code", "completed"), ("fix the bug", "in_progress"), ("run the tests", "pending")]);
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_t1", "todo_write", &args)])),
        Script::json(text_reply("working on it")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let gate = no_gate();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &tools, &gate, "plan the work");

    // Handled inside the loop: no backend call, no approval card, and no command counted.
    assert!(tools.reached().is_empty(), "todo_write reached the backend: {:?}", tools.reached());
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::ApprovalRequest { .. } | AgentEvent::AgentControl { .. })));
    assert_eq!(decisions(&events), [("todo_write".to_string(), "read", true)]);
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "todo_write")));
    let update: Vec<&Vec<todo::Todo>> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TodoUpdate { items } => Some(items),
            _ => None,
        })
        .collect();
    assert_eq!(update.len(), 1, "one update event for one successful call");
    assert_eq!(update[0].len(), 3);
    assert_eq!(update[0][1].status, todo::TodoStatus::InProgress);
    assert_eq!(conv.todos().lock().unwrap().clone(), update[0].clone(), "the conversation holds the list");

    // The model is told the outcome under its call id, and the next request carries the list.
    let requests = provider.requests();
    assert!(body_of(&requests[0])["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "todo_write"));
    assert_eq!(system_of(&requests[1]), format!("{}\n\n{LIST_BLOCK}", prompt::system_prompt()));
    let msgs = stored(&conv.history());
    assert_paired(&msgs);
    assert_eq!(tool_content(&msgs, "call_t1"), "todo list updated: 1 done, 1 in progress, 1 pending");
    assert!(!serde_json::to_string(&msgs).unwrap().contains("Your todo list"), "the block is never stored");
}

#[test]
fn the_list_survives_across_turns_and_an_empty_list_clears_the_block() {
    let first = todo_args(&[("read the code", "completed"), ("fix the bug", "in_progress")]);
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_a", "todo_write", &first)])),
        Script::json(text_reply("step one done")),
        // Second turn: no tool call, the list is still in the request.
        Script::json(text_reply("still going")),
        // Third turn: the model clears the list.
        Script::json(tool_reply(&[("call_b", "todo_write", "{\"items\":[]}")])),
        Script::json(text_reply("cleared")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &FakeTools::default(), &no_gate(), "start");
    turn(&mut agent, &FakeTools::default(), &no_gate(), "continue");
    let requests = provider.requests();
    assert_eq!(system_of(&requests[2]), format!("{}\n\n{}", prompt::system_prompt(), "Your todo list (update it with todo_write):\nCurrent: fix the bug\nDone: read the code"));

    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "finish up");
    let requests = provider.requests();
    assert_eq!(requests.len(), 5);
    assert!(conv.todos().lock().unwrap().clone().is_empty(), "the empty list cleared the conversation's list");
    let cleared = events.iter().any(|e| matches!(e, AgentEvent::TodoUpdate { items } if items.is_empty()));
    assert!(cleared, "clearing is reported as an update with no items");
    assert_eq!(system_of(&requests[4]), prompt::system_prompt(), "no block once the list is empty");
}

#[test]
fn an_invalid_todo_write_changes_nothing_and_the_model_reads_why() {
    let bad = todo_args(&[("a", "in_progress"), ("b", "in_progress")]);
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_bad", "todo_write", &bad)])),
        Script::json(text_reply("I will fix that")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "plan");

    assert!(!events.iter().any(|e| matches!(e, AgentEvent::TodoUpdate { .. })), "a refused list is not announced");
    assert_eq!(decisions(&events), [("todo_write".to_string(), "read", false)]);
    assert!(conv.todos().lock().unwrap().clone().is_empty());
    let requests = provider.requests();
    assert_eq!(system_of(&requests[1]), prompt::system_prompt());
    let msgs = stored(&conv.history());
    assert_paired(&msgs);
    let text = tool_content(&msgs, "call_bad");
    assert!(text.starts_with("error: ") && text.contains("exactly one in_progress"), "{text}");
}

/// One skill folder, `demo`, under a fresh root in the temp dir. The caller removes the root.
fn skill_root(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("watt-terminal-test-{}-skills-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let demo = root.join("demo");
    std::fs::create_dir_all(demo.join("scripts")).unwrap();
    std::fs::write(demo.join("SKILL.md"), "---\nname: demo\ndescription: Demo skill\n---\nStep one.\n").unwrap();
    std::fs::write(demo.join("scripts").join("check.sh"), "echo ok").unwrap();
    root
}

/// The `skill` tool is a read: no card and no backend call. Its text reaches the model under its call id, a missing
/// file or an unknown name is an error the model reads, and the system message names the skill only for a turn that
/// has skills. The listing never enters the stored history.
#[test]
fn skill_tool_is_a_read_and_the_system_message_lists_the_skill() {
    let root = skill_root("loads");
    let mut index = skills::scan(&[Root { dir: root.clone(), source: skills::Source::Watt }]);
    // The default approval level (auto): a skill loads with no card.
    index.apply_levels(skills::SkillLevel::Auto, &Default::default());
    let provider = serve(vec![
        Script::json(tool_reply(&[
            ("call_s1", "skill", r#"{"name":"demo"}"#),
            ("call_s2", "skill", r#"{"name":"demo","file":"scripts/check.sh"}"#),
            ("call_s3", "skill", r#"{"name":"nope"}"#),
        ])),
        Script::json(text_reply("done")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_skills(Arc::new(index));
    let events = turn(&mut agent, &tools, &no_gate(), "use the demo skill");

    assert!(tools.reached().is_empty(), "skill reached the backend: {:?}", tools.reached());
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::ApprovalRequest { .. })), "no approval card");
    assert_eq!(
        decisions(&events),
        [("skill".to_string(), "read", true), ("skill".to_string(), "read", true), ("skill".to_string(), "read", false)]
    );

    let requests = provider.requests();
    assert!(body_of(&requests[0])["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "skill"));
    let system = system_of(&requests[0]);
    assert!(system.starts_with(&prompt::system_prompt()), "the base prompt comes first");
    assert!(system.contains("- demo: Demo skill"), "{system}");

    let msgs = stored(&conv.history());
    assert_paired(&msgs);
    let body = tool_content(&msgs, "call_s1");
    assert!(body.starts_with("Step one.") && body.contains("Files: scripts/check.sh"), "{body}");
    assert_eq!(tool_content(&msgs, "call_s2"), "echo ok");
    assert!(tool_content(&msgs, "call_s3").starts_with("error: unknown skill 'nope'. Available: demo"));
    assert!(!serde_json::to_string(&msgs).unwrap().contains("reusable instruction packs"), "the listing is never stored");
    let _ = std::fs::remove_dir_all(&root);
}

/// Runs one turn with a gate that answers every approval card with `approve`, and returns the events.
fn turn_approving(agent: &mut LlmAgent, tools: &FakeTools, gate: &ApprovalGate, text: &str, approve: bool) -> Vec<AgentEvent> {
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| {
        if let AgentEvent::ApprovalRequest { call_id, .. } = &ev {
            assert!(gate.decide(call_id, approve), "the card is waiting");
        }
        log.lock().unwrap().push(ev);
    };
    let ctx = AgentCtx::new(tools, gate, &emit);
    agent::run_turn(agent, &UserMessage::text(text), &ctx);
    log.into_inner().unwrap()
}

/// A skill set to ask: the first call asks once, and the same skill's later calls in the turn (its file too) run with no
/// card. An unknown name is refused without a card.
#[test]
fn a_skill_set_to_ask_is_approved_once_for_the_turn() {
    let root = skill_root("ask-once");
    let mut index = skills::scan(&[Root { dir: root.clone(), source: skills::Source::Watt }]);
    index.apply_levels(skills::SkillLevel::Ask, &Default::default());
    let provider = serve(vec![
        Script::json(tool_reply(&[
            ("call_a1", "skill", r#"{"name":"demo"}"#),
            ("call_a2", "skill", r#"{"name":"demo","file":"scripts/check.sh"}"#),
            ("call_a3", "skill", r#"{"name":"nope"}"#),
        ])),
        Script::json(text_reply("done")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_skills(Arc::new(index));
    let gate = no_gate();
    let events = turn_approving(&mut agent, &tools, &gate, "use the demo skill", true);

    assert!(tools.reached().is_empty(), "skill reached the backend: {:?}", tools.reached());
    let cards: Vec<(String, Option<String>)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ApprovalRequest { name, display, reason, .. } => Some((format!("{name}:{}", display.clone().unwrap_or_default()), reason.map(str::to_string))),
            _ => None,
        })
        .collect();
    assert_eq!(cards, [("skill:Load skill \"demo\"".to_string(), Some("skill_read".to_string()))]);
    assert_eq!(
        decisions(&events),
        [("skill".to_string(), "manual", true), ("skill".to_string(), "read", true), ("skill".to_string(), "read", false)]
    );
    let msgs = stored(&conv.history());
    assert_paired(&msgs);
    assert_eq!(tool_content(&msgs, "call_a2"), "echo ok");
    let _ = std::fs::remove_dir_all(&root);
}

/// A declined skill is not loaded, and the turn goes on: the model gets the decline as the tool result and answers.
#[test]
fn a_declined_skill_does_not_stop_the_turn() {
    let root = skill_root("declined");
    let mut index = skills::scan(&[Root { dir: root.clone(), source: skills::Source::Watt }]);
    index.apply_levels(skills::SkillLevel::Ask, &Default::default());
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_d1", "skill", r#"{"name":"demo"}"#)])),
        Script::json(text_reply("carrying on without it")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_skills(Arc::new(index));
    let gate = no_gate();
    let events = turn_approving(&mut agent, &tools, &gate, "use the demo skill", false);

    assert_eq!(decisions(&events), [("skill".to_string(), "denied", false)]);
    assert!(
        !events.iter().any(|e| matches!(e, AgentEvent::Text { text } if text.starts_with("Stopped"))),
        "a declined skill must not stop the turn"
    );
    assert_eq!(provider.requests().len(), 2, "the model answers after the decline");
    let msgs = stored(&conv.history());
    assert_paired(&msgs);
    assert!(tool_content(&msgs, "call_d1").starts_with("error: the user did not approve loading skill 'demo'"), "{msgs:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_turn_without_skills_has_the_plain_system_prompt() {
    let provider = serve(vec![Script::json(text_reply("hi"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &FakeTools::default(), &no_gate(), "hello");
    assert_eq!(system_of(&provider.requests()[0]), prompt::system_prompt());
}

// ask_user clarification questions: the model asks, a test thread answers through the gate, the next model request
// carries the result JSON, and the turn finishes. No real shell is involved.

/// The arguments of an `ask_user` call, as the model sends them (a JSON string): one question, two options.
fn ask_args() -> String {
    json!({"questions": [{"question": "Which capa?", "header": "Capa",
        "options": [{"label": "a", "description": "first"}, {"label": "b", "description": "second"}]}]})
    .to_string()
}

/// Runs one turn with an emit hook that answers every question request with `answer`, and returns the events.
fn turn_answering(
    agent: &mut LlmAgent,
    tools: &FakeTools,
    gate: &ApprovalGate,
    text: &str,
    answer: impl Fn(&str) -> Vec<questions::AnswerInput>,
) -> Vec<AgentEvent> {
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    // The ask is registered before its event goes out, so an answer given here is already waiting.
    let emit = |ev: AgentEvent| {
        if let AgentEvent::QuestionRequest { call_id, .. } = &ev {
            gate.questions().decide(call_id, answer(call_id)).expect("the ask is waiting");
        }
        log.lock().unwrap().push(ev);
    };
    let ctx = AgentCtx::new(tools, gate, &emit);
    agent::run_turn(agent, &UserMessage::text(text), &ctx);
    log.into_inner().unwrap()
}

fn answered() -> Vec<questions::AnswerInput> {
    vec![questions::AnswerInput { question_id: "q1".into(), selected: vec![1], other: None, skipped: false }]
}

fn skipped() -> Vec<questions::AnswerInput> {
    vec![questions::AnswerInput { question_id: "q1".into(), selected: Vec::new(), other: None, skipped: true }]
}

/// The question requests of the events, with their call ids.
fn question_calls(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::QuestionRequest { call_id, questions } => {
                assert_eq!(questions.len(), 1);
                assert_eq!(questions[0].id, "q1");
                Some(call_id.clone())
            }
            _ => None,
        })
        .collect()
}

/// The tool message the second request carries for the `ask_user` call, and the advertised tool names.
fn second_request_tool(provider: &Provider) -> (Vec<Value>, Vec<String>) {
    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "the turn goes on after the question settles");
    let second = body_of(&requests[1]);
    let messages = second["messages"].as_array().expect("messages").clone();
    let names: Vec<String> = body_of(&requests[0])["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_string())
        .collect();
    (messages, names)
}

#[test]
fn ask_user_answered_continues_the_turn_with_the_result() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_q", "ask_user", &ask_args())])),
        Script::json(text_reply("On it.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let gate = no_gate();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn_answering(&mut agent, &tools, &gate, "which capa?", |_| answered());

    // Handled inside the loop: no backend call, no approval card, no shell bracket, and no command counted.
    assert!(tools.reached().is_empty(), "ask_user reached the backend: {:?}", tools.reached());
    assert!(!events.iter().any(|e| matches!(
        e, AgentEvent::ApprovalRequest { .. } | AgentEvent::AgentControl { .. } | AgentEvent::Integration { .. }
    )));
    assert_eq!(decisions(&events), [("ask_user".to_string(), "read", true)]);
    assert_eq!(question_calls(&events).len(), 1);
    assert_eq!(texts(&events), ["On it."]);
    let (messages, names) = second_request_tool(&provider);
    assert!(names.contains(&"ask_user".to_string()), "ask_user is advertised: {names:?}");
    let content = tool_content(&messages, "call_q");
    assert!(content.contains(r#""status":"answered""#) && content.contains(r#""selected":["b"]"#), "{content}");
    assert_paired(&stored(&conv.history()));
}

#[test]
fn ask_user_skipped_continues_the_turn() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_q", "ask_user", &ask_args())])),
        Script::json(text_reply("I will pick one.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let gate = no_gate();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn_answering(&mut agent, &tools, &gate, "which capa?", |_| skipped());

    assert_eq!(decisions(&events), [("ask_user".to_string(), "read", true)]);
    assert_eq!(texts(&events), ["I will pick one."]);
    let (messages, _) = second_request_tool(&provider);
    let content = tool_content(&messages, "call_q");
    assert!(content.contains(r#""status":"skipped""#) && !content.contains("selected"), "{content}");
    assert_paired(&stored(&conv.history()));
}

/// Nobody answers, and the question times out: the result still goes back to the model and the turn goes on.
#[test]
fn ask_user_timeout_continues_the_turn() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_q", "ask_user", &ask_args())])),
        Script::json(text_reply("Going with my best guess.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &tools, &no_gate(), "which capa?");

    assert_eq!(decisions(&events), [("ask_user".to_string(), "read", true)]);
    assert_eq!(texts(&events), ["Going with my best guess."]);
    let (messages, _) = second_request_tool(&provider);
    let content = tool_content(&messages, "call_q");
    assert!(content.contains(r#""status":"timed_out""#), "{content}");
    assert_paired(&stored(&conv.history()));
}

/// Cancelling while the question waits settles it as cancelled, as Ctrl-C does through `cancel_all`, and the turn
/// still goes on.
#[test]
fn ask_user_cancel_continues_the_turn() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_q", "ask_user", &ask_args())])),
        Script::json(text_reply("No problem, moving on.")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    let gate = no_gate();
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| {
        if matches!(ev, AgentEvent::QuestionRequest { .. }) {
            gate.cancel_all();
        }
        log.lock().unwrap().push(ev);
    };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let ctx = AgentCtx::new(&tools, &gate, &emit);
    agent::run_turn(&mut agent, &UserMessage::text("which capa?"), &ctx);
    let events = log.into_inner().unwrap();

    assert_eq!(decisions(&events), [("ask_user".to_string(), "read", true)]);
    assert_eq!(texts(&events), ["No problem, moving on."]);
    let (messages, _) = second_request_tool(&provider);
    let content = tool_content(&messages, "call_q");
    assert!(content.contains(r#""status":"cancelled""#), "{content}");
    assert_paired(&stored(&conv.history()));
}

/// A checkpoint is saved with the tool call pending, before the tools run: restarting from it loads the unanswered
/// call, which the history repair then closes. Uses `todo_write`, so no shell or waiting is involved.
#[test]
fn a_checkpoint_before_the_tool_run_sees_the_pending_call() {
    let args = todo_args(&[("read the code", "completed")]);
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_t", "todo_write", &args)])),
        Script::json(text_reply("noted")),
    ]);
    let conv = Conversation::new().unwrap();
    let seen: Arc<Mutex<Vec<Vec<Value>>>> = Arc::new(Mutex::new(Vec::new()));
    let checkpoint = {
        let history = conv.history();
        let seen = seen.clone();
        move |_: &Redactor| {
            seen.lock().unwrap().push(history.lock().unwrap().snapshot());
        }
    };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()))
        .with_checkpoint(checkpoint);
    turn(&mut agent, &FakeTools::default(), &no_gate(), "plan the work");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3, "after the user message, with the call pending, and after the tool round: {seen:?}");
    assert_eq!(seen[0].len(), 1, "the user message alone: {seen:?}");
    // The middle checkpoint holds the call but no result yet.
    assert_eq!(seen[1].len(), 2, "the user message and the unanswered call: {seen:?}");
    let calls = seen[1][1].get("tool_calls").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(calls.iter().any(|c| c["id"] == "call_t"), "the pending call is on record: {seen:?}");
    assert!(
        !seen[1].iter().any(|m| m["role"] == "tool"),
        "no result has been recorded yet: {seen:?}"
    );
    assert_eq!(seen[2].len(), 3, "the user message, the call, and its result: {seen:?}");
    assert!(
        seen[2].iter().any(|m| m["role"] == "tool" && m["tool_call_id"] == "call_t"),
        "the post-run checkpoint has the result: {seen:?}"
    );
}

/// The agent's own open command is described in every model call of the turn, with its id, command and age.
#[test]
fn an_open_agent_command_is_described_in_every_model_call() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_c1", "get_cwd", "{}")])),
        Script::json(text_reply("still waiting")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    tools.open.lock().unwrap().push(OpenAgentRecord {
        id: 7,
        call_id: "run-1".into(),
        command: "sleep 30".into(),
        age: Duration::from_secs(190),
        on_top: true,
    });
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &tools, &auto_gate(), "how is it going");
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    for raw in &requests {
        let system = system_of(raw);
        assert!(system.contains("your command id 7 `sleep 30` is still running. Use wait with id 7"), "{system}");
        assert!(!system.contains("running for") && !system.contains("(3m)"), "the system text has no elapsed time: {system}");
        assert!(system.contains("Use wait with id 7") && system.contains("run_command is unavailable until it ends"), "{system}");
    }
}

/// A command the agent left running is in the system text without its elapsed time, so that text is the same in every model
/// call while it runs. Its running time is in the wait result instead, as it is when that result is made.
#[test]
fn a_running_command_keeps_the_system_text_fixed_and_its_age_in_the_wait_result() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("call_w1", "wait", "{\"seconds\":1}")])),
        Script::json(text_reply("still going")),
        Script::json(tool_reply(&[("call_w2", "wait", "{\"seconds\":1}")])),
        Script::json(text_reply("still going, later")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    tools.open.lock().unwrap().push(OpenAgentRecord {
        id: 7,
        call_id: "run-1".into(),
        command: "sleep 300".into(),
        age: Duration::from_secs(10),
        on_top: true,
    });
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let gate = auto_gate();
    turn(&mut agent, &tools, &gate, "wait for it");
    // The elapsed time moves on before the second turn: the system text must not follow it.
    tools.open.lock().unwrap()[0].age = Duration::from_secs(75);
    turn(&mut agent, &tools, &gate, "and now?");

    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    let system = system_of(&requests[0]);
    assert!(system.contains("your command id 7 `sleep 300` is still running. "), "{system}");
    assert!(!system.contains("running for"), "{system}");
    for raw in &requests {
        assert_eq!(system_of(raw), system, "the system text is byte-identical in every model call");
    }
    let first = body_of(&requests[1]);
    assert!(tool_content(first["messages"].as_array().expect("messages"), "call_w1").contains("running for 10s."));
    let second = body_of(&requests[3]);
    assert!(tool_content(second["messages"].as_array().expect("messages"), "call_w2").contains("running for 1m."));
}

/// A command parked under a nested shell is still running, but run_command is not unavailable: it works in that shell.
#[test]
fn a_parked_agent_command_says_the_nested_shell_on_top_takes_the_commands() {
    let provider = serve(vec![Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools::default();
    tools.open.lock().unwrap().push(OpenAgentRecord {
        id: 4,
        call_id: "run-1".into(),
        command: "ssh h".into(),
        age: Duration::from_secs(12),
        on_top: false,
    });
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn(&mut agent, &tools, &auto_gate(), "hello");
    let system = system_of(&provider.requests()[0]);
    assert!(system.contains("your command id 4 `ssh h` is still running, under the nested shell"), "{system}");
    assert!(system.contains("under the nested shell on top of it") && !system.contains("run_command is unavailable"), "{system}");
}

/// A command that a run_command yielded, and that has since finished, is announced in the first model call of a turn. It is
/// announced until a get_command or wait names its id, and then not again.
#[test]
fn a_finished_command_is_announced_in_the_first_call_of_a_turn_until_it_is_read() {
    let provider = serve(vec![
        // Turn 1: the run comes back still running.
        Script::json(tool_reply(&[("call_r1", "run_command", r#"{"command":"sleep 3"}"#)])),
        Script::json(text_reply("it is running")),
        // Turn 2: it has finished. Two model calls: the note is in the first only.
        Script::json(tool_reply(&[("call_c2", "get_cwd", "{}")])),
        Script::json(text_reply("it finished")),
        // Turn 3: the note is still there at the start, and get_command reads the output.
        Script::json(tool_reply(&[("call_g3", "get_command", r#"{"id":7}"#)])),
        Script::json(text_reply("read it")),
        // Turn 4: read in turn 3, so no note.
        Script::json(text_reply("all done")),
    ]);
    let conv = Conversation::new().unwrap();
    let tools = FakeTools { running_record: Some(7), ..Default::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let gate = auto_gate();
    turn(&mut agent, &tools, &gate, "sleep 3 please");
    *tools.finished.lock().unwrap() = Some(finished_record(7, 0));
    turn(&mut agent, &tools, &gate, "is it done?");
    turn(&mut agent, &tools, &gate, "show me the output");
    turn(&mut agent, &tools, &gate, "thanks");

    let requests = provider.requests();
    assert_eq!(requests.len(), 7, "two calls in turns 1 to 3, one in turn 4");
    let announced = "finished since your last turn: id 7 exit 0, use get_command with id 7 to read it.";
    assert!(!system_of(&requests[0]).contains("finished since"), "nothing had finished in turn 1");
    assert!(system_of(&requests[2]).contains(announced), "{}", system_of(&requests[2]));
    assert!(!system_of(&requests[3]).contains("finished since"), "announced once per turn, not in every call");
    assert!(system_of(&requests[4]).contains(announced), "still unread at the start of turn 3");
    assert!(!system_of(&requests[5]).contains("finished since"), "not repeated within the turn");
    assert!(!system_of(&requests[6]).contains("finished since"), "get_command in turn 3 resolved it");
}

/// The note text: the command on top is named with its id, and an ssh session that the command holds gets the
/// integration hint once, not the command again.
#[test]
fn the_agent_note_names_the_command_and_offers_integration_for_an_ssh_session() {
    let r = Redactor::new(Vec::new());
    let ssh = Foreground { kind: ForegroundKind::Ssh, command: "ssh h".into() };
    let rec = OpenAgentRecord { id: 3, call_id: "run-2".into(), command: "ssh h".into(), age: Duration::from_secs(4), on_top: true };
    let note = agent_record_note(std::slice::from_ref(&rec), Some(&ssh), &r).expect("a note");
    assert!(note.contains("your command id 3 `ssh h` is still running. "), "{note}");
    assert!(note.contains("request_integration"), "{note}");
    assert_eq!(note.matches("ssh h").count(), 1, "the command is named once: {note}");

    let sleep = Foreground { kind: ForegroundKind::Other, command: "sleep 9".into() };
    let rec = OpenAgentRecord { id: 5, call_id: "run-3".into(), command: "sleep 9".into(), age: Duration::from_secs(70), on_top: true };
    let note = agent_record_note(std::slice::from_ref(&rec), Some(&sleep), &r).expect("a note");
    assert!(note.contains("your command id 5 `sleep 9` is still running. ") && !note.contains("request_integration"), "{note}");
    assert!(!note.contains("running for") && !note.contains("(1m)"), "{note}");
    assert_eq!(agent_record_note(&[], None, &r), None);
}

// Attachments on the wire: what the provider receives for a message that carries them.

/// A temporary attachment store for one test, removed when the test ends.
struct StoreDir(std::path::PathBuf);

impl StoreDir {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("watt-attach-wire-{}-{n}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        StoreDir(dir)
    }

    fn store(&self) -> AttachmentStore {
        AttachmentStore::new(self.0.join("attachments"))
    }
}

impl Drop for StoreDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Bytes that start like a PNG. The wire does not decode images, so the signature is all that matters here.
fn png(seed: u8) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&[seed; 40]);
    bytes
}

/// Writes the image file for conversation `conv_id` and returns its attachment record.
fn image_attachment(store: &AttachmentStore, conv_id: &str, name: &str, seed: u8) -> Attachment {
    let bytes = png(seed);
    let sha256 = sha256_hex(&bytes);
    store.write(conv_id, &sha256, "png", &bytes).unwrap();
    Attachment::Image { sha256, mime: "image/png".into(), name: name.into(), bytes: bytes.len() as u64, w: 4, h: 3, thumb: None }
}

/// The messages of the first request the provider received (system message included).
fn request_messages(provider: &Provider) -> Vec<Value> {
    body_of(&provider.requests()[0])["messages"].as_array().expect("messages").clone()
}

#[test]
fn a_text_only_message_is_sent_as_a_plain_string() {
    let provider = serve(vec![Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("text-only");
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()))
        .with_attachments(dir.store());
    turn(&mut agent, &FakeTools::default(), &no_gate(), "hello");
    assert_eq!(request_messages(&provider)[1], json!({"role": "user", "content": "hello"}));
}

#[test]
fn text_and_an_image_are_sent_as_an_array_with_an_image_url_part() {
    let provider = serve(vec![Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("image");
    let store = dir.store();
    let image = image_attachment(&store, &conv.id(), "shot.png", 1);
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store);
    let message = UserMessage { text: "what is this?".into(), attachments: vec![image] };
    turn_message(&mut agent, &FakeTools::default(), &no_gate(), &message);

    let url = format!("data:image/png;base64,{}", STANDARD.encode(png(1)));
    assert_eq!(
        request_messages(&provider)[1]["content"],
        json!([
            {"type": "text", "text": "what is this?"},
            {"type": "image_url", "image_url": {"url": url}},
        ])
    );
    // The history keeps the stored part, not the wire form.
    assert_eq!(conv.history().lock().unwrap().snapshot()[0]["content"][1]["type"], "watt_image");
}

#[test]
fn text_and_a_document_are_sent_as_one_string_with_the_document_wrapped_and_redacted() {
    let provider = serve(vec![Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("document");
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()))
        .with_attachments(dir.store());
    let document = format!("line one\nkey {KEY}\n");
    let message = UserMessage {
        text: "summarise".into(),
        attachments: vec![Attachment::File { name: "notes.txt".into(), bytes: document.len() as u64, text: document }],
    };
    turn_message(&mut agent, &FakeTools::default(), &no_gate(), &message);

    assert_eq!(
        request_messages(&provider)[1]["content"],
        "summarise\n\n<attached_file name=\"notes.txt\">\nline one\nkey [REDACTED]\n\n</attached_file>"
    );
    let stored_text = conv.history().lock().unwrap().snapshot()[0]["content"][1]["text"].as_str().unwrap().to_string();
    assert!(stored_text.contains("[REDACTED]") && !stored_text.contains(KEY), "the history holds the redacted text");
}

#[test]
fn images_older_than_the_last_three_image_messages_are_left_out_of_the_request() {
    const NAMES: [&str; 4] = ["a.png", "b.png", "c.png", "d.png"];
    let provider = serve(vec![Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("elided");
    let store = dir.store();
    let redactor = Redactor::new(Vec::new());
    let mut history = History::new();
    for (n, name) in NAMES.iter().enumerate() {
        let image = image_attachment(&store, &conv.id(), name, n as u8 + 1);
        history.push_user_content(watt_terminal_lib::core::chat::attachments::user_content(
            &format!("message {n}"),
            &[image],
            &redactor,
        ));
        history.push_assistant(json!({"role": "assistant", "content": format!("reply {n}")}));
    }
    conv.restore(conv.id(), history, Vec::new(), false);

    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store);
    turn(&mut agent, &FakeTools::default(), &no_gate(), "and now?");

    // system, then user 0, reply 0, user 1, reply 1, user 2, reply 2, user 3, reply 3, and the new user message.
    let sent = request_messages(&provider);
    assert_eq!(sent[1]["content"], "message 0\n\n[image a.png omitted from context]");
    for (index, name) in [(3usize, "b.png"), (5, "c.png"), (7, "d.png")] {
        assert_eq!(sent[index]["content"][1]["type"], "image_url", "{name} is sent");
    }
    assert_eq!(sent[9], json!({"role": "user", "content": "and now?"}));
    // Elision is for the request only: the stored history keeps the first image.
    assert_eq!(conv.history().lock().unwrap().snapshot()[0]["content"][1]["name"], "a.png");
}

// Models that refuse images

const NO_VISION: &str = "This model doesn't accept images, so they were left out of this reply. Switch to a vision model to use them.";
const PLACEHOLDER: &str = "[image shot.png not sent: the current model does not accept images]";

/// The answer of a provider that does not accept image input.
fn refused_images() -> Script {
    Script::error("400 Bad Request", json!({"error": {"message": "image input is not supported", "code": 400}}))
}

/// True when the request's messages carry an image part (not just the word, which the system prompt could hold).
fn carries_image(raw: &str) -> bool {
    body_of(raw)["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .any(|m| m["content"].as_array().is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url")))
}

/// A user message with one PNG named shot.png, stored in the conversation's attachment directory.
fn image_message(store: &AttachmentStore, conv: &Conversation, text: &str, seed: u8) -> UserMessage {
    UserMessage { text: text.into(), attachments: vec![image_attachment(store, &conv.id(), "shot.png", seed)] }
}

fn settings_for_model(url: &str, model: &str, stream: bool) -> LlmSettings {
    LlmSettings { model: model.to_string(), ..settings(url, stream) }
}

#[test]
fn a_model_that_refuses_images_gets_the_request_once_more_without_them() {
    let provider = serve(vec![refused_images(), Script::json(text_reply("I can read the text."))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("retry");
    let store = dir.store();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    let events = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "what is this?", 1));

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "one refused call and one retry");
    assert!(carries_image(&requests[0]), "the first call sends the image");
    assert!(!carries_image(&requests[1]), "the retry sends none");
    assert_eq!(body_of(&requests[1])["messages"][1]["content"], json!(format!("what is this?\n\n{PLACEHOLDER}")));
    assert_eq!(texts(&events), ["I can read the text.", NO_VISION], "the reply, then the one notice");
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
    assert!(conv.no_vision().lock().unwrap().contains(&model_key(&provider.url, MODEL)), "the model is remembered");
}

#[test]
fn a_streamed_retry_shows_its_text_and_then_the_notice() {
    let provider = serve(vec![refused_images(), Script::sse(&sse_text(&["hel", "lo"]))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("retry-stream");
    let store = dir.store();
    let mut agent = agent_for(&settings(&provider.url, true), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    let events = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "look", 2));

    assert_eq!(provider.requests().len(), 2);
    assert_eq!(deltas(&events), ["hel", "lo"]);
    assert_eq!(texts(&events), [NO_VISION]);
}

#[test]
fn a_model_known_to_refuse_images_gets_placeholders_at_once_in_the_next_message() {
    let provider = serve(vec![refused_images(), Script::json(text_reply("first")), Script::json(text_reply("second"))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("memo");
    let store = dir.store();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "one", 1));
    let second = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "two", 2));

    let requests = provider.requests();
    assert_eq!(requests.len(), 3, "no refused call in the second message: refused, retry, then one");
    assert!(!carries_image(&requests[2]), "the second message sends no image");
    assert_eq!(body_of(&requests[2])["messages"][3]["content"], json!(format!("two\n\n{PLACEHOLDER}")));
    assert_eq!(texts(&second), ["second"], "no second notice");
}

#[test]
fn an_authentication_error_is_not_retried_and_the_model_is_not_remembered() {
    let provider = serve(vec![Script::error("401 Unauthorized", json!({"error": {"message": "invalid key", "code": 401}}))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("auth");
    let store = dir.store();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    let events = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "look", 3));

    assert_eq!(provider.requests().len(), 1, "a 401 is not retried");
    assert_eq!(texts(&events), ["The provider returned HTTP 401: invalid key"]);
    assert!(conv.no_vision().lock().unwrap().is_empty());
}

#[test]
fn when_the_retry_fails_too_the_original_error_is_shown_and_nothing_is_remembered() {
    let second_failure = Script::error("400 Bad Request", json!({"error": {"message": "bad request", "code": 400}}));
    let provider = serve(vec![refused_images(), second_failure, refused_images(), Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("both-fail");
    let store = dir.store();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    let first = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "one", 1));
    assert_eq!(texts(&first), ["The provider returned HTTP 400: image input is not supported"], "the original error");
    assert!(conv.no_vision().lock().unwrap().is_empty(), "nothing is remembered");

    // The next message still sends its image first, and the retry now works.
    let second = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "two", 2));
    assert!(carries_image(&provider.requests()[2]), "the image is sent again");
    assert_eq!(texts(&second), ["ok", NO_VISION]);
}

#[test]
fn a_request_without_images_never_takes_the_retry_path() {
    let provider = serve(vec![Script::error("400 Bad Request", json!({"error": {"message": "bad request", "code": 400}}))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "plain text");

    assert_eq!(provider.requests().len(), 1);
    assert_eq!(texts(&events), ["The provider returned HTTP 400: bad request"]);
    assert!(conv.no_vision().lock().unwrap().is_empty());
}

#[test]
fn the_stored_history_keeps_the_image_and_another_model_is_sent_it() {
    let provider = serve(vec![refused_images(), Script::json(text_reply("first")), Script::json(text_reply("vision"))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("stored");
    let store = dir.store();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "look", 4));

    let stored_image = conv.history().lock().unwrap().snapshot()[0]["content"][1].clone();
    assert_eq!(stored_image["type"], "watt_image", "the history is not rewritten");
    assert_eq!(stored_image["name"], "shot.png");

    // Another model has not refused images, so it gets the image at once.
    let mut other = agent_for(&settings_for_model(&provider.url, "openai/gpt-vision", false), &conv, Arc::new(TurnCancel::new()))
        .with_attachments(store.clone());
    let events = turn(&mut other, &FakeTools::default(), &no_gate(), "again");
    assert!(carries_image(&provider.requests()[2]), "the image goes to the other model");
    assert_eq!(texts(&events), ["vision"], "and no notice");
}

#[test]
fn a_retried_reply_counts_once_against_the_model_call_cap() {
    let provider = serve(vec![
        refused_images(),
        Script::json(tool_reply(&[("call_r", "get_cwd", "{}")])),
        Script::json(tool_reply(&[("call_next", "get_cwd", "{}")])),
    ]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("cap");
    let store = dir.store();
    let limits = LimitsSettings { max_model_calls: 1, model_calls_unlimited: false, ..LimitsSettings::default() };
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()))
        .with_attachments(store.clone())
        .with_limits(limits);
    let events = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "look", 5));

    // The refused call is not charged; the retry's reply asks for a tool, which is the one charged reply and runs, so
    // the next reply reaches the cap of one and is not run.
    assert_eq!(provider.requests().len(), 3);
    assert_eq!(
        texts(&events),
        [NO_VISION.to_string(), "I stopped after 1 model calls in one turn. The limit can be changed in Settings > Limits.".to_string()]
    );
}

/// The context usage events of a turn, in order.
fn usages(events: &[AgentEvent]) -> Vec<ContextUsage> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ContextUsage(usage) => Some(usage.clone()),
            _ => None,
        })
        .collect()
}

/// `reply` with the provider's usage block, as a streamed or non-streamed reply carries it.
fn with_usage(mut reply: Value, prompt_tokens: u64) -> Value {
    reply["usage"] = json!({"prompt_tokens": prompt_tokens, "completion_tokens": 3});
    reply
}

/// The raw breakdown of a request as the provider received it: the system text, the tools and the messages.
fn raw_breakdown(body: &Value) -> context::Breakdown {
    let messages = body["messages"].as_array().expect("messages");
    let system = messages[0]["content"].as_str().expect("system text");
    let tools = body["tools"].as_array().cloned().unwrap_or_default();
    context::breakdown(system, &tools, messages)
}

/// The raw estimate of a request as the provider received it.
fn raw_estimate(body: &Value) -> u32 {
    raw_breakdown(body).total()
}

#[test]
fn a_reply_with_a_prompt_count_gives_the_estimate_then_the_provider_count() {
    let provider = serve(vec![Script::json(with_usage(text_reply("hi"), 1234))]);
    let s = LlmSettings { context_limit: Some(8_000), max_tokens: Some(512), ..settings(&provider.url, false) };
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&s, &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &auto_gate(), "hello");

    assert!(matches!(events.first(), Some(AgentEvent::Thinking { active: true })), "thinking still comes first");
    let usages = usages(&events);
    assert_eq!(usages.len(), 2, "an estimate before the request, the provider's count after its reply");
    let (estimate, actual) = (&usages[0], &usages[1]);
    assert_eq!((estimate.limit, estimate.reserved_output), (Some(8_000), 512));
    assert!(!estimate.calibrated, "nothing was learned yet");
    assert_eq!(estimate.used, estimate.categories.iter().map(|c| c.tokens).sum::<u32>());
    assert_eq!(estimate.used, raw_estimate(&body_of(&provider.requests()[0])), "the estimate is the request as sent");
    assert_eq!(actual.used, 1234);
    assert_eq!(actual.used, actual.categories.iter().map(|c| c.tokens).sum::<u32>());
    assert!(actual.calibrated, "the count calibrated the conversation");
    assert_eq!(actual.limit, Some(8_000));
}

#[test]
fn the_calibration_carries_to_the_next_turn_of_the_conversation() {
    let provider = serve(vec![Script::json(with_usage(text_reply("one"), 1234)), Script::json(text_reply("two"))]);
    let s = settings(&provider.url, false);
    let conv = Conversation::new().unwrap();
    let first = usages(&turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "first"));
    let second = usages(&turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "second"));

    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 1, "this reply reports no count, so only the estimate");
    assert!(second[0].calibrated, "the first turn's count calibrates the second");
    // The ratio after one count is halfway from 1 to the sample, within the clamp. Each category of the second estimate is
    // that ratio applied to its own raw tokens, rounded, and `used` is their sum. The raw breakdowns come from the requests
    // the provider received.
    let first_raw = raw_estimate(&body_of(&provider.requests()[0]));
    let second_breakdown = raw_breakdown(&body_of(&provider.requests()[1]));
    assert_eq!(first[0].used, first_raw);
    let ratio = (0.5 + 0.5 * (1234.0 / f64::from(first_raw))).clamp(0.5, 2.0);
    for ((id, raw), category) in second_breakdown.categories.iter().zip(&second[0].categories) {
        assert_eq!(&category.id, id);
        assert_eq!(category.tokens, (ratio * f64::from(*raw)).round() as u32, "{id}");
    }
    let sum: u32 = second[0].categories.iter().map(|c| c.tokens).sum();
    assert_eq!(second[0].used, sum);
}

#[test]
fn the_cache_count_rides_on_the_provider_count_and_does_not_change_the_calibration() {
    let cached_reply = |cached: u64| {
        let mut reply = text_reply("one");
        reply["usage"] = json!({"prompt_tokens": 1234, "completion_tokens": 3, "prompt_tokens_details": {"cached_tokens": cached}});
        reply
    };
    let run = |reply: Value| {
        let provider = serve(vec![Script::json(reply), Script::json(text_reply("two"))]);
        let s = settings(&provider.url, false);
        let conv = Conversation::new().unwrap();
        let first = usages(&turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "first"));
        let second = usages(&turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "second"));
        (first, second)
    };

    let (first, second) = run(cached_reply(1000));
    assert_eq!(first[0].cached_tokens, None, "the estimate has no cache count yet");
    assert_eq!(first[1].cached_tokens, Some(1000));
    assert_eq!(first[1].used, 1234, "the cache count does not change the provider count");

    // The same conversation with no cache count in the reply: the next estimate is the same.
    let (plain_first, plain_second) = run(with_usage(text_reply("one"), 1234));
    assert_eq!(plain_first[1].cached_tokens, None);
    assert_eq!(second[0].categories, plain_second[0].categories, "the calibration learns from prompt_tokens only");
    assert_eq!(second[0].used, plain_second[0].used);

    // More cached than the prompt is clamped to the prompt.
    let (over, _) = run(cached_reply(5000));
    assert_eq!(over[1].cached_tokens, Some(1234));
}

#[test]
fn a_reset_conversation_starts_with_no_calibration() {
    let provider = serve(vec![Script::json(with_usage(text_reply("one"), 1234)), Script::json(text_reply("two"))]);
    let s = settings(&provider.url, false);
    let conv = Conversation::new().unwrap();
    turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "first");
    conv.reset().unwrap();
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "again");
    assert!(usages(&events).iter().all(|u| !u.calibrated), "a new conversation is estimated from scratch");
}

#[test]
fn without_a_known_limit_the_usage_has_no_limit_and_the_default_reserve() {
    let provider = serve(vec![Script::json(text_reply("hi"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &auto_gate(), "hello");

    let usages = usages(&events);
    assert_eq!(usages.len(), 1, "no count in the reply: the estimate only");
    assert_eq!(usages[0].limit, None);
    assert_eq!(usages[0].reserved_output, 4096);
    assert!(usages[0].used > 0);
}

#[test]
fn a_failed_request_gives_its_estimate_and_no_count() {
    let provider = serve(vec![Script::error("500 Internal Server Error", json!({"error": {"message": "boom"}}))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &auto_gate(), "hello");

    let usages = usages(&events);
    assert_eq!(usages.len(), 1, "the estimate was shown before the request; the failure adds no count");
    assert!(!usages[0].calibrated);
}

// Trimming to the context limit (core/chat/trim)

/// A history of `turns` turns. Each asks a question, calls get_cwd, gets a long result, and gets a short answer.
fn long_history(turns: usize) -> History {
    let mut h = History::new();
    for n in 0..turns {
        let id = format!("call_h{n}");
        h.push_user(&format!("question {n}"));
        h.push_assistant(json!({"role": "assistant", "content": null, "tool_calls": [
            {"id": id, "type": "function", "function": {"name": "get_cwd", "arguments": "{}"}}]}));
        h.push_tool_result(&id, &format!("{n}:{}", "x".repeat(1500)));
        h.push_assistant(json!({"role": "assistant", "content": format!("answer {n}")}));
    }
    h
}

/// The body of the last request the provider received.
fn last_body(provider: &Provider) -> Value {
    let requests = provider.requests();
    body_of(requests.last().expect("a request"))
}

/// The smallest limit whose budget (90% of it, less `reserve`) is exactly `budget`: 90% of the limit rounds down to
/// `budget + reserve`, and no smaller limit does.
fn limit_for(budget: u32, reserve: u32) -> u32 {
    ((budget + reserve) * 10).div_ceil(9)
}

/// The budget of a limit: 90% of it, rounded down, less the reserve.
fn budget_of(limit: u32, reserve: u32) -> i64 {
    i64::from(limit) * 9 / 10 - i64::from(reserve)
}

/// The number of image parts in the messages of a request.
fn image_parts(body: &Value) -> usize {
    body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter(|p| p["type"] == "image_url")
        .count()
}

#[test]
fn an_over_budget_request_is_trimmed_on_the_wire_and_the_stored_history_is_not() {
    // The untrimmed size of this request, from a provider with no limit.
    let probe = serve(vec![Script::json(text_reply("probe"))]);
    let probe_conv = Conversation::new().unwrap();
    probe_conv.restore(probe_conv.id(), long_history(12), Vec::new(), false);
    let probe_settings = LlmSettings { max_tokens: Some(512), ..settings(&probe.url, false) };
    turn(&mut agent_for(&probe_settings, &probe_conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");
    let raw = raw_estimate(&last_body(&probe));

    // A budget of two thirds of that: the untrimmed request does not fit.
    let budget = raw * 2 / 3;
    let limit = limit_for(budget, 512);
    assert!(i64::from(raw) > budget_of(limit, 512));
    let provider = serve(vec![Script::json(text_reply("trimmed answer"))]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { context_limit: Some(limit), max_tokens: Some(512), ..settings(&provider.url, false) };
    let before = stored(&conv.history());
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    let body = last_body(&provider);
    let sent = raw_estimate(&body);
    assert!(i64::from(sent) <= budget_of(limit, 512), "{sent} tokens sent, the budget is {}", budget_of(limit, 512));
    assert!(sent < raw, "the request is smaller than the untrimmed one");
    assert!(body["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE), "the system text says so");
    assert_eq!(body["messages"][1]["role"], "user", "the first message after the system one is a user message");
    assert_paired(body["messages"].as_array().unwrap());

    let usages = usages(&events);
    assert_eq!(usages.len(), 1, "no count in the reply: the estimate only");
    assert!(usages[0].trimmed, "the event says the request was trimmed");
    assert_eq!(usages[0].used, sent, "the event describes the request as sent");

    // The stored history is unchanged; this turn's two messages are added after it.
    let after = stored(&conv.history());
    assert_eq!(&after[..before.len()], &before[..]);
    assert_eq!(after.len(), before.len() + 2);
    assert!(after.iter().any(|m| m["role"] == "tool" && m["content"].as_str().unwrap_or_default().len() > 1000));
}

#[test]
fn a_request_that_cannot_fit_is_not_sent_and_the_next_turn_works_after_a_reset() {
    // A limit of 1112 with a 990-token reserve leaves 10 tokens: nothing fits.
    let provider = serve(vec![]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(3), Vec::new(), false);
    let s = LlmSettings { context_limit: Some(1112), max_tokens: Some(990), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    assert!(provider.requests().is_empty(), "no request reached the provider");
    let said = texts(&events);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with("This conversation no longer fits the model's context window (about ")
            && said[0].ends_with(" tokens needed, 10 available). Start a new conversation, or raise the context limit in Settings."),
        "{}",
        said[0]
    );
    assert!(matches!(events.last(), Some(AgentEvent::Done)), "the turn ends cleanly");
    assert!(conv.no_vision().lock().unwrap().is_empty(), "nothing is marked as refusing images");

    // After a reset, a conversation that fits is answered.
    conv.reset().unwrap();
    let provider = serve(vec![Script::json(text_reply("fresh"))]);
    let s = LlmSettings { context_limit: Some(1_000_000), max_tokens: Some(990), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "again");
    assert_eq!(texts(&events), ["fresh"]);
    assert_eq!(provider.requests().len(), 1);
}

#[test]
fn without_a_known_limit_the_request_carries_the_whole_history_and_no_trim_note() {
    let provider = serve(vec![Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let before = stored(&conv.history());
    let events = turn(&mut agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    let body = last_body(&provider);
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 1 + before.len() + 1, "the system message, the stored history, and the new message");
    assert_eq!(&messages[1..=before.len()], &before[..], "the stored messages, as stored");
    assert!(!messages[0]["content"].as_str().unwrap().contains(TRIM_NOTE));
    assert!(!messages.iter().any(|m| m["content"] == OLD_OUTPUT_NOTE), "no tool output is left out");
    assert!(usages(&events).iter().all(|u| !u.trimmed && u.limit.is_none()));
}

#[test]
fn a_calibration_that_doubles_the_estimate_trims_a_history_that_fits_without_it() {
    // The untrimmed size, and a budget of one and a half times that: the plain request fits.
    let probe = serve(vec![Script::json(text_reply("probe"))]);
    let probe_conv = Conversation::new().unwrap();
    probe_conv.restore(probe_conv.id(), long_history(12), Vec::new(), false);
    let probe_settings = LlmSettings { max_tokens: Some(512), ..settings(&probe.url, false) };
    turn(&mut agent_for(&probe_settings, &probe_conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");
    let raw = raw_estimate(&last_body(&probe));
    let budget = raw + raw / 2;
    let limit = limit_for(budget, 512);
    assert_eq!(budget_of(limit, 512), i64::from(budget));
    let with_limit = |url: &str| LlmSettings { context_limit: Some(limit), max_tokens: Some(512), ..settings(url, false) };

    // Uncalibrated, the untrimmed request is estimated at `raw`, which fits.
    let plain = serve(vec![Script::json(text_reply("plain"))]);
    let plain_conv = Conversation::new().unwrap();
    plain_conv.restore(plain_conv.id(), long_history(12), Vec::new(), false);
    let plain_events = turn(&mut agent_for(&with_limit(&plain.url), &plain_conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");
    assert!(!usages(&plain_events)[0].trimmed, "without calibration the request fits");
    assert_eq!(raw_estimate(&last_body(&plain)), raw);

    // A reply that reported 1000 prompt tokens for an estimate of 1 sets the ratio to its clamp, 2, so the same request
    // is estimated at about twice `raw`, which is over the budget.
    let learned = serve(vec![Script::json(text_reply("learned"))]);
    let learned_conv = Conversation::new().unwrap();
    learned_conv.restore(learned_conv.id(), long_history(12), Vec::new(), false);
    learned_conv.calibration().lock().unwrap().observe(1, 1000);
    let events = turn(&mut agent_for(&with_limit(&learned.url), &learned_conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    let usage = usages(&events);
    assert!(usage[0].calibrated && usage[0].trimmed, "{usage:?}");
    assert!(i64::from(usage[0].used) <= budget_of(limit, 512), "the calibrated estimate fits: {}", usage[0].used);
    assert!(raw_estimate(&last_body(&learned)) < raw, "the trimmed request is smaller");
}

#[test]
fn images_in_dropped_turns_are_gone_from_the_trimmed_request() {
    let dir = StoreDir::new("trim-images");
    let store = dir.store();
    let conv = Conversation::new().unwrap();
    let redactor = Redactor::new(Vec::new());
    let image_history = || {
        let mut h = History::new();
        for n in 0..3u8 {
            let image = image_attachment(&store, &conv.id(), &format!("shot-{n}.png"), n + 1);
            h.push_user_content(watt_terminal_lib::core::chat::attachments::user_content(&format!("look {n}"), &[image], &redactor));
            h.push_assistant(json!({"role": "assistant", "content": format!("seen {n}")}));
        }
        h
    };

    // The untrimmed request carries all three images. A budget one token short of it forces the oldest turn out.
    conv.restore(conv.id(), image_history(), Vec::new(), false);
    let probe = serve(vec![Script::json(text_reply("probe"))]);
    let probe_settings = LlmSettings { max_tokens: Some(512), ..settings(&probe.url, false) };
    turn_message(&mut agent_for(&probe_settings, &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone()), &FakeTools::default(), &auto_gate(), &UserMessage::text("now"));
    let raw = raw_estimate(&last_body(&probe));
    assert_eq!(image_parts(&last_body(&probe)), 3, "all three images are sent");

    conv.restore(conv.id(), image_history(), Vec::new(), false);
    let provider = serve(vec![Script::json(text_reply("ok"))]);
    let s = LlmSettings { context_limit: Some(limit_for(raw as u32 - 1, 512)), max_tokens: Some(512), ..settings(&provider.url, false) };
    let before = stored(&conv.history());
    let events = turn_message(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone()), &FakeTools::default(), &auto_gate(), &UserMessage::text("now"));

    let body = last_body(&provider);
    let text = body.to_string();
    assert!(!text.contains("shot-0.png"), "the oldest turn, and its image, are not sent");
    assert_eq!(image_parts(&body), 2, "the two newer images are sent");
    assert_eq!(body["messages"][1]["content"][0]["text"], OMITTED_TURNS_NOTE, "the first kept turn says what was left out");
    assert!(usages(&events)[0].trimmed);
    // The stored history still has the image.
    assert_eq!(&stored(&conv.history())[..before.len()], &before[..]);
    assert_eq!(conv.history().lock().unwrap().snapshot()[0]["content"][1]["name"], "shot-0.png");
}

#[test]
fn the_vision_retry_still_works_under_a_known_limit() {
    let provider = serve(vec![refused_images(), Script::json(text_reply("I can read the text."))]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("retry-limit");
    let store = dir.store();
    let s = LlmSettings { context_limit: Some(1_000_000), max_tokens: Some(512), ..settings(&provider.url, false) };
    let mut agent = agent_for(&s, &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    let events = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "what is this?", 1));

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "one refused call and one retry");
    assert!(carries_image(&requests[0]));
    assert!(!carries_image(&requests[1]));
    assert_eq!(texts(&events), ["I can read the text.", NO_VISION]);
    assert!(usages(&events).iter().all(|u| !u.trimmed && u.limit == Some(1_000_000)));
}

// Recovering from a context overflow (context::is_context_overflow, the retry in ask_model)

/// A 400 whose text says the prompt is too large for the model.
fn overflow_400(message: &str) -> Script {
    Script::error("400 Bad Request", json!({"error": {"message": message, "code": 400}}))
}

/// The raw estimate of the untrimmed request for `long_history(12)` and "now", with a 512-token reserve and no limit.
fn untrimmed_long_estimate() -> u32 {
    let probe = serve(vec![Script::json(text_reply("probe"))]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { max_tokens: Some(512), ..settings(&probe.url, false) };
    turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");
    raw_estimate(&last_body(&probe))
}

#[test]
fn an_overflow_that_names_the_limit_is_retried_at_it_and_the_learned_limit_applies_to_the_rest_of_the_turn_and_the_next() {
    let raw = untrimmed_long_estimate();
    let named = limit_for(raw * 2 / 3, 512);
    let message = format!("This model's maximum context length is {named} tokens. However, your messages resulted in {raw} tokens.");
    let provider = serve(vec![
        overflow_400(&message),
        Script::json(tool_reply(&[("call_a", "get_cwd", "{}")])),
        Script::json(text_reply("done")),
        Script::json(text_reply("next")),
    ]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { max_tokens: Some(512), context_limit: Some(1_000_000), ..settings(&provider.url, false) };
    // Two model calls are allowed. The failed one is not charged, so the tool round and the answer both fit.
    let limits = LimitsSettings { max_model_calls: 2, model_calls_unlimited: false, ..LimitsSettings::default() };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())).with_limits(limits), &FakeTools::default(), &auto_gate(), "now");

    let requests = provider.requests();
    assert_eq!(requests.len(), 3, "the failed call, its retry, and the answer after the tool round");
    assert_eq!(raw_estimate(&body_of(&requests[0])), raw, "the failed call was the untrimmed request");
    let retry = body_of(&requests[1]);
    assert!(retry["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE), "the retry is trimmed");
    assert!(raw_estimate(&retry) <= budget_of(named, 512) as u32, "the retry fits the named limit");
    assert!(body_of(&requests[2])["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE), "the next call of the turn is trimmed up front");
    assert_eq!(texts(&events), ["done"], "the turn ends with the answer, not a stop at the call cap");
    assert_eq!(conv.learned_limits().lock().unwrap().get(&model_key(&provider.url, MODEL)), Some(&named));
    let reported = usages(&events);
    assert_eq!(reported[0].limit, Some(1_000_000), "before learning, usage reports the configured limit");
    assert!(
        reported.iter().skip(1).all(|u| u.limit == Some(named)),
        "after the overflow retry, emitted usage reports the learned limit, not the configured one"
    );

    // The next turn is trimmed before its first request: no failed call is needed to learn the limit again.
    let limits = LimitsSettings { max_model_calls: 2, model_calls_unlimited: false, ..LimitsSettings::default() };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())).with_limits(limits), &FakeTools::default(), &auto_gate(), "again");
    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    assert!(body_of(&requests[3])["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE));
    assert_eq!(texts(&events), ["next"]);
    assert!(
        usages(&events).iter().all(|u| u.limit == Some(named)),
        "the next turn reports the learned limit from its first call"
    );
}

#[test]
fn an_overflow_that_names_no_limit_is_retried_at_seventy_percent_of_the_estimate() {
    let raw = untrimmed_long_estimate();
    let provider = serve(vec![overflow_400("Input is too long for this model."), Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { max_tokens: Some(512), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let expected = limit_for(raw * 7 / 10, 512);
    assert_eq!(conv.learned_limits().lock().unwrap().get(&model_key(&provider.url, MODEL)), Some(&expected));
    let retry = body_of(&requests[1]);
    assert!(retry["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE));
    assert!(raw_estimate(&retry) <= budget_of(expected, 512) as u32);
    assert_eq!(texts(&events), ["ok"]);
}

#[test]
fn a_413_is_retried_once_with_a_smaller_limit() {
    let provider = serve(vec![
        Script::error("413 Payload Too Large", json!({"error": {"message": "Request Entity Too Large"}})),
        Script::json(text_reply("ok")),
    ]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { max_tokens: Some(512), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(body_of(&requests[1])["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE));
    assert_eq!(texts(&events), ["ok"]);
}

#[test]
fn a_provider_error_in_a_200_body_saying_the_prompt_is_too_long_is_retried() {
    let provider = serve(vec![
        Script::json(json!({"error": {"message": "prompt is too long: 250000 tokens > 200000 maximum", "code": 400}})),
        Script::json(text_reply("ok")),
    ]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { max_tokens: Some(512), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    assert_eq!(provider.requests().len(), 2);
    assert_eq!(texts(&events), ["ok"]);
}

#[test]
fn a_400_that_is_not_an_overflow_is_shown_once_and_not_retried() {
    let provider = serve(vec![Script::error("400 Bad Request", json!({"error": {"message": "invalid model", "code": 400}}))]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { max_tokens: Some(512), context_limit: Some(1_000_000), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    assert_eq!(provider.requests().len(), 1, "a plain 400 is not an overflow");
    assert_eq!(texts(&events), ["The provider returned HTTP 400: invalid model"]);
    assert!(conv.learned_limits().lock().unwrap().is_empty(), "nothing is learned");
}

#[test]
fn an_overflow_naming_a_limit_that_is_not_below_the_one_in_force_is_not_retried() {
    let provider = serve(vec![overflow_400("This model's maximum context length is 128000 tokens.")]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { context_limit: Some(8_000), max_tokens: Some(512), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    assert_eq!(provider.requests().len(), 1, "the same request with the same limit would fail the same way");
    assert_eq!(texts(&events), ["The provider returned HTTP 400: This model's maximum context length is 128000 tokens."]);
    assert_eq!(conv.learned_limits().lock().unwrap().get(&model_key(&provider.url, MODEL)), None);
}

#[test]
fn an_overflow_with_images_is_not_taken_for_a_refusal_and_the_images_are_still_sent() {
    let provider = serve(vec![
        // The limit stays above the minimum request so the retry can be sent.
        overflow_400("This model's maximum context length is 32768 tokens."),
        Script::json(text_reply("seen")),
    ]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("overflow-image");
    let store = dir.store();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    let events = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "what is this?", 1));

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(carries_image(&requests[0]) && carries_image(&requests[1]), "the retry still sends the image, which fits");
    assert_eq!(texts(&events), ["seen"], "no notice about images");
    assert!(conv.no_vision().lock().unwrap().is_empty(), "the model is not marked as refusing images");
}

#[test]
fn an_image_refusal_after_the_overflow_retry_still_gets_the_image_retry_and_the_notice() {
    let provider = serve(vec![
        // The limit stays above the minimum request so the retry can be sent.
        overflow_400("This model's maximum context length is 32768 tokens."),
        refused_images(),
        Script::json(text_reply("text only")),
    ]);
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("overflow-then-refusal");
    let store = dir.store();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    let events = turn_message(&mut agent, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "look", 2));

    let requests = provider.requests();
    assert_eq!(requests.len(), 3, "overflow, the refused retry, and the image-free retry");
    assert!(carries_image(&requests[1]) && !carries_image(&requests[2]));
    assert_eq!(texts(&events), ["text only", NO_VISION]);
    assert!(conv.no_vision().lock().unwrap().contains(&model_key(&provider.url, MODEL)), "the refusal is remembered");
}

#[test]
fn when_the_overflow_retry_fails_too_its_error_is_shown_and_there_is_no_third_request() {
    let provider = serve(vec![overflow_400("Input is too long."), overflow_400("Input is still too long.")]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { max_tokens: Some(512), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    assert_eq!(provider.requests().len(), 2, "one retry, no loop");
    assert_eq!(texts(&events), ["The provider returned HTTP 400: Input is still too long."]);
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
}

#[test]
fn an_overflow_after_text_was_streamed_is_not_retried() {
    let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n\
                data: {\"error\":{\"message\":\"Input is too long.\"}}\n\n";
    let provider = serve(vec![Script::sse(body), Script::json(text_reply("never sent"))]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { max_tokens: Some(512), ..settings(&provider.url, true) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");

    assert_eq!(provider.requests().len(), 1, "text was already shown, so there is no retry");
    assert_eq!(deltas(&events), ["partial"]);
    assert_eq!(texts(&events), ["The provider reported an error: Input is too long."]);
}

#[test]
fn the_learned_limit_survives_a_reset_and_a_restore_and_the_smaller_of_it_and_the_configured_limit_applies() {
    let raw = untrimmed_long_estimate();
    let small = limit_for(raw * 3 / 4, 512);
    let big = limit_for(raw * 2, 512);
    let conv = Conversation::new().unwrap();
    let provider = serve(vec![Script::json(text_reply("a"))]);
    let key = model_key(&provider.url, MODEL);
    conv.learned_limits().lock().unwrap().insert(key.clone(), small);

    // The configured limit is large and the learned one small: the request is trimmed to the learned one.
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s = LlmSettings { context_limit: Some(big), max_tokens: Some(512), ..settings(&provider.url, false) };
    turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");
    assert!(last_body(&provider)["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE), "learned small applies");

    // A reset and a restore keep what was learned.
    conv.reset().unwrap();
    assert_eq!(conv.learned_limits().lock().unwrap().get(&key), Some(&small));
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    assert_eq!(conv.learned_limits().lock().unwrap().get(&key), Some(&small));

    // The configured limit is small and the learned one large: the configured one applies.
    conv.learned_limits().lock().unwrap().insert(key, big);
    let provider = serve(vec![Script::json(text_reply("b"))]);
    let s = LlmSettings { context_limit: Some(small), max_tokens: Some(512), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "now");
    assert!(last_body(&provider)["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE), "configured small applies");
    assert!(usages(&events)[0].trimmed);
}

#[test]
fn a_retry_that_no_longer_fits_shows_the_notice_and_sends_nothing_more() {
    let provider = serve(vec![overflow_400("Input is too long.")]);
    let conv = Conversation::new().unwrap();
    conv.restore(conv.id(), long_history(3), Vec::new(), false);
    // The newest message alone is about 7,500 tokens: no trim of the history can make the retry fit.
    let huge = "word ".repeat(6000);
    let s = LlmSettings { max_tokens: Some(512), ..settings(&provider.url, false) };
    let events = turn(&mut agent_for(&s, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), &huge);

    assert_eq!(provider.requests().len(), 1, "the retry is not sent");
    let said = texts(&events);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("This conversation no longer fits the model's context window (about "), "{}", said[0]);
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
}

#[test]
fn the_conversations_last_usage_is_the_last_usage_event_and_a_turn_without_a_request_leaves_it() {
    let provider = serve(vec![Script::json(with_usage(text_reply("a"), 321))]);
    let conv = Conversation::new().unwrap();
    let s = settings(&provider.url, false);
    let mut agent = agent_for(&s, &conv, Arc::new(TurnCancel::new())).with_last_usage(conv.last_usage());
    let events = turn(&mut agent, &FakeTools::default(), &auto_gate(), "hi");

    let emitted = usages(&events);
    assert_eq!(emitted.len(), 2, "one before the request, one with the provider's count");
    assert_eq!(emitted[1].used, 321);
    assert_eq!(conv.last_usage().lock().unwrap().clone(), Some(emitted[1].clone()), "the last usage is the last event");

    // A failed request still emits the usage before it was sent, and that is the last usage too.
    let refused = serve(vec![Script::error("500 Internal Server Error", json!({"error": {"message": "down"}}))]);
    let s = settings(&refused.url, false);
    let mut agent = agent_for(&s, &conv, Arc::new(TurnCancel::new())).with_last_usage(conv.last_usage());
    let events = turn(&mut agent, &FakeTools::default(), &auto_gate(), "again");
    let emitted_again = usages(&events);
    assert_eq!(emitted_again.len(), 1, "no reply, so only the usage before the request");
    assert_eq!(conv.last_usage().lock().unwrap().clone(), emitted_again.last().cloned());
}

fn live_facts(state: InputState) -> SessionFacts {
    SessionFacts {
        state,
        integration: IntegrationStatus::Live,
        observer: ObserverStatus::Ok,
        size: (30, 120),
        cwd: Some(Cwd { host: "box".into(), path: "/home/u".into() }),
    }
}

/// The environment note is read per call from the shell, and the exit note is added once the shell has exited. Without a
/// shell (a fake with no facts) neither is said.
#[test]
fn the_environment_and_exit_notes_are_read_per_call_from_the_shell() {
    let provider = serve(vec![
        Script::json(text_reply("one")),
        Script::json(text_reply("two")),
        Script::json(text_reply("three")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let pwsh = TopLevel { sh: Some("pwsh".into()), ..TopLevel::default() };
    let live = FakeTools { facts: Some(live_facts(InputState::Prompt)), top: pwsh, ..FakeTools::default() };
    turn(&mut agent, &live, &no_gate(), "first");
    let exited = FakeTools { facts: Some(live_facts(InputState::Exited)), ..FakeTools::default() };
    turn(&mut agent, &exited, &no_gate(), "second");
    turn(&mut agent, &FakeTools::default(), &no_gate(), "third");

    let requests = provider.requests();
    let system = |n: usize| system_of(&requests[n]);
    let first = system(0);
    assert!(first.contains("\nEnvironment: "), "{first}");
    assert!(first.contains(", shell pwsh, terminal 30 rows x 120 columns."), "{first}");
    assert!(first.contains("Directory: box:/home/u."), "{first}");
    assert!(first.contains("Shell integration: live."), "{first}");
    assert!(first.contains("Approval: manual. Every run_command asks the user first."), "{first}");
    assert!(!first.contains("The shell exited or crashed"), "{first}");

    let second = system(1);
    assert!(second.contains("The shell exited or crashed, so nothing more can run in it."), "{second}");
    assert!(second.contains("\"Start new session\" button in the input bar, and do not retry."), "{second}");
    assert!(!second.contains("\nEnvironment: "), "an exited shell has no environment note: {second}");

    let third = system(2);
    assert!(!third.contains("\nEnvironment: ") && !third.contains("shell exited or crashed"), "{third}");
}

/// A nested shell is named once: the location note covers it, so the environment note leaves out its shell and directory.
#[test]
fn a_nested_shell_is_not_described_twice() {
    let provider = serve(vec![Script::json(text_reply("ok"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let nested = TopLevel {
        key: 1,
        location: Some("ssh box".into()),
        user: Some("u".into()),
        host: Some("box".into()),
        sh: Some("bash".into()),
        ..TopLevel::default()
    };
    let tools = FakeTools { facts: Some(live_facts(InputState::Running)), top: nested, ..FakeTools::default() };
    turn(&mut agent, &tools, &no_gate(), "where am I");
    let system = system_of(&provider.requests()[0]);
    assert!(system.contains("You are in a nested/remote shell: ssh box, as u@box, shell bash."), "{system}");
    assert!(system.contains("\nEnvironment: ") && system.contains("terminal 30 rows x 120 columns."), "{system}");
    assert!(!system.contains(", shell bash, terminal") && !system.contains("Directory: box:/home/u."), "{system}");
}

/// An agent whose reply panics, as a bug in the loop would.
struct PanickingAgent;

impl agent::Agent for PanickingAgent {
    fn respond(&mut self, _message: &UserMessage, _ctx: &AgentCtx<'_>) {
        panic!("reply bug");
    }
}

#[test]
fn a_panicking_reply_still_ends_the_turn_with_a_notice_and_done() {
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
    let gate = no_gate();
    let tools = FakeTools::default();
    let ctx = AgentCtx::new(&tools, &gate, &emit);
    // Not rethrown: the caller gets back here.
    agent::run_turn(&mut PanickingAgent, &UserMessage::text("hi"), &ctx);
    let events = log.into_inner().unwrap();
    assert!(
        matches!(events.as_slice(), [AgentEvent::Notice { text }, AgentEvent::Done] if text.contains("internal error")),
        "{events:?}"
    );
}

#[test]
fn run_reply_catches_a_panic_without_emitting_done() {
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
    let gate = no_gate();
    let tools = FakeTools::default();
    let ctx = AgentCtx::new(&tools, &gate, &emit);
    agent::run_reply(&mut PanickingAgent, &UserMessage::text("hi"), &ctx);
    let events = log.into_inner().unwrap();
    assert!(matches!(events.as_slice(), [AgentEvent::Notice { .. }]), "{events:?}");
}

#[test]
fn on_drop_fire_runs_once_and_the_later_drop_does_nothing() {
    let runs = std::cell::Cell::new(0);
    {
        let mut guard = agent::OnDrop::new(|| runs.set(runs.get() + 1));
        guard.fire();
        assert_eq!(runs.get(), 1, "fire runs the closure now");
    }
    assert_eq!(runs.get(), 1, "the drop after fire does not run it again");
}

/// A host of external tools that a test changes between model requests: its list is read at each request. A call may
/// replace the list (`replace_on_call`), as a server that connects or drops during a turn would.
struct McpFake {
    tools: Mutex<Vec<String>>,
    on_call: Mutex<Option<Vec<String>>>,
}

fn names(tools: &[&str]) -> Vec<String> {
    tools.iter().map(|t| t.to_string()).collect()
}

impl McpFake {
    fn with(tools: &[&str]) -> Self {
        McpFake { tools: Mutex::new(names(tools)), on_call: Mutex::new(None) }
    }

    fn set(&self, tools: &[&str]) {
        *self.tools.lock().unwrap() = names(tools);
    }

    fn replace_on_call(&self, tools: &[&str]) {
        *self.on_call.lock().unwrap() = Some(names(tools));
    }
}

impl ExternalToolHost for McpFake {
    fn schemas(&self) -> Vec<ExternalToolSchema> {
        self.tools
            .lock()
            .unwrap()
            .iter()
            .map(|name| ExternalToolSchema {
                name: name.clone(),
                description: format!("fake {name}"),
                parameters: json!({"type": "object", "properties": {}}),
            })
            .collect()
    }

    fn owns(&self, name: &str) -> bool {
        self.tools.lock().unwrap().iter().any(|n| n == name)
    }

    fn approval(&self, _name: &str) -> ExternalApproval {
        ExternalApproval::Auto
    }

    fn display(&self, name: &str, _args: &Value) -> ExternalDisplay {
        ExternalDisplay { server: "fake-server".to_string(), tool: name.to_string() }
    }

    fn call(&self, name: &str, _args: Value, _cancel: &TurnCancel) -> Result<String, String> {
        let next = self.on_call.lock().unwrap().take();
        if let Some(tools) = next {
            *self.tools.lock().unwrap() = tools;
        }
        Ok(format!("{name} ran"))
    }
}

/// Runs one turn with `host` attached, as the app attaches the tools of its MCP servers.
fn turn_with_host(agent: &mut LlmAgent, host: &McpFake, text: &str) -> Vec<AgentEvent> {
    let gate = auto_gate();
    let cancel = TurnCancel::new();
    let tools = FakeTools::default();
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| log.lock().unwrap().push(ev);
    let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(host, &cancel);
    agent::run_turn(agent, &UserMessage::text(text), &ctx);
    log.into_inner().unwrap()
}

/// The MCP note of a request's system message, from its start to the end (the note is the last block), if it has one.
fn note_of(raw: &str) -> Option<String> {
    let system = system_of(raw);
    system.find("MCP tools changed").map(|at| system[at..].to_string())
}

fn tool_names_of(raw: &str) -> Vec<String> {
    body_of(raw)["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn the_first_request_of_a_conversation_has_no_mcp_note() {
    let provider = serve(vec![Script::json(text_reply("hi"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn_with_host(&mut agent, &McpFake::with(&["ext_a"]), "hello");
    let requests = provider.requests();
    assert!(tool_names_of(&requests[0]).contains(&"ext_a".to_string()), "the host tool is offered");
    assert_eq!(note_of(&requests[0]), None);
}

#[test]
fn an_unchanged_set_of_tools_gives_no_note_on_the_next_turn() {
    let provider = serve(vec![Script::json(text_reply("one")), Script::json(text_reply("two"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a"]);
    turn_with_host(&mut agent, &host, "first");
    turn_with_host(&mut agent, &host, "second");
    assert_eq!(note_of(&provider.requests()[1]), None);
}

#[test]
fn a_tool_that_appears_during_a_turn_is_not_in_the_system_text() {
    let provider = serve(vec![Script::json(tool_reply(&[("c1", "ext_a", "{}")])), Script::json(text_reply("done"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a"]);
    // The call to ext_a is the moment ext_b's server finishes connecting.
    host.replace_on_call(&["ext_a", "ext_b"]);
    turn_with_host(&mut agent, &host, "use it");
    let requests = provider.requests();
    assert_eq!(note_of(&requests[0]), None, "the first request is not noted");
    assert!(tool_names_of(&requests[1]).contains(&"ext_b".to_string()));
    assert_eq!(note_of(&requests[1]), None, "the note is never in the system text");
    assert!(!requests[1].contains("MCP tools changed"), "the reply to it has no calls, so the note is not delivered yet");
}

#[test]
fn a_tool_that_goes_away_is_noted_as_no_longer_available() {
    let provider = serve(vec![Script::json(text_reply("one")), Script::json(text_reply("two"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a", "ext_b"]);
    turn_with_host(&mut agent, &host, "first");
    host.set(&["ext_a"]);
    turn_with_host(&mut agent, &host, "second");
    let requests = provider.requests();
    assert!(!tool_names_of(&requests[1]).contains(&"ext_b".to_string()), "the request does not offer it");
    assert_eq!(note_of(&requests[1]), None, "the note is never in the system text");
}

#[test]
fn both_halves_are_said_once_in_the_first_result_and_not_in_the_system_text() {
    let provider = serve(vec![
        Script::json(text_reply("one")),
        Script::json(text_reply("two")),
        Script::json(tool_reply(&[("c1", "y", "{}")])),
        Script::json(text_reply("three")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["x"]);
    turn_with_host(&mut agent, &host, "first");
    host.set(&["y"]);
    // The reply to this request is text only: the note is not delivered, so the next turn's request says it again.
    turn_with_host(&mut agent, &host, "second");
    turn_with_host(&mut agent, &host, "third");
    let requests = provider.requests();
    assert_eq!(requests.len(), 4, "{requests:?}");
    assert!(requests.iter().all(|raw| note_of(raw).is_none()), "the note is never in the system text");
    assert!(!requests[1].contains("MCP tools changed"), "undelivered, so not in any result yet");
    assert!(!requests[2].contains("MCP tools changed"), "the note is delivered by the reply to this request, not before");
    let results = tool_results_of(&requests[3]);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(results[0].contains("Now available: y.") && results[0].contains("No longer available: x ("), "{results:?}");
    assert_eq!(results[0].matches("MCP tools changed").count(), 1, "{results:?}");
    assert_eq!(serde_json::to_string(&stored(&conv.history())).unwrap().matches("MCP tools changed").count(), 1);
}

#[test]
fn a_new_conversation_starts_with_no_note() {
    let provider = serve(vec![Script::json(text_reply("one")), Script::json(text_reply("two"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn_with_host(&mut agent, &McpFake::with(&["ext_a"]), "first");
    conv.reset().unwrap();
    let mut fresh = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn_with_host(&mut fresh, &McpFake::with(&["ext_b"]), "second");
    assert_eq!(note_of(&provider.requests()[1]), None);
}

#[test]
fn a_request_that_fails_does_not_move_the_baseline_so_the_retry_still_says_it() {
    let provider = serve(vec![
        Script::json(text_reply("one")),
        Script::error("400 Bad Request", json!({"error": {"message": "no-such-model", "code": 400}})),
        Script::json(tool_reply(&[("c1", "ext_a", "{}")])),
        Script::json(text_reply("done")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a"]);
    turn_with_host(&mut agent, &host, "first");
    host.set(&["ext_a", "ext_b"]);
    turn_with_host(&mut agent, &host, "second, fails");
    turn_with_host(&mut agent, &host, "third");
    let requests = provider.requests();
    assert_eq!(requests.len(), 4, "the failed turn made one request");
    assert!(!requests[1].contains("MCP tools changed"), "the failed request carried it, but nothing was delivered");
    assert_eq!(note_of(&requests[2]), None, "the note is never in the system text");
    let results = tool_results_of(&requests[3]);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(results[0].ends_with(NOTE_B_IN_RESULT), "{results:?}");
    assert_eq!(requests[3].matches("MCP tools changed").count(), 1, "{}", requests[3]);
}

/// The MCP note that says ext_b came.
const NOTE_B: &str = "MCP tools changed since your last request. Now available: ext_b.";
/// The same note as the first tool result of a reply carries it: on its own line, at the end.
const NOTE_B_IN_RESULT: &str = "\nMCP tools changed since your last request. Now available: ext_b.";

/// The model-facing text of each tool result in a request's messages, in order.
fn tool_results_of(raw: &str) -> Vec<String> {
    body_of(raw)["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Runs one turn with `host` attached and command 7 open. Command 7 exits as soon as the reply is read (see
/// `a_command_finishing_during_a_non_streamed_reply_discards_it`), so the reply is discarded.
fn turn_with_host_and_open_command(agent: &mut LlmAgent, host: &McpFake, text: &str) -> Vec<AgentEvent> {
    let gate = auto_gate();
    let cancel = TurnCancel::new();
    let tools = shell_with_command_7();
    let log: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let emit = |ev: AgentEvent| {
        if matches!(ev, AgentEvent::Thinking { active: false }) {
            tools.open.lock().unwrap().clear();
        }
        log.lock().unwrap().push(ev);
    };
    let ctx = AgentCtx::new(&tools, &gate, &emit).with_external_tools(host, &cancel);
    agent::run_turn(agent, &UserMessage::text(text), &ctx);
    log.into_inner().unwrap()
}

#[test]
fn a_tool_that_appears_during_a_turn_is_also_noted_in_the_first_result_of_the_next_reply() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("c1", "ext_a", "{}")])),
        Script::json(tool_reply(&[("c2", "ext_a", "{}")])),
        Script::json(text_reply("done")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a"]);
    // The call to ext_a is the moment ext_b's server finishes connecting: c1 ran before the note existed.
    host.replace_on_call(&["ext_a", "ext_b"]);
    turn_with_host(&mut agent, &host, "use it");
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(note_of(&requests[1]), None, "the note is never in the system text");
    assert!(!requests[1].contains("MCP tools changed"), "c1 has not run yet when this request is sent");
    assert_eq!(note_of(&requests[2]), None, "the next request was offered the same set as the last accepted reply");
    let results = tool_results_of(&requests[2]);
    assert_eq!(results.len(), 2, "{results:?}");
    assert!(!results[0].contains("MCP tools changed"), "c1 ran before the note existed: {results:?}");
    assert!(results[1].ends_with(NOTE_B_IN_RESULT), "{results:?}");
    assert_eq!(results[1].matches(NOTE_B).count(), 1, "{results:?}");
}

#[test]
fn only_the_first_result_of_the_reply_carries_the_note_and_later_requests_do_not_repeat_it() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("c1", "ext_a", "{}")])),
        Script::json(tool_reply(&[("c2", "ext_a", "{}"), ("c3", "ext_a", "{}")])),
        Script::json(text_reply("done")),
        Script::json(text_reply("again")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a"]);
    host.replace_on_call(&["ext_a", "ext_b"]);
    turn_with_host(&mut agent, &host, "use it");
    turn_with_host(&mut agent, &host, "more");
    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    assert!(!requests[1].contains("MCP tools changed"), "the note is not in the system text or any result yet");
    let results = tool_results_of(&requests[2]);
    assert_eq!(results.len(), 3, "{results:?}");
    assert!(results[1].ends_with(NOTE_B_IN_RESULT), "{results:?}");
    assert!(!results[2].contains("MCP tools changed"), "{results:?}");
    assert_eq!(requests[3].matches("MCP tools changed").count(), 1, "only the stored result says it, once: {}", requests[3]);
    assert_eq!(note_of(&requests[3]), None);
}

#[test]
fn a_tool_that_goes_away_is_also_noted_in_the_first_result_of_the_reply() {
    let provider = serve(vec![
        Script::json(text_reply("one")),
        Script::json(tool_reply(&[("c1", "ext_a", "{}")])),
        Script::json(text_reply("two")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a", "ext_b"]);
    turn_with_host(&mut agent, &host, "first");
    host.set(&["ext_a"]);
    turn_with_host(&mut agent, &host, "second");
    let requests = provider.requests();
    let gone = "MCP tools changed since your last request. No longer available: ext_b (their server was disabled, disconnected or \
                failed): do not call them.";
    assert_eq!(note_of(&requests[1]), None, "the note is never in the system text");
    let results = tool_results_of(&requests[2]);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(results[0].ends_with(&format!("\n{gone}")), "{results:?}");
}

#[test]
fn without_a_change_no_request_has_the_note_in_a_tool_result() {
    let provider = serve(vec![
        Script::json(tool_reply(&[("c1", "ext_a", "{}")])),
        Script::json(tool_reply(&[("c2", "ext_a", "{}")])),
        Script::json(text_reply("done")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    turn_with_host(&mut agent, &McpFake::with(&["ext_a"]), "use it");
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|raw| !raw.contains("MCP tools changed")), "no note anywhere");
}

#[test]
fn a_discarded_reply_with_calls_leaves_no_note_behind_and_the_redo_gets_it_once() {
    let provider = serve(vec![
        Script::json(text_reply("one")),
        // Discarded: command 7 exits while this reply is read, so its call does not run.
        Script::json(tool_reply(&[("c1", "ext_a", "{}")])),
        Script::json(tool_reply(&[("c2", "ext_a", "{}")])),
        Script::json(text_reply("done")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a"]);
    turn_with_host(&mut agent, &host, "first");
    host.set(&["ext_a", "ext_b"]);
    let events = turn_with_host_and_open_command(&mut agent, &host, "second");
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ReplyDiscarded)), "{events:?}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 4, "{events:?}");
    assert!(!requests[1].contains("MCP tools changed"), "the discarded reply's request: nothing delivered");
    assert!(!requests[2].contains("MCP tools changed"), "the discard delivered nothing, so the redo's request has no note");
    // The redo's reply makes the call that gets the note: the discarded reply's call never ran, so it is not in the history.
    let results = tool_results_of(&requests[3]);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(results[0].ends_with(NOTE_B_IN_RESULT), "{results:?}");
    let stored_text = serde_json::to_string(&stored(&conv.history())).unwrap();
    assert!(!stored_text.contains("\"c1\""), "the discarded call is not in the history");
    assert_eq!(stored_text.matches("MCP tools changed").count(), 1, "{stored_text}");
}

#[test]
fn a_text_only_reply_does_not_move_the_baseline_so_the_note_rides_on_a_later_tool_result() {
    let provider = serve(vec![
        Script::json(text_reply("one")),
        Script::json(text_reply("two")),
        Script::json(tool_reply(&[("c1", "ext_a", "{}")])),
        Script::json(text_reply("done")),
    ]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let host = McpFake::with(&["ext_a"]);
    turn_with_host(&mut agent, &host, "first");
    host.set(&["ext_a", "ext_b"]);
    turn_with_host(&mut agent, &host, "second, text only");
    // The tools are the same as in the last request, which had the note: it is said again, on the call's result.
    turn_with_host(&mut agent, &host, "third");
    let requests = provider.requests();
    assert_eq!(requests.len(), 4, "{requests:?}");
    assert_eq!(note_of(&requests[1]), None, "the note is never in the system text");
    assert!(!requests[1].contains("MCP tools changed"), "the text-only reply delivered nothing");
    assert_eq!(note_of(&requests[2]), None, "the note is never in the system text");
    assert!(!requests[2].contains("MCP tools changed"), "the request that makes the call is not noted in any result yet");
    let results = tool_results_of(&requests[3]);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(results[0].ends_with(NOTE_B_IN_RESULT), "{results:?}");
    assert_eq!(requests[3].matches("MCP tools changed").count(), 1, "{}", requests[3]);
}


// Automatic compaction (core/chat/compaction) against a concurrent fake provider.

/// A shared list that tests can wait on with a condvar instead of sleeping.
struct Log<T> {
    inner: Mutex<Vec<T>>,
    cv: Condvar,
}

impl<T> Default for Log<T> {
    fn default() -> Self {
        Self { inner: Mutex::new(Vec::new()), cv: Condvar::new() }
    }
}

impl<T> Log<T> {
    fn push(&self, item: T) {
        let mut items = self.inner.lock().unwrap();
        items.push(item);
        self.cv.notify_all();
    }

    fn take(&self) -> Vec<T> {
        let mut items = self.inner.lock().unwrap();
        std::mem::take(&mut *items)
    }

    fn snapshot(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.inner.lock().unwrap().clone()
    }

    fn wait_for(&self, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut items = self.inner.lock().unwrap();
        while items.len() < n {
            let (next, _) = self.cv.wait_timeout(items, Duration::from_millis(10)).unwrap();
            items = next;
            assert!(Instant::now() < deadline, "timed out waiting for {n} items (have {})", items.len());
        }
    }
}

/// A scripted response to the summarizer side call.
enum SummaryReply {
    Text(&'static str),
    Error(&'static str, Value),
}

/// Releases a held summarizer response on demand, without sleeps in the tests.
struct SummaryGate {
    state: Mutex<(bool, bool)>,
    cv: Condvar,
}

impl SummaryGate {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new((false, false)), cv: Condvar::new() })
    }

    fn release(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.cv.notify_all();
    }

    fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.1 = true;
        self.cv.notify_all();
    }

    /// Returns false when stopped before release.
    fn wait(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        while !state.0 && !state.1 {
            let (next, _) = self.cv.wait_timeout(state, Duration::from_millis(10)).unwrap();
            state = next;
        }
        !state.1
    }
}

/// A fake provider that serves agent turns and summarizer side calls concurrently, routing by body: a side call has
/// `tools: null`, an agent request has the tool list. `hold_first_summary` blocks the first summary until its gate is
/// released, so a test can hold the job while the agent reaches the fit gate.
struct CompactionProvider {
    url: String,
    agent_requests: Arc<Log<Value>>,
    summary_requests: Arc<Log<Value>>,
    gate: Arc<SummaryGate>,
    hold: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<()>, Condvar)>,
    listener: Option<thread::JoinHandle<()>>,
    conns: Arc<Mutex<Vec<thread::JoinHandle<()>>>>,
}

impl CompactionProvider {
    fn agent_requests(&self) -> Vec<Value> {
        self.agent_requests.snapshot()
    }

    fn summary_requests(&self) -> Vec<Value> {
        self.summary_requests.snapshot()
    }

    fn release(&self) {
        self.hold.store(false, Ordering::SeqCst);
        self.gate.release();
    }

    fn hold(&self, hold: bool) {
        self.hold.store(hold, Ordering::SeqCst);
    }
}

impl Drop for CompactionProvider {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.1.notify_all();
        self.gate.stop();
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        let conns: Vec<_> = std::mem::take(&mut *self.conns.lock().unwrap());
        for conn in conns {
            let _ = conn.join();
        }
    }
}

fn serve_compaction(
    agent_scripts: Vec<Script>,
    summary_replies: Vec<SummaryReply>,
    hold_first_summary: bool,
) -> CompactionProvider {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake provider");
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    // Two extra accepted connections tolerate a client that reconnects before sending its request.
    let total = agent_scripts.len() + summary_replies.len() + 2;
    let agent_scripts = Arc::new(Mutex::new(VecDeque::from(agent_scripts)));
    let summary_replies = Arc::new(Mutex::new(VecDeque::from(summary_replies)));
    let agent_requests = Arc::new(Log::default());
    let summary_requests = Arc::new(Log::default());
    let gate = SummaryGate::new();
    let hold = Arc::new(AtomicBool::new(hold_first_summary));
    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new((Mutex::new(()), Condvar::new()));
    let conns: Arc<Mutex<Vec<thread::JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
    let (scripts, replies, a_log, s_log, job_gate, job_hold, job_stop, job_wake, job_conns) = (
        agent_scripts.clone(),
        summary_replies.clone(),
        agent_requests.clone(),
        summary_requests.clone(),
        gate.clone(),
        hold.clone(),
        stop.clone(),
        wake.clone(),
        conns.clone(),
    );
    let server = thread::Builder::new().name("compaction-provider".into()).spawn(move || {
        let mut handled = 0;
        while handled < total && !job_stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut sock, _)) => {
                    handled += 1;
                    sock.set_nonblocking(false).unwrap();
                    let _ = sock.set_nodelay(true);
                    let scripts = scripts.clone();
                    let replies = replies.clone();
                    let a_log = a_log.clone();
                    let s_log = s_log.clone();
                    let gate = job_gate.clone();
                    let hold = job_hold.clone();
                    let conn = thread::Builder::new().name("compaction-conn".into()).spawn(move || {
                        let raw = read_request(&mut sock);
                        let Some(body) = raw.split_once("\r\n\r\n").and_then(|(_, b)| serde_json::from_str::<Value>(b).ok()) else {
                            return;
                        };
                        if body["tools"].is_null() {
                            s_log.push(body);
                            let reply = replies.lock().unwrap().pop_front();
                            let Some(reply) = reply else { return };
                            if hold.load(Ordering::SeqCst) && !gate.wait() {
                                return;
                            }
                            let script = match reply {
                                SummaryReply::Text(text) => Script::json(text_reply(text)),
                                SummaryReply::Error(status, body) => Script::error(status, body),
                            };
                            write_response(&mut sock, &script);
                        } else {
                            a_log.push(body);
                            let script = scripts.lock().unwrap().pop_front();
                            let Some(script) = script else { return };
                            write_response(&mut sock, &script);
                            if script.stall {
                                thread::sleep(Duration::from_secs(5));
                            }
                        }
                    });
                    if let Ok(conn) = conn {
                        job_conns.lock().unwrap().push(conn);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    let guard = job_wake.0.lock().unwrap();
                    let _ = job_wake.1.wait_timeout(guard, Duration::from_millis(10)).unwrap();
                }
                Err(_) => break,
            }
        }
    }).unwrap();
    CompactionProvider { url, agent_requests, summary_requests, gate, hold, stop, wake, listener: Some(server), conns }
}

/// A context limit whose trim budget is at least `budget` for `reserve` tokens of output.
fn limit_for_budget(budget: u32, reserve: u32) -> u32 {
    u32::try_from((10 * (i64::from(budget) + i64::from(reserve)) + 8) / 9).unwrap()
}

/// The raw estimate of the first request for `text`, before calibration.
fn first_estimate(text: &str) -> u32 {
    let system = prompt::system_prompt();
    let breakdown = context::breakdown(
        &system,
        &prompt::tool_definitions(),
        &[json!({"role": "system", "content": system}), json!({"role": "user", "content": text})],
    );
    breakdown.total()
}

/// The raw estimate of one wire request (including its system message).
fn estimate_of(messages: &[Value]) -> u32 {
    context::breakdown(&prompt::system_prompt(), &prompt::tool_definitions(), messages).total()
}

/// The exact usage at which `over_threshold` triggers for `limit` and `reserve`.
fn threshold_usage(limit: u32, reserve: u32) -> u32 {
    u32::try_from(trim::budget(limit, reserve) * 4 / 5).unwrap()
}

/// Settings with a known context limit and reserve.
fn limited_settings(url: &str, limit: u32) -> LlmSettings {
    LlmSettings { context_limit: Some(limit), max_tokens: Some(100), ..settings(url, false) }
}

/// Everything a compaction integration test drives: the fake provider, conversation, job threads and event log shared
/// by the agent loop and the job finishers.
struct CompactionHarness {
    provider: CompactionProvider,
    settings: LlmSettings,
    conv: Conversation,
    cancel: Arc<TurnCancel>,
    auto: bool,
    jobs: Arc<Log<thread::JoinHandle<()>>>,
    events: Arc<Log<AgentEvent>>,
    busy: Arc<AtomicBool>,
    job_cancels: Arc<Log<Arc<TurnCancel>>>,
}

impl CompactionHarness {
    fn new(agent_scripts: Vec<Script>, summary_replies: Vec<SummaryReply>, hold: bool, limit: Option<u32>, auto: bool) -> Self {
        let provider = serve_compaction(agent_scripts, summary_replies, hold);
        let settings = match limit {
            Some(limit) => limited_settings(&provider.url, limit),
            None => settings(&provider.url, false),
        };
        CompactionHarness {
            provider,
            settings,
            conv: Conversation::new().unwrap(),
            cancel: Arc::new(TurnCancel::new()),
            auto,
            jobs: Arc::new(Log::default()),
            events: Arc::new(Log::default()),
            busy: Arc::new(AtomicBool::new(false)),
            job_cancels: Arc::new(Log::default()),
        }
    }

    /// A spawner mirroring lib.rs's `spawn_compaction`, so the same state machine and finisher rules are exercised.
    fn spawner(&self) -> Spawner {
        let compaction = self.conv.compaction();
        let history = self.conv.history();
        let calibration = self.conv.calibration();
        let last_usage = self.conv.last_usage();
        let events = self.events.clone();
        let jobs = self.jobs.clone();
        let busy = self.busy.clone();
        let job_cancels = self.job_cancels.clone();
        let settings = self.settings.clone();
        let client = http_client().unwrap();
        let conversation_id = self.conv.id();
        Arc::new(move |job, cancel, snapshot| {
            job_cancels.push(cancel.clone());
            let (compaction, history, calibration, last_usage) =
                (compaction.clone(), history.clone(), calibration.clone(), last_usage.clone());
            let (events, busy, settings, client, conversation_id) =
                (events.clone(), busy.clone(), settings.clone(), client.clone(), conversation_id.clone());
            let handle = thread::Builder::new().name("test-compaction".into()).spawn(move || {
                let input = side::summarizer_input(&snapshot, side::budget_chars(settings.context_limit, 1024));
                let request = format!(
                    "Summarize this conversation for context compaction: goals, decisions, files/commands touched, current state, open questions.\n\n{input}"
                );
                let result = tauri::async_runtime::block_on(
                    SideCall::new(&client, &settings, &conversation_id, 1024, cancel.clone())
                        .ask(SUMMARY_SYSTEM, vec![json!({"role": "user", "content": request})], Duration::from_secs(90)),
                );
                match result {
                    Ok(summary) => {
                        if !compaction.finish_ok(job, summary) || busy.load(Ordering::SeqCst) {
                            return;
                        }
                        let Some(pending) = compaction.take_ready() else { return };
                        let applied = {
                            let mut h = history.lock().unwrap();
                            h.replace_prefix(pending.boundary, side::compact_seed(&pending.summary))
                        };
                        if applied {
                            *calibration.lock().unwrap() = Calibrator::default();
                            *last_usage.lock().unwrap() = None;
                            events.push(AgentEvent::Compaction { phase: "done", message: None });
                        }
                    }
                    Err(reason) => {
                        let message = format!(
                            "Automatic compaction failed: {reason}. Send a message to continue with older context trimmed, or retry compaction."
                        );
                        if compaction.finish_err(job, message.clone()) {
                            events.push(AgentEvent::Compaction { phase: "failed", message: Some(message) });
                        }
                    }
                }
            }).unwrap();
            jobs.push(handle);
        })
    }

    /// Runs one turn, accumulating both agent events and job finisher events in `self.events`.
    fn turn(&self, tools: &dyn AgentTools, text: &str, hook: impl Fn(&AgentEvent)) -> Vec<AgentEvent> {
        self.events.take();
        self.busy.store(true, Ordering::SeqCst);
        let emit = |ev: AgentEvent| {
            hook(&ev);
            self.events.push(ev);
        };
        let gate = no_gate();
        let ctx = AgentCtx::new(tools, &gate, &emit);
        let mut agent = agent_for(&self.settings, &self.conv, self.cancel.clone())
            .with_auto_compaction(self.conv.compaction(), self.auto, self.spawner());
        agent::run_turn(&mut agent, &UserMessage::text(text), &ctx);
        self.busy.store(false, Ordering::SeqCst);
        // The agent-thread tail in lib.rs applies a Ready summary once the turn ends.
        self.apply_ready_tail();
        self.events.snapshot()
    }

    fn apply_ready_tail(&self) {
        let Some(pending) = self.conv.compaction().take_ready() else { return };
        let applied = {
            let history = self.conv.history();
            let mut history = history.lock().unwrap();
            history.replace_prefix(pending.boundary, side::compact_seed(&pending.summary))
        };
        if applied {
            *self.conv.calibration().lock().unwrap() = Calibrator::default();
            *self.conv.last_usage().lock().unwrap() = None;
            self.events.push(AgentEvent::Compaction { phase: "done", message: None });
        }
    }

    fn join_jobs(&self) {
        for handle in self.jobs.take() {
            handle.join().unwrap();
        }
    }

    fn events(&self) -> Vec<AgentEvent> {
        self.events.snapshot()
    }

    /// Mirrors `retry_compaction` on the state machine and background job.
    fn retry(&self) -> Result<(), String> {
        let snapshot = self.conv.history().lock().unwrap().snapshot();
        if !compaction::eligible(&snapshot) {
            return Err("Nothing to compact yet.".into());
        }
        let boundary = snapshot.len();
        let (job, cancel) = self.conv.compaction().begin_retry(boundary)?;
        self.events.push(AgentEvent::Compaction { phase: "running", message: None });
        self.spawner()(job, cancel, snapshot);
        Ok(())
    }
}

/// Spawns a watcher that opens `tools_gate` once the running compaction settles to Ready or Failed. Pairing it with a
/// `FakeTools` gate lets a test hold a tool call until the background job has settled, with no sleeps.
fn release_when_settled(h: &CompactionHarness, tools_gate: Arc<SummaryGate>) {
    let compaction = h.conv.compaction();
    thread::Builder::new().name("settlement-watcher".into()).spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while compaction.phase() == Phase::Running {
            assert!(Instant::now() < deadline, "the compaction job did not settle");
            thread::yield_now();
        }
        tools_gate.release();
    }).unwrap();
}

/// The compaction phases in `events`, in order.
fn compaction_phases(events: &[AgentEvent]) -> Vec<&'static str> {
    events.iter().filter_map(|e| match e {
        AgentEvent::Compaction { phase, .. } => Some(*phase),
        _ => None,
    }).collect()
}

/// The compaction phases in `events`, with their optional messages.
fn compaction_events(events: &[AgentEvent]) -> Vec<(&'static str, Option<String>)> {
    events.iter().filter_map(|e| match e {
        AgentEvent::Compaction { phase, message } => Some((*phase, message.clone())),
        _ => None,
    }).collect()
}

#[test]
fn compaction_events_use_the_wire_shape() {
    assert_eq!(
        serde_json::to_value(AgentEvent::Compaction { phase: "running", message: None }).unwrap(),
        json!({"type": "compaction", "phase": "running"})
    );
    assert_eq!(
        serde_json::to_value(AgentEvent::Compaction { phase: "failed", message: Some("boom".into()) }).unwrap(),
        json!({"type": "compaction", "phase": "failed", "message": "boom"})
    );
}

#[test]
fn threshold_trigger_summarizes_in_background_and_rewrites_prefix_in_place() {
    let warm = "hello world";
    let estimate = first_estimate(warm);
    let limit = limit_for_budget(estimate * 11 / 10, 100);
    let usage = threshold_usage(limit, 100);
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(text_reply("first"), u64::from(usage))),
            Script::json(text_reply("second")),
        ],
        vec![SummaryReply::Text("SUMMARY")],
        true,
        Some(limit),
        true,
    );
    h.turn(&FakeTools::default(), warm, |_| {});
    let events = h.turn(&FakeTools::default(), "please continue", |_| {});
    h.provider.summary_requests.wait_for(1);
    assert_eq!(compaction_events(&events), [("running", None)]);
    assert_eq!(h.provider.summary_requests().len(), 1, "one summarizer call");
    let summary = &h.provider.summary_requests()[0];
    assert_eq!(summary["tools"], Value::Null, "a side call carries no tools");
    assert_eq!(summary["messages"][0]["content"], SUMMARY_SYSTEM);
    let prompt = summary["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.starts_with("Summarize this conversation for context compaction:"), "{prompt}");
    assert!(prompt.contains("hello world") && prompt.contains("warmup") && prompt.contains("please continue"), "{prompt}");
    assert!(!prompt.contains("\"first\""), "the reply being made is not in the summary snapshot");
    assert_eq!(h.conv.compaction().phase(), Phase::Running);
    assert_eq!(stored(&h.conv.history()), vec![
        json!({"role": "user", "content": "hello world"}),
        json!({"role": "assistant", "content": "warmup"}),
        json!({"role": "user", "content": "please continue"}),
        json!({"role": "assistant", "content": "first"}),
    ], "the history is not rewritten before apply");
    assert!(*h.conv.calibration().lock().unwrap() != Calibrator::default(), "the reply calibrated the estimates");

    h.provider.release();
    h.join_jobs();
    assert_eq!(compaction_events(&h.events()), [("running", None), ("done", None)]);
    assert_eq!(h.conv.compaction().phase(), Phase::Idle);
    assert_eq!(stored(&h.conv.history()), vec![
        json!({"role": "user", "content": side::compact_seed("SUMMARY")}),
        json!({"role": "assistant", "content": "first"}),
    ]);
    assert!(!h.conv.calibration().lock().unwrap().observed(), "calibration was reset");
    assert!(h.conv.last_usage().lock().unwrap().is_none(), "last usage was cleared");

    let events = h.turn(&FakeTools::default(), "again", |_| {});
    assert!(!usages(&events)[0].calibrated, "the next request starts uncalibrated");
    let requests = h.provider.agent_requests();
    assert_eq!(requests.len(), 3);
    let messages = requests[2]["messages"].as_array().unwrap();
    assert_eq!(messages[1], json!({"role": "user", "content": side::compact_seed("SUMMARY")}));
    assert_eq!(messages[2], json!({"role": "assistant", "content": "first"}));
    assert_eq!(messages[3], json!({"role": "user", "content": "again"}));
    assert!(!requests[2].to_string().contains(TRIM_NOTE), "the next request is untrimmed");
}

#[test]
fn below_threshold_does_not_start_a_summarizer() {
    let text = "short chat";
    let estimate = first_estimate(text);
    let limit = limit_for_budget(estimate * 2, 100);
    let h = CompactionHarness::new(
        vec![Script::json(with_usage(text_reply("fine"), u64::from(estimate)))],
        vec![SummaryReply::Text("SUMMARY")],
        false,
        Some(limit),
        true,
    );
    let events = h.turn(&FakeTools::default(), text, |_| {});
    h.join_jobs();
    assert!(compaction_events(&events).is_empty());
    assert!(h.provider.summary_requests().is_empty());
    assert_eq!(stored(&h.conv.history()), vec![
        json!({"role": "user", "content": text}),
        json!({"role": "assistant", "content": "fine"}),
    ]);
}

#[test]
fn auto_off_trims_the_wire_copy_and_leaves_stored_history_alone() {
    let text = "h".repeat(400);
    let estimate = first_estimate(&text);
    let limit = limit_for_budget(estimate + 10, 100);
    assert!(estimate >= threshold_usage(limit, 100), "auto on would have triggered on this usage");
    let h = CompactionHarness::new(
        vec![Script::json(with_usage(text_reply("first"), u64::from(estimate))), Script::json(text_reply("second"))],
        vec![SummaryReply::Text("SUMMARY")],
        false,
        Some(limit),
        false,
    );
    h.turn(&FakeTools::default(), &text, |_| {});
    let events = h.turn(&FakeTools::default(), "again", |_| {});
    h.join_jobs();
    assert!(compaction_events(&events).is_empty());
    assert!(h.provider.summary_requests().is_empty());
    let requests = h.provider.agent_requests();
    assert_eq!(requests.len(), 2);
    assert!(usages(&events)[0].trimmed, "the second request was trimmed");
    assert!(requests[1].to_string().contains(TRIM_NOTE));
    assert_eq!(stored(&h.conv.history())[0]["content"], text, "trimming is wire-only");
    assert_eq!(stored(&h.conv.history()).len(), 4);
}

#[test]
fn mid_turn_tool_reply_compacts_and_uses_the_seed_at_the_next_step() {
    let warm = "w".repeat(400);
    let text = "run a tool";
    let estimate = first_estimate(text);
    let limit = limit_for_budget(estimate * 11 / 10, 100);
    let usage = threshold_usage(limit, 100);
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(tool_reply(&[("c1", "get_cwd", "{}")]), u64::from(usage))),
            Script::json(text_reply("done")),
        ],
        vec![SummaryReply::Text("SUMMARY")],
        true,
        Some(limit),
        true,
    );
    let tools_gate = SummaryGate::new();
    let tools = FakeTools { gate: Some(tools_gate.clone()), ..FakeTools::default() };
    h.turn(&tools, &warm, |_| {});
    h.turn(&tools, text, |ev| {
        if matches!(ev, AgentEvent::Compaction { phase: "running", .. }) {
            h.provider.release();
            release_when_settled(&h, tools_gate.clone());
        }
    });
    h.join_jobs();
    assert_eq!(compaction_phases(&h.events()), ["running", "done"]);
    assert_eq!(h.provider.summary_requests().len(), 1);
    let requests = h.provider.agent_requests();
    assert_eq!(requests.len(), 3);
    let messages = requests[2]["messages"].as_array().unwrap();
    assert_eq!(messages[1], json!({"role": "user", "content": side::compact_seed("SUMMARY")}));
    assert_eq!(messages[2]["tool_calls"][0]["id"], "c1");
    assert_eq!(messages[3]["role"], "tool");
    assert!(!requests[2].to_string().contains(TRIM_NOTE), "the step after apply is untrimmed");
    assert_paired(&stored(&h.conv.history()));
    assert_eq!(stored(&h.conv.history())[0]["content"], side::compact_seed("SUMMARY"));
}

#[test]
fn blocked_wait_releases_the_gate_and_the_next_request_uses_the_seed() {
    let warm = "w".repeat(400);
    let text = "do a tool step then more";
    let e2 = estimate_of(&[
        json!({"role": "system", "content": prompt::system_prompt()}),
        json!({"role": "user", "content": warm}),
        json!({"role": "assistant", "content": "warmup"}),
        json!({"role": "user", "content": text}),
    ]);
    let limit = limit_for_budget(e2 + 5, 100);
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(tool_reply(&[("c1", "get_cwd", "{}")]), u64::from(e2))),
            Script::json(text_reply("done")),
        ],
        vec![SummaryReply::Text("SUMMARY")],
        true,
        Some(limit),
        true,
    );
    let warm_events = h.turn(&FakeTools::default(), &warm, |_| {});
    assert!(!usages(&warm_events)[0].trimmed, "the warm-up turn fits untrimmed");
    let seen_requests_at_wait = Arc::new(Mutex::new(None));
    let seen = seen_requests_at_wait.clone();
    let events = h.turn(&FakeTools::default(), text, |ev| {
        if matches!(ev, AgentEvent::Compaction { phase: "waiting", .. }) {
            *seen.lock().unwrap() = Some(h.provider.agent_requests().len());
            h.provider.release();
        }
    });
    h.provider.release();
    h.join_jobs();
    assert_eq!(*seen_requests_at_wait.lock().unwrap(), Some(2), "no next agent request before the gate opens");
    assert_eq!(compaction_phases(&events), ["running", "waiting", "done"]);
    let requests = h.provider.agent_requests();
    assert_eq!(requests.len(), 3);
    assert!(!requests[2].to_string().contains(TRIM_NOTE), "the request after waiting is untrimmed");
    assert_eq!(requests[2]["messages"][1]["content"], side::compact_seed("SUMMARY"));
    assert_paired(&stored(&h.conv.history()));
}

#[test]
fn blocked_wait_failure_emits_one_message_and_ends_the_turn() {
    let warm = "w".repeat(400);
    let text = "tool step then wait";
    let e2 = estimate_of(&[
        json!({"role": "system", "content": prompt::system_prompt()}),
        json!({"role": "user", "content": warm}),
        json!({"role": "assistant", "content": "warmup"}),
        json!({"role": "user", "content": text}),
    ]);
    let limit = limit_for_budget(e2 + 5, 100);
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(tool_reply(&[("c1", "get_cwd", "{}")]), u64::from(e2))),
        ],
        vec![SummaryReply::Error("503 Service Unavailable", json!({"error": "down"}))],
        true,
        Some(limit),
        true,
    );
    h.turn(&FakeTools::default(), &warm, |_| {});
    let events = h.turn(&FakeTools::default(), text, |ev| {
        if matches!(ev, AgentEvent::Compaction { phase: "waiting", .. }) {
            h.provider.release();
        }
    });
    h.provider.release();
    h.join_jobs();
    assert_eq!(h.provider.agent_requests().len(), 2, "no more model calls after the failure");
    let failures: Vec<String> = compaction_events(&events).into_iter()
        .filter_map(|(phase, msg)| (phase == "failed").then_some(msg).flatten()).collect();
    assert_eq!(failures.len(), 1, "one failure event");
    assert!(failures[0].starts_with("Automatic compaction failed: "), "{failures:?}");
    assert!(failures[0].ends_with("retry compaction."), "{failures:?}");
    assert!(texts(&events).is_empty(), "the failure event is the only user-facing message");
}

#[test]
fn failure_while_not_blocked_stops_at_the_next_loop_top() {
    let warm = "w".repeat(400);
    let text = "tool step then stop";
    let estimate = first_estimate(&warm);
    let limit = limit_for_budget(estimate * 11 / 10, 100);
    let usage = threshold_usage(limit, 100);
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(tool_reply(&[("c1", "get_cwd", "{}")]), u64::from(usage))),
        ],
        vec![SummaryReply::Error("500 Internal Server Error", json!({"error": "boom"}))],
        true,
        Some(limit),
        true,
    );
    let tools_gate = SummaryGate::new();
    let tools = FakeTools { gate: Some(tools_gate.clone()), ..FakeTools::default() };
    h.turn(&tools, &warm, |_| {});
    h.turn(&tools, text, |ev| {
        if matches!(ev, AgentEvent::Compaction { phase: "running", .. }) {
            h.provider.release();
            release_when_settled(&h, tools_gate.clone());
        }
    });
    h.join_jobs();
    assert_eq!(h.provider.agent_requests().len(), 2);
    let events = h.events();
    assert_eq!(compaction_events(&events).len(), 2);
    assert_eq!(compaction_events(&events)[0].0, "running");
    assert_eq!(compaction_events(&events)[1].0, "failed");
    assert!(texts(&events).is_empty(), "no duplicate failure text: {:?}", texts(&events));
}

#[test]
fn after_failure_the_next_turn_trims_and_sends_without_retrying_the_summarizer() {
    let warm = "w".repeat(400);
    let text = "tool step then stop";
    let usage = estimate_of(&[
        json!({"role": "system", "content": prompt::system_prompt()}),
        json!({"role": "user", "content": warm}),
        json!({"role": "assistant", "content": "warmup"}),
        json!({"role": "user", "content": text}),
    ]);
    let limit = limit_for_budget(usage + 5, 100);
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(tool_reply(&[("c1", "get_cwd", "{}")]), u64::from(usage))),
            Script::json(text_reply("ok")),
        ],
        vec![SummaryReply::Error("500 Internal Server Error", json!({"error": "boom"}))],
        true,
        Some(limit),
        true,
    );
    let tools_gate = SummaryGate::new();
    let tools = FakeTools { gate: Some(tools_gate.clone()), ..FakeTools::default() };
    h.turn(&tools, &warm, |_| {});
    h.turn(&tools, text, |ev| {
        if matches!(ev, AgentEvent::Compaction { phase: "running", .. }) {
            h.provider.release();
            release_when_settled(&h, tools_gate.clone());
        }
    });
    h.join_jobs();
    assert_eq!(h.conv.compaction().phase(), Phase::Failed);
    let events = h.turn(&FakeTools::default(), "again", |_| {});
    h.join_jobs();
    assert_eq!(h.provider.summary_requests().len(), 1, "still latched: no new summary call");
    assert_eq!(h.provider.agent_requests().len(), 3, "the next turn trims and sends");
    assert!(usages(&events)[0].trimmed);
    assert_eq!(texts(&events), ["ok"]);
    assert!(compaction_events(&events).is_empty(), "no second failure notice");
    assert_eq!(h.conv.compaction().phase(), Phase::Failed);
}

#[test]
fn retry_clears_failed_and_applies_on_success_but_is_refused_while_running() {
    let warm = "w".repeat(400);
    let text = "tool step then stop";
    let estimate = first_estimate(&warm);
    let limit = limit_for_budget(estimate * 11 / 10, 100);
    let usage = threshold_usage(limit, 100);
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(tool_reply(&[("c1", "get_cwd", "{}")]), u64::from(usage))),
            Script::json(text_reply("ok")),
        ],
        vec![
            SummaryReply::Error("500 Internal Server Error", json!({"error": "boom"})),
            SummaryReply::Text("RETRIED SUMMARY"),
        ],
        true,
        Some(limit),
        true,
    );
    let tools_gate = SummaryGate::new();
    let tools = FakeTools { gate: Some(tools_gate.clone()), ..FakeTools::default() };
    h.turn(&tools, &warm, |_| {});
    h.turn(&tools, text, |ev| {
        if matches!(ev, AgentEvent::Compaction { phase: "running", .. }) {
            h.provider.release();
            release_when_settled(&h, tools_gate.clone());
        }
    });
    h.join_jobs();
    assert_eq!(h.conv.compaction().phase(), Phase::Failed);
    assert_eq!(h.provider.summary_requests().len(), 1);

    // Hold the next summary, so a retry while Running is refused.
    h.provider.hold(true);
    h.retry().unwrap();
    h.provider.summary_requests.wait_for(2);
    assert_eq!(h.conv.compaction().phase(), Phase::Running);
    assert_eq!(h.retry().unwrap_err(), "A compaction is already running");
    h.provider.release();
    h.join_jobs();
    assert_eq!(h.provider.summary_requests().len(), 2);
    assert_eq!(compaction_events(&h.events()).last(), Some(&("done", None)));
    assert_eq!(stored(&h.conv.history())[0]["content"], side::compact_seed("RETRIED SUMMARY"));

    let events = h.turn(&FakeTools::default(), "continue", |_| {});
    assert_eq!(texts(&events), ["ok"]);
    assert_eq!(h.provider.agent_requests()[2]["messages"][1]["content"], side::compact_seed("RETRIED SUMMARY"));
}

#[test]
fn cancel_while_waiting_ends_the_turn_and_the_job_applies_later() {
    let warm = "w".repeat(400);
    let text = "tool step then cancel";
    let usage = estimate_of(&[
        json!({"role": "system", "content": prompt::system_prompt()}),
        json!({"role": "user", "content": warm}),
        json!({"role": "assistant", "content": "warmup"}),
        json!({"role": "user", "content": text}),
    ]);
    let limit = limit_for_budget(usage + 5, 100);
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(tool_reply(&[("c1", "get_cwd", "{}")]), u64::from(usage))),
        ],
        vec![SummaryReply::Text("SUMMARY")],
        true,
        Some(limit),
        true,
    );
    h.turn(&FakeTools::default(), &warm, |_| {});
    let events = h.turn(&FakeTools::default(), text, |ev| {
        if matches!(ev, AgentEvent::Compaction { phase: "waiting", .. }) {
            h.cancel.cancel();
        }
    });
    assert_eq!(compaction_phases(&events), ["running", "waiting", "running"]);
    h.provider.release();
    assert_eq!(h.provider.agent_requests().len(), 2);
    h.job_cancels.wait_for(1);
    assert!(!h.job_cancels.snapshot()[0].is_cancelled(), "the job has its own cancel token");
    h.provider.release();
    h.join_jobs();
    assert_eq!(compaction_phases(&h.events()), ["running", "waiting", "running", "done"]);
    assert_eq!(stored(&h.conv.history())[0]["content"], side::compact_seed("SUMMARY"));
}

#[test]
fn reset_restore_and_adopt_discard_a_running_job() {
    let warm = "w".repeat(400);
    let text = "work to discard";
    let estimate = first_estimate(&warm);
    let limit = limit_for_budget(estimate * 11 / 10, 100);
    let usage = threshold_usage(limit, 100);
    for operation in ["reset", "restore", "adopt"] {
        let h = CompactionHarness::new(
            vec![
                Script::json(text_reply("warmup")),
                Script::json(with_usage(text_reply("first"), u64::from(usage))),
            ],
            vec![SummaryReply::Text("SUMMARY")],
            true,
            Some(limit),
            true,
        );
        h.turn(&FakeTools::default(), &warm, |_| {});
        let events = h.turn(&FakeTools::default(), text, |_| {});
        assert_eq!(compaction_phases(&events), ["running"]);
        h.job_cancels.wait_for(1);
        match operation {
            "reset" => h.conv.reset().unwrap(),
            "restore" => h.conv.restore(
                "ses_00000000000000000000000000000042".into(),
                History::from_messages(vec![json!({"role": "user", "content": "loaded"})]),
                Vec::new(),
                false,
            ),
            "adopt" => h.conv.adopt(
                "ses_00000000000000000000000000000043".into(),
                History::from_messages(vec![json!({"role": "user", "content": "adopted"})]),
                Vec::new(),
            ),
            _ => unreachable!(),
        }
        assert!(h.job_cancels.snapshot()[0].is_cancelled(), "the job token was aborted");
        h.provider.release();
        h.join_jobs();
        assert_eq!(h.conv.compaction().phase(), Phase::Idle, "{operation}");
        assert_eq!(compaction_events(&h.events()), [("running", None)], "{operation}: no apply or failure event");
        let expected = match operation {
            "reset" => Vec::new(),
            "restore" => vec![json!({"role": "user", "content": "loaded"})],
            _ => vec![json!({"role": "user", "content": "adopted"})],
        };
        assert_eq!(stored(&h.conv.history()), expected, "{operation}");
    }
}

#[test]
fn fit_time_idle_trigger_uses_turn_start_and_lets_the_step_run_trimmed() {
    let first = "a".repeat(4_000);
    let second = "z".repeat(8_000);
    let budget = 8_000;
    let limit = limit_for_budget(budget, 100);
    let h = CompactionHarness::new(
        vec![Script::json(text_reply("first")), Script::json(text_reply("second"))],
        vec![SummaryReply::Text("SUMMARY")],
        false,
        Some(limit),
        true,
    );
    let first_events = h.turn(&FakeTools::default(), &first, |_| {});
    assert!(!usages(&first_events)[0].trimmed, "the first request fits untrimmed");
    assert!(h.provider.summary_requests().is_empty());
    let events = h.turn(&FakeTools::default(), &second, |_| {});
    h.join_jobs();
    assert_eq!(compaction_phases(&h.events()), ["running", "done"]);
    assert_eq!(h.provider.summary_requests().len(), 1);
    assert_eq!(texts(&events), ["second"], "the trimmed step proceeds");
    assert!(usages(&events)[0].trimmed, "the step itself was trimmed");
    let requests = h.provider.agent_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].to_string().contains(TRIM_NOTE));
    let seed = side::compact_seed("SUMMARY");
    assert_eq!(stored(&h.conv.history())[0]["content"], seed);
    assert_eq!(stored(&h.conv.history())[1]["content"], second);
    assert_eq!(stored(&h.conv.history())[2]["content"], "second");
}

#[test]
fn a_trimmed_request_below_threshold_still_triggers_compaction() {
    let warm = "w".repeat(400);
    let text = "long enough to trim";
    let estimate = first_estimate(&warm);
    let limit = limit_for_budget(estimate + 5, 100);
    let usage = estimate / 2;
    assert!(!compaction::over_threshold(usage, Some(limit), 100), "below the threshold");
    let h = CompactionHarness::new(
        vec![
            Script::json(text_reply("warmup")),
            Script::json(with_usage(tool_reply(&[("c1", "get_cwd", "{}")]), u64::from(usage))),
            Script::json(text_reply("done")),
        ],
        vec![SummaryReply::Text("SUMMARY")],
        true,
        Some(limit),
        true,
    );
    h.turn(&FakeTools::default(), &warm, |_| {});
    let events = h.turn(&FakeTools::default(), text, |_| {});
    assert_eq!(compaction_phases(&events), ["running"], "the trimmed request triggered it");
    assert!(usages(&events)[0].trimmed);
    h.provider.summary_requests.wait_for(1);
    h.provider.release();
    h.join_jobs();
    assert_eq!(compaction_phases(&h.events()), ["running", "done"]);
    assert_eq!(stored(&h.conv.history())[0]["content"], side::compact_seed("SUMMARY"));
}

#[test]
fn without_a_known_limit_compaction_never_triggers() {
    let h = CompactionHarness::new(
        vec![Script::json(with_usage(text_reply("answer"), 100_000))],
        vec![],
        false,
        None,
        true,
    );
    let events = h.turn(&FakeTools::default(), "hello", |_| {});
    h.join_jobs();
    assert!(compaction_events(&events).is_empty());
    assert!(h.provider.summary_requests().is_empty());
    assert_eq!(stored(&h.conv.history()), vec![
        json!({"role": "user", "content": "hello"}),
        json!({"role": "assistant", "content": "answer"}),
    ]);
}

/// A non-streamed reply with no text, no reasoning and no tool calls.
fn empty_reply() -> Value {
    json!({"choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": null}}]})
}

#[test]
fn an_empty_reply_is_retried_once_and_a_good_reply_is_used() {
    let provider = serve(vec![Script::json(empty_reply()), Script::json(text_reply("good"))]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "hello");

    assert_eq!(provider.requests().len(), 2, "the empty reply was retried once");
    assert_eq!(texts(&events), ["good"], "no empty-reply notice when the retry answers");
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
    assert_eq!(stored(&conv.history()), vec![
        json!({"role": "user", "content": "hello"}),
        json!({"role": "assistant", "content": "good"}),
    ], "only the good reply is stored");
}

#[test]
fn two_empty_replies_emit_the_notice_and_end_the_turn() {
    let provider = serve(vec![Script::json(empty_reply()), Script::json(empty_reply())]);
    let conv = Conversation::new().unwrap();
    let mut agent = agent_for(&settings(&provider.url, false), &conv, Arc::new(TurnCancel::new()));
    let events = turn(&mut agent, &FakeTools::default(), &no_gate(), "hello");

    assert_eq!(provider.requests().len(), 2, "only one empty retry per model call");
    assert!(texts(&events).is_empty(), "the empty-reply notice is not an assistant text item");
    assert_eq!(
        events.iter().filter_map(|e| match e {
            AgentEvent::Notice { text } => Some(text.as_str()),
            _ => None,
        }).collect::<Vec<_>>(),
        ["The model returned an empty reply."],
        "the notice is a muted notice event",
    );
    assert!(matches!(events.last(), Some(AgentEvent::Done)));
    assert_eq!(stored(&conv.history()), vec![
        json!({"role": "user", "content": "hello"}),
        json!({"role": "assistant", "content": null}),
    ], "the second empty reply is stored as before");
}

#[test]
fn model_memos_are_keyed_by_endpoint_and_model() {
    let conv = Conversation::new().unwrap();
    let dir = StoreDir::new("endpoint-key");
    let store = dir.store();

    // no_vision learned on one endpoint does not apply to the same model on another endpoint.
    let first = serve(vec![refused_images(), Script::json(text_reply("text only"))]);
    let mut a = agent_for(&settings(&first.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    turn_message(&mut a, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "look", 1));
    assert!(conv.no_vision().lock().unwrap().contains(&model_key(&first.url, MODEL)));
    let second = serve(vec![Script::json(text_reply("vision"))]);
    let mut b = agent_for(&settings(&second.url, false), &conv, Arc::new(TurnCancel::new())).with_attachments(store.clone());
    let events = turn_message(&mut b, &FakeTools::default(), &no_gate(), &image_message(&store, &conv, "look", 2));
    assert!(carries_image(&second.requests()[0]), "another endpoint still gets the image");
    assert_eq!(texts(&events), ["vision"], "no no-vision notice from the other endpoint");

    // learned_limits on one endpoint do not trim the same model on another endpoint.
    let overflow = serve(vec![
        overflow_400("This model's maximum context length is 32768 tokens."),
        Script::json(text_reply("ok")),
    ]);
    conv.restore(conv.id(), long_history(12), Vec::new(), false);
    let s1 = LlmSettings { context_limit: Some(1_000_000), max_tokens: Some(512), ..settings(&overflow.url, false) };
    turn(&mut agent_for(&s1, &conv, Arc::new(TurnCancel::new())).with_limits(
        LimitsSettings { max_model_calls: 2, model_calls_unlimited: false, ..LimitsSettings::default() }
    ), &FakeTools::default(), &auto_gate(), "now");
    assert!(conv.learned_limits().lock().unwrap().contains_key(&model_key(&overflow.url, MODEL)));

    let other = serve(vec![Script::json(text_reply("fine"))]);
    let s2 = LlmSettings { context_limit: Some(1_000_000), max_tokens: Some(512), ..settings(&other.url, false) };
    turn(&mut agent_for(&s2, &conv, Arc::new(TurnCancel::new())), &FakeTools::default(), &auto_gate(), "again");
    assert!(!last_body(&other)["messages"][0]["content"].as_str().unwrap().contains(TRIM_NOTE),
        "the other endpoint has no learned limit");
}
