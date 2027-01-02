// Wire types. These mirror the serde shapes in src-tauri/src/core (observer.rs, record.rs, agent.rs, lib.rs).
// Field names are snake_case because that is what Rust sends.

export type InputState =
  | 'booting'
  | 'prompt'
  | 'submitted'
  | 'running'
  | 'continuation'
  | 'unresponsive'
  | 'alt'
  | 'raw'
  | 'exited';

export type IntegrationStatus = 'booting' | 'live' | 'raw';
export type ObserverStatus = 'ok' | 'desynced';

export interface Cwd {
  host: string;
  path: string;
}

/**
 * What the command line says is running in the foreground (core/foreground.rs). A hint, guessed from the words: `other` is
 * an ordinary program. The others (ssh, a nested shell, su, a container exec, a multiplexer) have no shell integration, so
 * the agent cannot run commands in them.
 */
export type ForegroundKind = 'ssh' | 'shell' | 'su' | 'container_exec' | 'multiplexer' | 'other';

export interface Foreground {
  kind: ForegroundKind;
  command: string;
}

export type Source =
  | { kind: 'user' }
  | { kind: 'agent'; call_id: string }
  | { kind: 'term_reply' }
  | { kind: 'unknown' };

export type RecordStatus = 'complete' | 'incomplete' | 'approximate';

export interface RecordSummary {
  id: number;
  command: string;
  source: Source;
  exit_code: number | null;
  status: RecordStatus;
  used_alt_screen: boolean;
  output_bytes: number;
}

/** Why a nested shell could not be integrated (core/observer.rs InjectRefusal). */
export type InjectRefusal = 'not_running' | 'alt_screen' | 'no_shell_program' | 'too_deep' | 'busy';

/** What `integrate_shell` reports (core/session.rs IntegrateOutcome). */
export type IntegrateOutcome =
  | { outcome: 'integrated'; key: number; label: string; sh: string; user: string | null; host: string | null }
  | { outcome: 'unsupported_shell' }
  | { outcome: 'timeout' }
  | { outcome: 'failed'; hint: string }
  | { outcome: 'refused'; reason: InjectRefusal };

/** Approve-all as the shell on top sees it (`auto_approve_state`). `suspended` means it is on in another shell level. */
export interface AutoApproveState {
  auto: boolean;
  suspended: boolean;
}

/** One shell level (core/observer.rs). `key` 0 is the local shell. Nested levels are integrated shells inside another program. */
export interface LevelInfo {
  key: number;
  kind: 'local' | 'remote';
  label: string;
  sh: string | null;
  host: string | null;
  user: string | null;
  state: InputState;
}

export type SessionEvent =
  /** `foreground` is left out when there is no hint: not Running, or a blank command. An ordinary command is kind `other`. */
  | { type: 'state'; state: InputState; foreground?: Foreground }
  | { type: 'integration'; status: IntegrationStatus }
  | { type: 'observer'; status: ObserverStatus }
  | { type: 'cwd'; cwd: Cwd | null }
  | { type: 'record_started'; id: number; command: string; source: Source }
  | { type: 'record_finished'; record: RecordSummary }
  /** The shell levels changed. `nonces` are every accepted nonce, for checking OSC events. */
  | { type: 'levels'; levels: LevelInfo[]; nonces: string[] };

/**
 * How a tool call was allowed or stopped. read: a read tool, no approval. manual: the user approved. auto: auto-approve
 * skipped the card. denied: not approved (denied, cancelled or timed out). refused: refused before it ran, without asking.
 * unavailable: no tool of that name is offered in this turn, so nothing ran and nobody was asked.
 */
export type ToolDecision = 'read' | 'manual' | 'auto' | 'denied' | 'refused' | 'unavailable';

/**
 * Why a call asked or ran without asking (core/approval). Wire codes, as sent in `reason`. "approve_all", "rule", "interrupt"
 * and "latched" are the reasons a call ran without asking; the others say why it asked.
 */
export type ApprovalReasonCode =
  | 'approve_all'
  | 'rule'
  | 'interrupt'
  | 'latched'
  | 'manual_mode'
  | 'send_keys'
  | 'unintegrated_shell'
  | 'gate_chars'
  | 'gate_path'
  | 'gate_denylist'
  | 'deny_rule'
  | 'no_rule'
  | 'auto_cap'
  | 'nested_level'
  | 'approve_all_suspended'
  | 'external_tool'
  | 'fs_write'
  | 'skill_read';

export type AgentEvent =
  | { type: 'text'; text: string }
  /** Streamed assistant text. `text` events still carry whole messages. */
  | { type: 'text_delta'; text: string }
  /** Streamed reasoning text of the model. Shown live, and stored (redacted) with the reply for the transcript only; never sent back. */
  | { type: 'reasoning_delta'; text: string }
  /** The model is working on a reply (true) or has produced its first output (false). */
  | { type: 'thinking'; active: boolean }
  | { type: 'tool_call'; call_id: string; name: string; args: unknown }
  /** `reason` is absent for read tools, `todo_write` and calls refused before the policy. */
  | { type: 'tool_result'; call_id: string; name: string; ok: boolean; decision: ToolDecision; reason?: ApprovalReasonCode; result: unknown }
  /**
   * `reason` is why the call asks. `level` (0 is the local shell) and `location` (a nested shell's label) are always sent by the
   * backend, optional here for existing fixtures. `display` is the decoded input of a send_keys card (`echo hi⏎`), or for an
   * external tool (reason external_tool) its `server: tool`. Absent for the other cards.
   * `terminal` is the id of the terminal the call runs in, always sent when the call has one (even in a single-terminal chat).
   */
  | { type: 'approval_request'; call_id: string; name: string; text: string; display?: string; reason?: ApprovalReasonCode; level?: number; location?: string; terminal?: string }
  /**
   * The agent is executing an approved shell call (true) and has finished it (false). `terminal` names the terminal it holds;
   * the backend sends it only when the chat has two or more terminals.
   */
  | { type: 'agent_control'; active: boolean; terminal?: string }
  /**
   * A request to integrate the shell (the request_integration tool). `asking`: the user is asked. `running`: the handshake
   * runs (`label` names the shell). `done`: it ended with `outcome`, or with `declined` when the user did not agree.
   */
  | { type: 'integration_request'; call_id: string; phase: 'asking' | 'running' | 'done'; label?: string; outcome?: AgentIntegrationOutcome }
  /** The conversation's todo list was replaced by a successful todo_write. `items` is the whole list. */
  | { type: 'todo_update'; items: TodoItem[] }
  /**
   * The agent asks the user clarification questions (the `ask_user` tool, src-tauri/src/core/chat/questions.rs).
   * `call_id` is the waiting call, answered by the `answer_questions` command. The questions carry the ids the
   * backend assigned (`q1` and up).
   */
  | { type: 'question_request'; call_id: string; questions: QuestionSpec[] }
  /** The context usage of a model request: sent before the request, and again with the provider's count once a reply reports it. */
  | ({ type: 'context_usage' } & ContextUsage)
  /**
   * Automatic context compaction of the chat's older history. `running`: a summary job started; `waiting`: a step blocked
   * on it rather than pruning; `done`: its summary replaced the older prefix; `failed`: `message` explains why.
   */
  | { type: 'compaction'; phase: 'running' | 'waiting' | 'done' | 'failed'; message?: string }
  /** A quiet note for the transcript (the project instructions in use). Shown muted, never stored in history. */
  | { type: 'notice'; text: string }
  /** The model call on screen was discarded: a command finished before its reply was acted on. The call is made again. */
  | { type: 'reply_discarded' }
  /**
   * Steered messages went into the running turn at its next step (after the running tool call). `ids` are the frontend ids
   * taken, `text` their joined text, `attachments` their transcript view (the UserAttachment shape: no document text).
   */
  | { type: 'steer_injected'; ids: number[]; text: string; attachments: SteerAttachmentView[] }
  /** Steered messages that did not reach the turn (the turn ended or was cancelled) are given back; they are queued again. */
  | { type: 'steer_returned'; ids: number[] }
  | { type: 'done' };

/** A steered message's attachment as the transcript shows it (src-tauri/src/core/chat/attachments.rs, transcript_view). */
export interface SteerAttachmentView {
  kind: 'image' | 'file';
  name: string;
  bytes: number;
  thumb?: string;
  sha256?: string;
  mime?: string;
}

/** The context usage of one model request (core/chat/context). `used` is the estimate, or the provider's count once `calibrated`. */
export interface ContextUsage {
  /** The model's context limit in tokens, or null when it is not known. */
  limit: number | null;
  used: number;
  reserved_output: number;
  /** True when older content was left out of the request. Always false for now. */
  trimmed: boolean;
  calibrated: boolean;
  categories: { id: string; tokens: number }[];
  /** Prompt tokens the provider served from its cache, a part of `used`. Null or absent when not reported (and in older saves). */
  cached_tokens?: number | null;
}

/** What an agent's integration request ended with: the handshake's outcome, or `declined` (no integration, no handshake). */
export type AgentIntegrationOutcome = IntegrateOutcome | { outcome: 'declined' };

export type WireEvent = SessionEvent | AgentEvent;

export interface StartResult {
  spawned: boolean;
  nonce: string;
}

/** A terminal as `list_tabs` gives it. `owner` is the chat it belongs to, or null when no chat sees it. */
export interface TabInfo {
  id: string;
  owner: string | null;
  state: InputState;
  nonce: string;
  title: string | null;
}

/** A chat as `list_chats` gives it. `tabs` are the ids of its terminals, oldest first. */
export interface ChatInfo {
  id: string;
  conversation_id: string;
  busy: boolean;
  tabs: string[];
  /** A compaction running or failed and needing attention, per chat. Omitted or null when idle. */
  compaction?: { phase: 'running' | 'failed'; message?: string } | null;
}

export interface SessionStats {
  forged_events: number;
  /** Tagged events from popped shell levels. Optional so an older status payload still type-checks. */
  stale_events?: number;
  overflow_events: number;
  dropped_bytes: number;
}

/**
 * Whether the LLM agent is configured, and its model. `provider` is the saved provider's name, or absent or null when
 * the model comes from the dev environment variables. Never the key or the URL.
 */
export interface LlmStatus {
  enabled: boolean;
  model: string | null;
  provider?: string | null;
  /** The default model's variant, or null when the base model runs. Absent or null for the dev environment settings. */
  variant?: string | null;
}

export interface Status {
  state: InputState;
  /** The foreground hint while a command runs. Left out otherwise. */
  foreground?: Foreground;
  /** The nested shell levels, outermost first. The local shell is not listed. */
  levels: LevelInfo[];
  /** How many shell levels there are, the local one included. 1 means no nested shell. */
  depth: number;
  /** Every accepted OSC nonce (the local shell's and the live levels'). Checked against the events. */
  nonces: string[];
  integration: IntegrationStatus;
  observer: ObserverStatus;
  cwd: Cwd | null;
  stats: SessionStats;
  auto_approve: boolean;
  /** Approve-all is on but was switched on in another shell level, so it does not apply to the shell on top. */
  auto_approve_suspended: boolean;
  agent_busy: boolean;
  agent_control: boolean;
  llm: LlmStatus;
  /** The live conversation's id. */
  conversation_id: string;
  /** The state of settings.json. Null when the app folders could not be found. */
  settings_state: SettingsStateView | null;
}

/** The project a conversation belongs to: fixed when it is first saved. `label` is what the UI shows. */
export interface Workspace {
  host: string;
  root: string;
  label: string;
}

/** A saved conversation's metadata, as the history list shows it. Times are Unix seconds. */
export interface ConversationMeta {
  id: string;
  title: string;
  created_at: number;
  updated_at: number;
  /** User and assistant messages only. */
  message_count: number;
  workspace: Workspace;
  model: string | null;
}

/** A chat-completions message as stored (role, content, tool_calls, tool_call_id). */
export type ChatMessage = Record<string, unknown>;

/** One item of the conversation's todo list. Position-based: the list is replaced as a whole. */
export type TodoStatus = 'pending' | 'in_progress' | 'completed';

export interface TodoItem {
  content: string;
  status: TodoStatus;
}

/** One option of an `ask_user` question, as the model sent it and the card shows it. Free text ("Other") is always available and is not an option. */
export interface QuestionOption {
  label: string;
  description: string;
  recommended: boolean;
}

/** One clarification question. `id` is assigned by the backend in order (`q1` and up). */
export interface QuestionSpec {
  id: string;
  question: string;
  header: string;
  options: QuestionOption[];
  multiple: boolean;
}

/** The UI's answer to one question: the chosen option indices, free text, or skipped. An empty `other` counts as absent. */
export interface QuestionAnswerInput {
  question_id: string;
  selected: number[];
  other?: string;
  skipped: boolean;
}

/** How a question settled: answered by the user, skipped by the user, or unsettled (timed out, cancelled). */
export type QuestionStatus = 'answered' | 'skipped' | 'timed_out' | 'cancelled';

/** One entry of an `ask_user` result: the settled answer to one question. `selected` holds labels, and is left out when empty; `other` when absent. */
export interface QuestionAnswer {
  question_id: string;
  question: string;
  header: string;
  status: QuestionStatus;
  selected?: string[];
  other?: string;
}

/** The model-facing result of answered questions, stored in history as compact JSON. */
export interface QuestionResult {
  answers: QuestionAnswer[];
}

/** A saved conversation opened as the live one. `messages` are the repaired messages, as the backend now holds them. */
export interface LoadedConversation {
  id: string;
  title: string;
  messages: ChatMessage[];
  /** The repaired todo list. Absent or empty when the conversation had none. */
  todos?: TodoItem[];
  /** The context usage the conversation ended with, or null when none was saved (see ContextUsage). */
  context: ContextUsage | null;
}

/** What a saved-conversation delete reports: the ids of the chats whose live conversation was reset to a new one. */
export interface DeleteResult {
  reset_chats: string[];
}

export type Dock = 'left' | 'right';
export type HistoryGroupBy = 'date' | 'workspace';
export type QueueMode = 'all' | 'one';
/** How reasoning blocks show: always collapsed, open while the model thinks then collapsed (auto), or always expanded. */
export type ThinkingMode = 'collapsed' | 'auto' | 'expanded';

export interface PanelSizes {
  left: number | null;
  right: number | null;
}

export interface PanelState {
  dock: Dock;
  sizes: PanelSizes;
  open: boolean;
}

/** The UI state file (`ui-state.json`). Each field is null when it has no value yet. */
export interface UiState {
  version: number;
  panel: PanelState | null;
  font_size: number | null;
  last_conversation_id: string | null;
  history_group_by: HistoryGroupBy | null;
  /** How messages queued while the agent works are sent. Null when the file has no value (all together). */
  queue_mode: QueueMode | null;
  /** How reasoning blocks show. Null when the file has no valid value (auto then applies). */
  thinking_mode: ThinkingMode | null;
  /** Hides the terminal's command separators and agent labels. Always a boolean: true when the file has no value. */
  hide_marks: boolean;
  /** Suggests follow-up prompts after each reply (one extra model call per reply). Always a boolean: true when the file has no value. */
  suggest_prompts: boolean;
  /** Shows a system notification when the agent is done or asks something while Watt is in the background. Always a boolean: true when the file has no value. */
  notifications: boolean;
  /** Enables the layout inspector (the right-click menu's "Open layout inspector" item). Always a boolean: false when the file has no value. */
  devtools: boolean;
  /** A new terminal joins the current chat at once. Always a boolean: false when the file has no value. */
  new_tabs_visible_to_agent: boolean;
}

/** A change to the UI state. An absent field is left alone, `null` clears it, a value sets it. */
export interface UiStatePatch {
  panel?: PanelState | null;
  font_size?: number | null;
  last_conversation_id?: string | null;
  history_group_by?: HistoryGroupBy | null;
  queue_mode?: QueueMode | null;
  thinking_mode?: ThinkingMode | null;
  /** A boolean cannot be cleared: the backend ignores `null`, like an absent field. */
  hide_marks?: boolean;
  /** As `hide_marks`: a boolean, so `null` is ignored too. */
  suggest_prompts?: boolean;
  /** As `hide_marks`: a boolean, so `null` is ignored too. */
  notifications?: boolean;
  /** As `hide_marks`: a boolean, so `null` is ignored too. */
  devtools?: boolean;
  /** As `hide_marks`: a boolean, so `null` is ignored too. */
  new_tabs_visible_to_agent?: boolean;
}

// AI provider settings (src-tauri/src/core/settings). Secrets are never in these types: they are only written, as
// `api_key` or `header_secrets` in a SaveProviderInput, and read back as presence flags in SettingsView.

/** A header of a provider. A secret header's `value` is always "" here; its real value is in the secret store. */
export interface HeaderEntry {
  name: string;
  value: string;
  secret: boolean;
  /**
   * Input only (SaveProviderInput): the name this header had when it was saved. A secret header renamed with no typed
   * value keeps its stored value. Never returned, so it is absent from SettingsView.
   */
  previous_name?: string | null;
}

/** `fetched` came from the provider's model list; `custom` was added by hand. */
export type ModelSource = 'fetched' | 'custom';

/** Where a model variant came from: typed in by the user (`manual`), or read from a provider's model list (`auto`). */
export type VariantSource = 'auto' | 'manual';

/** One named request overlay for a model: extra top-level body keys sent with every request to it. */
export interface ModelVariant {
  id: string;
  label: string;
  body: Record<string, unknown>;
  source: VariantSource;
}

export interface Model {
  id: string;
  /** The user's override, in tokens. */
  context_limit: number | null;
  /** What the provider reported when the list was fetched, in tokens. */
  provider_context: number | null;
  /** Whether the provider reported image input. Absent or null when unknown. */
  vision?: boolean | null;
  source: ModelSource;
  /** The model's variants. Absent or empty when it has none. */
  variants?: ModelVariant[];
  /** The model's sampling parameters. Absent when none is set; a field that is not set is absent too. */
  sampling?: Sampling;
}

/** Optional sampling parameters of a model. Each set field is sent as the body key of the same name. Ranges: see settingsForm. */
export interface Sampling {
  temperature?: number;
  top_p?: number;
  top_k?: number;
  frequency_penalty?: number;
  presence_penalty?: number;
  seed?: number;
}

export interface Provider {
  /** Slug: a-z, 0-9, '-' or '_', 1 to 40 characters, starting with a-z or 0-9. */
  id: string;
  name: string;
  /** The full chat-completions URL. */
  chat_url: string;
  /** The full model-list URL, or null when the provider has none. */
  models_url: string | null;
  headers: HeaderEntry[];
  stream: boolean;
  max_tokens: number | null;
  models: Model[];
}

export interface ModelRef {
  provider_id: string;
  model_id: string;
  /** A variant of the model. Absent or null is the base model with the provider defaults. */
  variant?: string | null;
}

/** `manual`: every run_command waits for the user. `regex`: the hard gate, then the deny and allow rules, decide. */
export type ApprovalMode = 'manual' | 'regex';

/**
 * How a nested shell (ssh, a shell the app integrated) is approved. `ask`: its commands always need a card, and approve-all
 * applies only in the shell it was switched on in. `same_as_local`: the rules and approve-all apply there as they do locally.
 * The hard gate and the deny rules apply in both.
 */
export type Nested = 'ask' | 'same_as_local';

/** How run_command is approved, as saved. Approve-all is session-only and is not here. */
export interface ApprovalSettings {
  mode: ApprovalMode;
  /** One regular expression per entry. A command runs without asking when one matches the whole command. */
  allow: string[];
  /** Matched the same way. A deny match wins over an allow match. */
  deny: string[];
  nested: Nested;
}

/** `ask`: the user confirms each request_integration. `auto`: the shell is integrated without a dialog. */
export type AgentRequests = 'ask' | 'auto';

/** The shell integration settings (core/settings IntegrationSettings). Saved by their own command. */
export interface IntegrationSettings {
  agent_requests: AgentRequests;
}

/** `continue`: a denied tool call is an error result and the agent carries on. `stop`: the denial ends the turn. */
export type OnDenied = 'continue' | 'stop';

/** Agent behaviour settings (core/settings AgentSettings). Saved by their own command. */
export interface AgentSettings {
  on_denied: OnDenied;
  /** Summarise older context in the background as the model's limit nears, instead of only pruning it on the wire. */
  auto_compact: boolean;
}

/**
 * The per-turn caps of the agent (core/settings LimitsSettings). Saved by set_limits_settings. `max_model_calls` is a u32 with
 * no upper bound in the UI; `model_calls_unlimited` turns the cap off and keeps the number. The polling cap counts only the
 * polling replies (wait, get_screen, send_keys while a command the agent started is running).
 */
export interface LimitsSettings {
  max_model_calls: number;
  model_calls_unlimited: boolean;
  max_poll_calls: number;
  max_commands_per_turn: number;
  max_wait_minutes: number;
}

/** What the saved approval settings would decide for one command, without running it (test_approval). */
export interface ApprovalPreview {
  verdict: 'auto' | 'ask';
  reason: ApprovalReasonCode;
}

export interface Settings {
  version: number;
  providers: Provider[];
  default_model: ModelRef | null;
  /** Tokens. null means no cap. */
  global_context_limit: number | null;
  approval: ApprovalSettings;
  integration: IntegrationSettings;
  limits: LimitsSettings;
  mcp: McpSettings;
  agent: AgentSettings;
  /** Unix seconds of the last successful all-provider model-list refresh. Absent or null when never. */
  last_models_refresh_at?: number | null;
}

/** The approval level of an MCP server or of one tool. `never` means the tool is not offered to the model. */
export type McpLevel = 'ask' | 'auto' | 'never';

/** How the app reaches an MCP server. `type` is the tag. Env and header values are never here, only their names. */
export type McpTransport =
  | { type: 'stdio'; command: string; args: string[]; cwd?: string; env: string[] }
  | { type: 'http'; url: string; headers: string[] };

/** One MCP server as saved. `tools` holds the per-tool overrides, keyed by the server's own tool name. */
export interface McpServerConfig {
  name: string;
  enabled: boolean;
  approval: McpLevel;
  tools?: Record<string, McpLevel>;
  timeout_secs?: number;
  transport: McpTransport;
}

export interface McpSettings {
  servers: McpServerConfig[];
}

/** A server's live state. `kind` is the tag. */
export type McpStateView =
  | { kind: 'disabled' }
  | { kind: 'connecting' }
  | { kind: 'connected'; tools: number }
  | { kind: 'failed'; message: string }
  | { kind: 'needs_auth'; message: string };

export interface McpToolView {
  name: string;
  description: string;
  /** The tool's own level, or null when it inherits the server's. */
  override: McpLevel | null;
  /** The level the model's calls to the tool are gated at. */
  effective: McpLevel;
}

/** The names of the secrets stored for a server. Never their values. */
export interface McpSecretsPresent {
  env: string[];
  headers: string[];
}

export interface McpServerView {
  config: McpServerConfig;
  state: McpStateView;
  tools: McpToolView[];
  secrets_present: McpSecretsPresent;
}

export interface McpView {
  servers: McpServerView[];
}

export interface McpImportResult {
  view: McpView;
  added: string[];
  warnings: string[];
}

/** One server in the composer's MCP list (get_mcp_status). No URL, argument, env or header value. `id` is the name. */
export interface McpServerStatus {
  id: string;
  name: string;
  enabled: boolean;
  state: McpStateView;
  /** The tools listed when it connected; 0 in any other state. */
  tools: number;
}

/** The composer's MCP view. `starting` is true while an enabled server is connecting. */
export interface McpStatus {
  servers: McpServerStatus[];
  starting: boolean;
}

/** One server as the settings UI saves it. Values are sent once and never returned. An absent name keeps its stored value. */
export interface McpServerInput {
  config: McpServerConfig;
  env_values: Record<string, string>;
  header_values: Record<string, string>;
}

/** Which secrets a provider has stored. Never their values. */
export interface SecretsPresent {
  api_key: boolean;
  /** Names of the secret headers that have a stored value. */
  headers: string[];
}

/**
 * `ok`: settings.json is in use. `broken`: it cannot be used, nothing runs on settings and changes are refused.
 * `last_good`: it is broken and this session runs on the last working copy; the file is left as it is.
 */
export type SettingsStateKind = 'ok' | 'broken' | 'last_good';

export interface SettingsStateView {
  kind: SettingsStateKind;
  /** Why the file cannot be used. Null when `kind` is "ok". */
  reason: string | null;
  /** Whether the last working copy exists and checks out, so the recovery actions can run. */
  last_good_available: boolean;
  /** The path of settings.json, for display. */
  path: string;
}

/** The recovery actions for a broken settings.json, as `recover_settings` takes them. */
export type RecoverAction = 'revert' | 'use_last_good';

export interface SettingsView {
  settings: Settings;
  /** Keyed by provider id. */
  secrets: Record<string, SecretsPresent>;
  store_kind: 'keychain' | 'file';
  /** Set while settings.json cannot be used (`settings_state.kind` is not "ok"). Changes are refused until it is fixed. */
  load_error: string | null;
  /** When the secret store could not be read: key presence is unknown. Absent or null when the check succeeded. */
  secrets_error?: string | null;
  settings_state: SettingsStateView;
}

/**
 * A provider as saved. `api_key`: absent or null keeps the stored key, "" removes it, anything else replaces it.
 * `header_secrets`: header name to value for secret headers. An absent name keeps the stored value, "" removes it.
 */
export interface SaveProviderInput {
  provider: Provider;
  api_key?: string | null;
  header_secrets?: Record<string, string>;
  /** When set, replaces the default model in this same save (a carried default rename). Absent leaves it alone. */
  default_model?: ModelRef | null;
  /** The provider's models as the editor loaded them. When set, the backend refuses if they changed in the background. */
  base_models?: Model[] | null;
}

/** One fetched model removed by a refresh because the provider no longer lists it. */
export interface RemovedModel {
  provider_id: string;
  model_id: string;
}

/** What an all-provider model-list refresh check did (`refresh_models_if_due`). */
export type ModelRefreshOutcome =
  | { status: 'busy' }
  | { status: 'not_due' }
  | {
      status: 'refreshed';
      view: SettingsView;
      added: number;
      updated: number;
      removed: RemovedModel[];
      complete: boolean;
      failed_providers: string[];
    };

export interface ProviderPreset {
  key: string;
  label: string;
  provider: Provider;
  needs_key: boolean;
  note: string;
}

export interface FetchSummary {
  added: number;
  updated: number;
  removed: number;
  removed_models: RemovedModel[];
  total: number;
}

export interface FetchOutcome {
  view: SettingsView;
  summary: FetchSummary;
}

export interface TestResult {
  ok: boolean;
  message: string;
  millis: number;
}

/** Where a custom slash command came from. Project commands win over global ones of the same name. */
export type CommandSource = 'project' | 'global';

/**
 * One custom slash command: a prompt template from a Markdown file (src-tauri/src/core/chat/commands.rs).
 * `hint` is the file's `argument-hint:`, null when it has none.
 */
export interface CommandInfo {
  name: string;
  description: string;
  hint: string | null;
  source: CommandSource;
  template: string;
}

/**
 * The custom slash commands plus the two directories, so `/help` can show where to create them. Each dir is
 * reported even when it does not exist; null only when it cannot apply (no project for a remote shell).
 */
export interface CommandCatalog {
  commands: CommandInfo[];
  project_dir: string | null;
  global_dir: string | null;
  /** Skipped `*.md` files as `<file>: <reason>`. Absent from older backends and fixtures. */
  skipped?: string[];
}

/**
 * One skill (core/skills). `model_invocable` is false for disable-model-invocation in its frontmatter (the model is never
 * offered it; the user's switch cannot change that). `enabled` is the user's switch. `shadowed_by` is set for a skill hidden by
 * a same-named one in an earlier folder: the folder of the one in use.
 */
export interface SkillView {
  name: string;
  description: string;
  /** `builtin`: the skill compiled into Watt (no folder; locked on). `watt`: the Watt config folder. `user`: a folder set by an absolute path or `~`. `project`: a folder set relative to the workspace. */
  source: 'builtin' | 'watt' | 'user' | 'project';
  /** The skill's folder. The built-in skill has none: `<built in>`. */
  path: string;
  model_invocable: boolean;
  enabled: boolean;
  /** The approval level in use for this skill: its override, else the global level. */
  approval: SkillLevel;
  /** The skill's own level, when the user set one. null: the global level applies. */
  override: SkillLevel | null;
  shadowed_by: string | null;
}

/** Whether a skill's `skill` calls ask first (`ask`) or load with no card (`auto`). Core/skills SkillLevel. */
export type SkillLevel = 'ask' | 'auto';

/** One folder scanned (core/skills RootView). `exists` is false for a folder that is not there yet. */
export interface RootView {
  path: string;
  exists: boolean;
  source: 'watt' | 'user' | 'project';
}

/** What became of one configured folder: `found`, `not_found`, `blocked` (refused), `unresolved` (no project, or ~ without home), `duplicate`. */
export type FolderStatus = 'found' | 'not_found' | 'blocked' | 'unresolved' | 'duplicate';

/** One configured folder row as the settings editor shows it. `folder` is the setting as written; `path` is what it names, if known. */
export interface FolderEntry {
  folder: string;
  path: string | null;
  status: FolderStatus;
}

/** The skills for the settings view: the skills, the warnings, the folders scanned, and the folder settings and switches. */
export interface SkillsView {
  skills: SkillView[];
  warnings: string[];
  /** The folders scanned, in priority order, each once. The Watt folder is first. */
  roots: RootView[];
  /** The configured folders, one row each, in order (the Watt folder is not one of them). */
  folders: FolderEntry[];
  /** True when no folders are saved and the defaults apply. */
  using_defaults: boolean;
  /** The skill names switched off (saved). */
  disabled: string[];
  /** The approval level of every skill without an override (saved). */
  approval: SkillLevel;
  /** The per-skill approval levels, by name (saved). A name with no skill in the list is kept by the backend. */
  overrides: Record<string, SkillLevel>;
}

/** What set_skills_settings saves. `folders: null` restores the defaults. */
export interface SkillsSettingsInput {
  folders: string[] | null;
  disabled: string[];
  approval: SkillLevel;
  overrides: Record<string, SkillLevel>;
}

/**
 * One attachment as agent_message takes it (src-tauri/src/core/chat/attachments.rs, AttachmentInput). An image is PNG or JPEG,
 * already re-encoded in the webview. A text document is its UTF-8 bytes. `thumb` is a PNG or JPEG data URL of at most 16 KB.
 * `sha256` is the lowercase hex SHA-256 of an image's bytes, computed here for the transcript (the backend computes the same
 * value). It is not sent: api.agentMessage leaves it out.
 */
export interface AttachmentInput {
  name: string;
  mime: string;
  kind: 'image' | 'text';
  data_b64: string;
  thumb?: string;
  w?: number;
  h?: number;
  sha256?: string;
}
