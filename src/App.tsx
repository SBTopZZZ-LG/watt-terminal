import { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState, useSyncExternalStore } from 'react';
import type { RefObject } from 'react';
import './App.css';
import { api, CHAT_ID, errorText, SESSION_ID } from './lib/api';
import { showsDisplay } from './lib/approvalCard';
import { copyText } from './lib/clipboard';
import {
  INIT_TEMPLATE,
  PLAN_TEMPLATE,
  REVIEW_TEMPLATE,
  expandTemplate,
  findBuiltin,
  matchModel,
  parseCommand,
  renderContext,
  renderHelp,
  splitModelVariant,
} from './lib/commands';
import type { ModelChoice } from './lib/commands';
import { effectiveVariants } from './lib/settingsForm';
import { reportError, tabs } from './lib/tabManager';
import { routeTerminalInput } from './lib/terminalInput';
import type { Incoming } from './lib/tabManager';
import { ActiveTabContext } from './lib/activeTab';
import { ActiveChatContext } from './lib/activeChat';
import { isSessionEvent } from './lib/tabState';
import { raiseAttention, raiseError, raiseIdle } from './lib/tabSignal';
import { isOwnedByChat, tabCloseRefusal, tabCreateRefusal } from './lib/tabStrip';
import { nextTabId } from './lib/tabKeys';
import type { TabController } from './lib/tab';
import type { TabState } from './lib/tabState';
import { appHotkeyFor, fullscreenEscape } from './lib/appHotkeys';
import { findZone } from './lib/findZone';
import { isEditableElement, isSelectAllKey, selectAllTarget, selectContentsOf } from './lib/selectAll';
import { effectiveState, focusAfter, isFocusBarHotkey, routeFor } from './lib/inputState';
import type { BarMode, Route } from './lib/inputState';
import { agentDialogPhase, agentIntegratingQuietly, agentRequestAfter, agentRequestClosedBySession, agentRunning, canIntegrate, integratesLocalShell } from './lib/integrate';
import type { AgentRequest, IntegratePhase } from './lib/integrate';
import { useSettledStrip } from './lib/stripSettle';
import { borderActive, borderLevel } from './lib/agentControl';
import type { BorderLevel } from './lib/agentControl';
import { EMPTY_TRANSCRIPT, firstPendingApproval, hasOlder, isBusy, transcriptReducer } from './lib/transcript';
import type { TranscriptItem } from './lib/transcript';
import { backgroundAttention, chatBadges, chatCloseRefusal, chatLabel, chatSwitchRefusal, chatsResetByDelete, emptyRecord, nextActiveAfterClose, placeChat, reduceBackgroundEvent, releaseChat, restoredChats, restoredCompactionEvent } from './lib/chats';
import type { ChatRecord } from './lib/chats';
import { chatBodyShown, loadPanelLayout, panelReducer, panelView, savePanelLayout } from './lib/panelLayout';
import type { Container, PanelAction } from './lib/panelLayout';
import { altPanelStep, INITIAL_ALT_PANEL, layoutToSave } from './lib/altPanel';
import type { AltPanelState } from './lib/altPanel';
import { defaultSizeStorage } from './lib/zoom';
import { agentActivity } from './lib/agentActivity';
import { userAttachments } from './lib/attachments';
import { defaultModelVision } from './lib/modelVision';
import { createPatchSaver, devtoolsPatch, fontPatch, hideMarksPatch, newTabsVisiblePatch, notificationsPatch, panelPatch, queueModePatch, reconcileDevtools, reconcileFont, reconcileGroupBy, reconcileHideMarks, reconcileNewTabsVisible, reconcileNotifications, reconcilePanel, reconcileQueueMode, reconcileSuggestPrompts, reconcileThinkingMode, shouldRestoreLast, suggestPromptsPatch, thinkingModePatch } from './lib/uiState';
import { DEFAULT_THINKING_MODE } from './lib/thinking';
import { attentionText, decideAttention, withAttentionText } from './lib/attention';
import type { AttentionEvent } from './lib/attention';
import { onNotificationClick, sendAttention, watchWindowFocus } from './lib/attentionClient';
import { acceptSuggestions, endsWithAgentText, shouldSuggest } from './lib/suggestions';
import { NEW_DRAFT_KEY, forgetAllSuggestions, forgetConversation, forgetEverything, forgetSuggestions, loadSuggestions, saveSuggestions, transcriptSig } from './lib/conversationCache';
import { SEND_WHILE_SWITCHING_NOTICE, switchRefusal } from './lib/switchGuard';
import { drainBatch, enqueue, markSteered, QUEUE_SLOT_POLL_MS, QUEUE_SLOT_WAIT_MS, removeInjected, removeQueued, shouldDrain, takeWithdrawn, unsteer } from './lib/messageQueue';
import type { QueuedMessage } from './lib/messageQueue';
import { MODEL_REFRESH_CHECK_MS, MODEL_REFRESH_TOAST_MS } from './lib/modelRefresh';
import type { AttachmentInput, HistoryGroupBy, InputState, LlmStatus, LoadedConversation, QueueMode, QuestionAnswerInput, RemovedModel, SessionEvent, SettingsStateView, Status, ThinkingMode, UiState, UiStatePatch, WireEvent } from './lib/types';
import { recoveryKind } from './lib/settingsRecovery';
import { TerminalView } from './components/TerminalView';
import { TabStrip } from './components/TabStrip';
import { InputBar } from './components/InputBar';
import { Transcript } from './components/Transcript';
import { ChatStrip } from './components/ChatStrip';
import { TodoPanel } from './components/TodoPanel';
import { ContextMeter } from './components/ContextMeter';
import { StatusChip } from './components/StatusChip';
import { FindBar } from './components/FindBar';
import { ChatFindBar } from './components/ChatFindBar';
import { PanelDivider } from './components/PanelDivider';
import { AgentPanel, Workspace } from './components/AgentPanel';
import { AgentActivityToast } from './components/AgentActivityToast';
import { ApprovalToast } from './components/ApprovalToast';
import { BackgroundAttentionToast } from './components/BackgroundAttentionToast';
import { ModelRefreshToast } from './components/ModelRefreshToast';
import { HistoryView } from './components/HistoryView';
import { HelpDialog } from './components/HelpDialog';
import type { HelpLoad } from './components/HelpDialog';
import { SettingsDialog } from './components/SettingsDialog';
import { SettingsBanner } from './components/SettingsBanner';
import { IntegrateDialog } from './components/IntegrateDialog';
import { ContextMenu } from './components/ContextMenu';

const CTRL_C = '\u0003';

/** Writes UI state changes to the file, a short while after the last one (see uiState.ts). Failures are ignored: the state still lives in localStorage. */
const uiSaver = createPatchSaver((patch: UiStatePatch) => {
  api.patchUiState(patch).catch(() => undefined);
});

/** The per-conversation memory in localStorage: drafts and saved follow-up prompts (see conversationCache.ts). */
const cacheStorage = defaultSizeStorage();

/**
 * The terminal an agent event is about: the one it names (`terminal`), else the chat's first terminal. Null when the chat has none.
 */
function agentTarget(ev: WireEvent, chat: string): TabController | null {
  if ('terminal' in ev && ev.terminal !== undefined) {
    return tabs.get(ev.terminal) ?? null;
  }
  return tabs.list().find((t) => isOwnedByChat(t.getSnapshot().owner, chat)) ?? null;
}

export default function App() {
  // The terminal the UI shows: the registry's active one (see tabManager.ts). Its state (input, hold, levels, ...) is read
  // from its controller (see tab.ts). The first terminal is made here so there is one to show before the backend's list.
  const [firstTab] = useState(() => tabs.ensure(SESSION_ID));
  const registry = useSyncExternalStore(tabs.subscribeStore, tabs.getSnapshot);
  const tab = (registry.activeId === null ? undefined : tabs.get(registry.activeId)) ?? firstTab;
  // The active terminal's id, read by callbacks and effects that must follow the tab in front (bypass level, status).
  const activeTabIdRef = useRef<string | undefined>(tab?.id);
  useEffect(() => {
    activeTabIdRef.current = tab?.id;
  });
  const { input, integration, observer, cwd, levels, agentControl, restarting } = useTabState(tab);
  const effective = effectiveState(input);
  const route = routeFor(effective, input.foreground);
  // What the status strip shows of the state and the foreground hint: the prompt is held while a quick command runs (see stripSettle.ts).
  const strip = useSettledStrip(effective, input.foreground);
  // The Integrate dialog's phase. While the handshake runs (`running`) no key goes to the shell and the bar takes none: the
  // backend is typing the loader and the blob, and a key typed then would land in the middle of them.
  const [integrate, setIntegrate] = useState<IntegratePhase>({ kind: 'closed' });
  // The agent's request to integrate the shell (request_integration): a question, a running handshake (in the dialog, or
  // quietly in auto mode), or its result. The keys are locked while it runs, as for the user's own integration.
  const [agentReq, setAgentReq] = useState<AgentRequest | null>(null);
  const locked = integrate.kind === 'running' || agentRunning(agentReq);
  // The dialog's phase for the agent's request (null: the dialog shows nothing for it, as in auto mode).
  const agentPhase = agentDialogPhase(agentReq);
  const keyRoute: Route = locked ? { ...route, keys: 'drop' } : route;
  // The consent says "this machine" for a bare shell typed here (see integratesLocalShell). Read per render: the foreground is live.
  const localShell = integratesLocalShell(input.foreground, levels);
  // Approve-all is on, but it was switched on in another shell level, so it is off in the shell on top.
  const [autoSuspended, setAutoSuspended] = useState(false);

  // The bar counts as open while its input has focus, or the hotkey asked for it. Only the alternate screen cares: an
  // open bar stays as the chat there, so a program starting or ending never takes the input's focus away.
  const [barOpen, setBarOpen] = useState(false);
  const barMode: BarMode = route.bar === 'collapsed' && barOpen ? 'chat' : route.bar;

  const [transcript, dispatchTranscript] = useReducer(transcriptReducer, EMPTY_TRANSCRIPT);
  // The agent panel's dock, sizes and open state. Saved on every change (see the effect below).
  const [panel, dispatchPanel] = useReducer(panelReducer, undefined, () => loadPanelLayout(defaultSizeStorage()));
  const [chatFullscreen, setChatFullscreen] = useState(false);
  const fullscreenGeneration = useRef(0);
  const exitChatFullscreen = () => {
    fullscreenGeneration.current++;
    setChatFullscreen(false);
    tabs.resumeFits();
    requestAnimationFrame(() => { for (const terminal of tabs.list()) void terminal.fitToContainer(); });
  };
  const toggleChatFullscreen = () => {
    if (chatFullscreen) { exitChatFullscreen(); return; }
    const generation = ++fullscreenGeneration.current;
    void tabs.pauseFits().then(() => {
      if (fullscreenGeneration.current === generation) setChatFullscreen(true);
    });
  };
  useEffect(() => {
    if (!chatFullscreen) return;
    const onEscape = (event: KeyboardEvent) => {
      const target = event.target instanceof Element ? event.target : null;
      if (fullscreenEscape(event, target)) {
        event.preventDefault();
        event.stopPropagation();
        exitChatFullscreen();
      }
    };
    window.addEventListener('keydown', onEscape, true);
    return () => window.removeEventListener('keydown', onEscape, true);
  }, [chatFullscreen]);
  useEffect(() => () => { fullscreenGeneration.current++; tabs.resumeFits(); }, []);
  useEffect(() => { if (chatFullscreen && !panel.open) exitChatFullscreen(); }, [chatFullscreen, panel.open]);
  // The panel's auto-hide while a full-screen program runs (see altPanel.ts). A ref: the listeners read it as it is now.
  const altPanel = useRef<AltPanelState>(INITIAL_ALT_PANEL);
  /** A panel action the user took (a button, the hotkey, a toast, History). Inside a full-screen run it takes control of the panel. */
  const userPanel = (action: PanelAction) => {
    altPanel.current = altPanelStep(altPanel.current, { type: 'user' }).state;
    dispatchPanel(action);
  };
  const workspaceRef = useRef<HTMLDivElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const workspace = useElementSize(workspaceRef, { width: window.innerWidth, height: window.innerHeight });
  const panelBox = useElementSize(panelRef, { width: 0, height: 0 });
  // Bumped when a drag or key step ends, so the terminal refits once the new size is on screen.
  const [settle, setSettle] = useState(0);
  const settleLayout = useCallback(() => setSettle((s) => s + 1), []);
  const [autoApprove, setAutoApprove] = useState(false);
  const [llm, setLlm] = useState<LlmStatus>({ enabled: false, model: null });
  const [focusToken, setFocusToken] = useState(0);
  // The find bar is mounted while open. Its token moves focus into it when Cmd+F is pressed again.
  const [findOpen, setFindOpen] = useState(false);
  const [findToken, setFindToken] = useState(0);
  // The chat find (Cmd+F with focus in the agent panel) is independent of the terminal find: both can be open. Esc returns
  // focus to the element that was focused when it opened (chatFindOrigin).
  const [chatFindOpen, setChatFindOpen] = useState(false);
  const [chatFindToken, setChatFindToken] = useState(0);
  const chatFindOrigin = useRef<Element | null>(null);
  // The AI settings dialog (Cmd+, / Ctrl+, or the gear button in the status strip).
  const [settingsOpen, setSettingsOpen] = useState(false);
  // Bare `/model` opens Settings with the default-model select focused. Any other open leaves focus alone.
  const [settingsFocusModel, setSettingsFocusModel] = useState(false);
  // The daily model refresh (see refresh_models_if_due): the toast for removed models, the token an open Settings
  // dialog refetches on, and the tab request a clicked toast makes.
  const [modelRefreshToastState, setModelRefreshToastState] = useState<{ id: number; removed: RemovedModel[] } | null>(null);
  const modelRefreshToastSeq = useRef(0);
  const [settingsReloadToken, setSettingsReloadToken] = useState(0);
  const [settingsTabRequest, setSettingsTabRequest] = useState<{ tab: string; token: number }>({ tab: 'models', token: 0 });
  // The `/help` dialog. It loads fresh on each open and never writes to the transcript.
  const [helpOpen, setHelpOpen] = useState(false);
  const [helpState, setHelpState] = useState<HelpLoad>({ kind: 'loading' });
  // The state of settings.json, from the status. The banner in the chat view can be dismissed until the next status says so again.
  const [settingsState, setSettingsState] = useState<SettingsStateView | null>(null);
  const [settingsBannerHidden, setSettingsBannerHidden] = useState(false);
  // Which view the agent panel's body shows, the id of the live conversation, and how History is grouped.
  const [panelBody, setPanelBody] = useState<'chat' | 'history'>('chat');
  const [conversationId, setConversationId] = useState<string | null>(null);
  // The active chat: the one the agent panel shows, and the id its requests carry. The ref is for the listeners and the steps
  // that run after awaits. Changed only by swapTo (see the chats block below), which sets the ref at once.
  const [chatId, setChatId] = useState<string>(CHAT_ID);
  const chatIdRef = useRef<string>(CHAT_ID);
  useEffect(() => {
    chatIdRef.current = chatId;
  });
  // The chats of this page. `chatRecords` holds each chat's state while it is not shown (chats.ts); the shown chat's entry is
  // stale, its state is the live one. `chatSlots` gives each open chat its display number: slot index + 1 is "Chat N"
  // (main in slot 0); a closed chat's slot is `null`, freed for the next new chat to reuse (see placeChat/releaseChat).
  // `liveIds` is the open chats in slot order, derived from the slots.
  const chatRecords = useRef(new Map<string, ChatRecord>([[CHAT_ID, emptyRecord()]]));
  const [chatSlots, setChatSlots] = useState<(string | null)[]>([CHAT_ID]);
  const liveIds = chatSlots.filter((id): id is string => id !== null);
  // Moves when a background record changes, so the strip's badges render.
  const [, bumpChats] = useReducer((n: number) => n + 1, 0);
  // True from a swap until React has applied it: the busy-edge effects skip the swap instead of reading it as a turn change.
  const swapping = useRef(false);
  // Steps whose result lands in the shown chat when they end (a send, a queued drain, a bar command). A switch waits for them.
  const pendingOps = useRef(0);
  // A side command (`/btw`, `/compact`, `/fork`) is running: one model call outside a turn, or none at all. The bar
  // and History stay busy until it answers, and a send is refused so the text is kept.
  const [sideBusy, setSideBusy] = useState(false);
  // Messages typed while the agent works: steered into the running turn, or queued and sent after it (see messageQueue.ts). Not kept across a restart. The ref is the
  // same list for the steps that run outside a render. `queueGen` moves when the conversation changes, so a send in flight
  // never lands in another one. `queueMode` is the saved setting: all together, or one per turn.
  const [queue, setQueue] = useState<QueuedMessage[]>([]);
  const queueRef = useRef<QueuedMessage[]>([]);
  const queueSeq = useRef(0);
  const queueGen = useRef(0);
  const draining = useRef(false);
  const drainAgain = useRef(false);
  const [queueMode, setQueueMode] = useState<QueueMode>('all');
  // Queued messages taken back by a Stop or a restart. The input takes them as an unqueue does (InputBar's restoreTick).
  const [restoreTick, setRestoreTick] = useState(0);
  const returned = useRef<QueuedMessage[]>([]);
  // The side-command flag for the status reader, which is registered once (see applyStatus).
  const sideBusyRef = useRef(false);
  useEffect(() => {
    sideBusyRef.current = sideBusy;
  });
  // How reasoning blocks show (the Reasoning setting). Auto until the file says otherwise.
  const [thinkingMode, setThinkingMode] = useState<ThinkingMode>(DEFAULT_THINKING_MODE);
  // Bumped when the live conversation is renamed, so an open HistoryView remounts and refetches its rows.
  const [historyKey, setHistoryKey] = useState(0);
  const [historyGroupBy, setHistoryGroupBy] = useState<HistoryGroupBy>('date');
  // Hides the terminal's separators and agent labels (CSS on the root element, see App.css). Hidden until the file says otherwise.
  const [hideMarks, setHideMarks] = useState(true);
  useEffect(() => {
    document.documentElement.dataset.hideMarks = String(hideMarks);
  }, [hideMarks]);
  // Follow-up prompts after a reply (see suggestions.ts). On until the file says otherwise. `suggestGen` moves whenever the
  // suggestions no longer follow the reply (a send, a turn, a conversation change, the setting, a click), so a late answer is
  // dropped. One request at a time; a trigger during one is run again after it.
  const [suggestPrompts, setSuggestPrompts] = useState(true);
  const [suggestions, setSuggestions] = useState<string[]>([]);
  const suggestGen = useRef(0);
  const suggesting = useRef(false);
  const suggestAgain = useRef(false);
  // Bumped when a conversation is deleted, so the input bar drops its unsent text for it instead of saving it under the deleted id.
  const [discardDraft, setDiscardDraft] = useState(0);
  // True while an open or a new conversation is in flight. Sends and queue drains wait, so no message lands in the other one.
  const switching = useRef(false);
  // Desktop notifications when the agent is done or needs the user while Watt is in the background (see attention.ts). On
  // until the file says otherwise. `windowFocused` is the native focus state, kept by a listener; it starts true, so nothing
  // is sent before the state is known. `attentionKey` is the last question or approval already handled, so each shows once.
  const [notifications, setNotifications] = useState(true);
  // The layout inspector setting (Terminal tab, Developer). Off until the file says otherwise; the backend refuses to open
  // DevTools while it is off, and this only decides whether the right-click menu offers the item.
  const [devtools, setDevtools] = useState(false);
  // Whether a new terminal joins the chat at once (Terminal tab). Off until the file says otherwise: a new one is private.
  const [newTabsVisible, setNewTabsVisible] = useState(false);
  const windowFocused = useRef(true);
  const attentionKey = useRef<string | null>(null);
  // The last terminal each chat acted on (approval_request and agent_control true set it): the tab a signal lands on
  // when the event names none. Never set on agent_control false. Lost on a reload, cleared with the chat's signals.
  const lastTerminal = useRef(new Map<string, string>());
  // Desktop notifications (see attention.ts): sent with the current setting and focus. Failures are handled in attentionClient.
  // Declared here, above the connect effect, so its handleBackground can notify for a background chat too. The setting is
  // read through a ref: that effect is registered once, so a later setting change would otherwise never reach it.
  const notificationsRef = useRef(notifications);
  useEffect(() => {
    notificationsRef.current = notifications;
  });
  const sendAttentionEvent = (event: AttentionEvent) => {
    const decision = decideAttention(event, {
      enabled: notificationsRef.current,
      focused: windowFocused.current,
      queueLength: queueRef.current.length,
    });
    if (decision !== null) {
      void sendAttention(decision);
    }
  };
  /**
   * Redacts an attention body through the backend before it reaches the OS, then decides and sends the notification. The
   * setting, focus and queue are read at send time (as before); a redaction failure keeps the original body.
   */
  const notifyAttention = (chat: string, event: AttentionEvent) => {
    const text = attentionText(event);
    if (text === null) {
      sendAttentionEvent(event);
      return;
    }
    api.redactNotificationText(chat, text).then(
      (redacted) => sendAttentionEvent(withAttentionText(event, redacted)),
      () => sendAttentionEvent(event),
    );
  };
  /** True the first time a key is seen, so each question or approval is notified once. */
  const firstAttention = (key: string): boolean => {
    if (attentionKey.current === key) {
      return false;
    }
    attentionKey.current = key;
    return true;
  };
  // The UI state file, read at startup. Nothing is written to it until that read has been reconciled (see uiReady).
  const uiLoaded = useRef<Promise<UiState | null> | null>(null);
  const uiReady = useRef(false);
  const restoring = useRef(false);
  // Counts the UI's own changes to the live conversation or the transcript: a send, a new conversation, an open. A load
  // that was started before a change compares it when it returns, so a late result never lands on a newer state.
  const epoch = useRef(0);

  /** Saves a UI state change to the file, once the file has been reconciled. Before that, the change is only in localStorage. */
  const persist = (patch: UiStatePatch) => {
    if (uiReady.current) {
      uiSaver.queue(patch);
    }
  };

  // Read by long-lived listeners (keystrokes, hotkey), so they always see the current route.
  const routeRef = useRef(keyRoute);
  useEffect(() => {
    routeRef.current = keyRoute;
  });
  // Read by the Cmd+K listener, which is registered once.
  const effectiveRef = useRef(effective);
  useEffect(() => {
    effectiveRef.current = effective;
  });
  // Read by the Ctrl/Cmd+Shift+A listener, which is registered once.
  const layoutRef = useRef(panel);
  useEffect(() => {
    layoutRef.current = panel;
  });
  // Read by the keydown listener, which is registered once: while the settings are open, it takes no shortcut but its own.
  const settingsOpenRef = useRef(false);
  useEffect(() => {
    settingsOpenRef.current = settingsOpen;
  });
  // Read by the keydown listener too (the new-tab hotkey), which is registered once.
  const newTabsVisibleRef = useRef(false);
  useEffect(() => {
    newTabsVisibleRef.current = newTabsVisible;
  });
  // Read after the awaits of the startup restore, so it sees the transcript as it is then.
  const transcriptRef = useRef(transcript);
  useEffect(() => {
    transcriptRef.current = transcript;
  });
  // Read by the suggestion request and the saved-suggestions steps, which run after awaits.
  const conversationRef = useRef<string | null>(null);
  useEffect(() => {
    conversationRef.current = conversationId;
  });
  const clientIds = useRef(0);
  const prevEffective = useRef<InputState>(effective);

  /**
   * Applies a status read for `target`, the terminal it was read for: its shell fields go to that terminal, the chat's to the
   * UI. Stable (no closure over the active terminal), so the connection effect is not re-run by a switch.
   */
  const applyStatus = useCallback((s: Status, target: TabController) => {
    target.applyStatus(s);
    setAutoApprove(s.auto_approve);
    setAutoSuspended(s.auto_approve_suspended);
    dispatchTranscript({ type: 'levels_changed', depth: s.depth });
    setLlm(s.llm);
    setSettingsState(s.settings_state ?? null);
    if (recoveryKind(s.settings_state) !== 'ok') {
      setSettingsBannerHidden(false);
    }
    setConversationId(s.conversation_id);
    // The backend's busy also covers a side command (btw, suggest_name), which never sends `done`. While one runs, the status
    // says nothing about the transcript's turn, so it is not synced; once it ends, the next status reads idle.
    if (!sideBusyRef.current) {
      dispatchTranscript({ type: 'sync_busy', busy: s.agent_busy });
    }
  }, []);

  /**
   * applyStatus for a read asked for `chat`. The chat's fields are applied only while that chat is still the shown one (a
   * switch may have happened while the read was in flight); the terminal's are always applied.
   */
  const applyStatusFor = (s: Status, target: TabController, chat: string) =>
    chatIdRef.current === chat ? applyStatus(s, target) : target.applyStatus(s);

  /** Takes the status snapshot again, e.g. after the live conversation changed. Resolves once it is applied. */
  const refreshStatus = (chat: string): Promise<void> =>
    api.getStatus(chat, tab.id).then((s) => applyStatusFor(s, tab, chat)).catch(reportError);

  /**
   * Re-reads the control hold after `done`. `done` is emitted by `run_turn` before the worker's `OnDrop` calls
   * `end_turn`, so the first fetch can still see `agent_busy: true` and `settleControl` keeps the stale command id.
   * Retry while busy (up to 4 retries, ~250ms apart) so the later read settles it; errors are ignored.
   */
  const refreshControl = useCallback(function refresh(target: TabController, chat: string, attempt = 0): void {
    api.getStatus(chat, target.id).then(
      (s) => {
        target.applyControl(s);
        if (s.agent_busy && attempt < 4) {
          setTimeout(() => refresh(target, chat, attempt + 1), 250);
        }
      },
      () => undefined,
    );
  }, []);

  /**
   * Reads approve-all as the shell on top of the active terminal sees it. Only its two fields change: a levels event is not a
   * full status read (see applyStatus, and the busy state it would reset).
   */
  const refreshAutoState = useCallback((chat: string) => {
    api.autoApproveState(chat, activeTabIdRef.current).then(
      (s) => {
        // Only the shown chat's flags are set here: a read for a chat that is no longer shown is dropped.
        if (chatIdRef.current !== chat) {
          return;
        }
        setAutoApprove(s.auto);
        setAutoSuspended(s.suspended);
      },
      () => undefined,
    );
  }, []);

  // Switching terminal tabs changes which shell's bypass level the chip shows. A chat swap is not a tab change (see swapTo).
  useEffect(() => {
    if (swapping.current) {
      return;
    }
    refreshAutoState(chatIdRef.current);
  }, [tab.id, refreshAutoState]);

  /** Reads only the live conversation's id again. The busy state stays the transcript's own, so a send still in transit is not lost. */
  const syncConversationId = (chat: string): Promise<void> =>
    api.getStatus(chat)
      .then((s) => {
        if (chatIdRef.current === chat) {
          setConversationId(s.conversation_id);
        }
      })
      .catch(reportError);

  // The settings refresh's guards: a response is ignored after unmount, and when a newer refresh has started since.
  const settingsAlive = useRef(true);
  const settingsRequest = useRef(0);
  useEffect(() => {
    settingsAlive.current = true;
    return () => {
      settingsAlive.current = false;
    };
  }, []);

  /**
   * Reads the settings state again from the status, so a settings.json fixed by hand shows in the chip and the banner without
   * a restart or Reload. It sets only the settings fields (the state, the banner's visibility as applyStatus does, and the model
   * the chip shows). It never touches the busy state, the conversation or the input, so it is safe while a send is in transit.
   * Errors are ignored: the next refresh tries again.
   */
  const refreshSettingsState = useCallback(() => {
    settingsRequest.current += 1;
    const request = settingsRequest.current;
    const chat = chatIdRef.current;
    api.getStatus(chat).then(
      (s) => {
        if (!settingsAlive.current || request !== settingsRequest.current) {
          return;
        }
        setLlm(s.llm);
        setSettingsState(s.settings_state ?? null);
        if (recoveryKind(s.settings_state) !== 'ok') {
          setSettingsBannerHidden(false);
        }
      },
      () => undefined,
    );
  }, []);

  // The daily model-list refresh check. Guarded while in flight (startup, the hourly timer, window focus and
  // visibility can stack up); errors, busy and not_due are ignored. A refreshed outcome with removed models shows
  // the toast; any change bumps the token an open Settings dialog refetches on. Never focuses the window.
  const modelRefreshInFlight = useRef(false);
  const checkModelRefresh = useCallback(() => {
    if (modelRefreshInFlight.current) {
      return;
    }
    modelRefreshInFlight.current = true;
    api.refreshModelsIfDue().then(
      (outcome) => {
        modelRefreshInFlight.current = false;
        if (outcome.status !== 'refreshed') {
          return;
        }
        if (outcome.removed.length > 0) {
          modelRefreshToastSeq.current += 1;
          setModelRefreshToastState({ id: modelRefreshToastSeq.current, removed: outcome.removed });
        }
        if (outcome.added > 0 || outcome.updated > 0 || outcome.removed.length > 0) {
          setSettingsReloadToken((t) => t + 1);
        }
        refreshSettingsState();
      },
      () => {
        modelRefreshInFlight.current = false;
      },
    );
  }, [refreshSettingsState]);

  useEffect(() => {
    checkModelRefresh();
    const timer = window.setInterval(checkModelRefresh, MODEL_REFRESH_CHECK_MS);
    const onFocus = () => checkModelRefresh();
    const onVisibility = () => {
      if (document.visibilityState === 'visible') {
        checkModelRefresh();
      }
    };
    window.addEventListener('focus', onFocus);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', onFocus);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [checkModelRefresh]);

  // The "Models refreshed" toast dismisses itself after a while, without taking focus.
  useEffect(() => {
    if (modelRefreshToastState === null) {
      return;
    }
    const id = modelRefreshToastState.id;
    const timer = window.setTimeout(() => {
      setModelRefreshToastState((cur) => (cur !== null && cur.id === id ? null : cur));
    }, MODEL_REFRESH_TOAST_MS);
    return () => window.clearTimeout(timer);
  }, [modelRefreshToastState]);

  /** Clicking the "Models refreshed" toast opens Settings on the Models tab, even when it is already open. */
  const openSettingsModels = () => {
    setModelRefreshToastState(null);
    setSettingsFocusModel(false);
    setSettingsOpen(true);
    setSettingsTabRequest((r) => ({ tab: 'models', token: r.token + 1 }));
    refreshSettingsState();
  };

  /** Opens the AI settings, and reads the settings state again on the way in, so the chip and the banner match the file. */
  const openSettings = () => {
    setSettingsFocusModel(false);
    setSettingsOpen(true);
    refreshSettingsState();
  };

  /** Bare `/model`: the settings open with the default-model select focused, so Space opens its list. */
  const openSettingsForModel = () => {
    setSettingsFocusModel(true);
    setSettingsOpen(true);
    refreshSettingsState();
  };

  /** Closes the AI settings, and reads the settings state again: the dialog may have changed the file. */
  const closeSettings = () => {
    setSettingsFocusModel(false);
    setSettingsOpen(false);
    refreshSettingsState();
  };

  /** Reads the command catalog again for the `/help` dialog. Errors show in the dialog, never the transcript. */
  const loadHelp = () => {
    setHelpState({ kind: 'loading' });
    api.listCommands(tab.id).then(
      (catalog) => setHelpState({ kind: 'ready', text: renderHelp(catalog) }),
      (e: unknown) => setHelpState({ kind: 'error', message: errorText(e) }),
    );
  };

  /** Closes the `/help` dialog. Focus goes back to the bar through the token. */
  const closeHelp = () => {
    setHelpOpen(false);
    setFocusToken((t) => t + 1);
  };

  // Whether the selected model takes images. The status names the model; the saved settings say what it takes. Read again when
  // the selected model changes and when the settings dialog closes. Unknown (no default, or a failed read) is null.
  const [modelVision, setModelVision] = useState<boolean | null>(null);
  useEffect(() => {
    let live = true;
    api.getSettings().then(
      (view) => {
        if (live) {
          setModelVision(defaultModelVision(view.settings));
        }
      },
      () => {
        if (live) {
          setModelVision(null);
        }
      },
    );
    return () => {
      live = false;
    };
  }, [llm.enabled, llm.model, llm.provider, settingsOpen]);

  // Fades the loading splash (see public/splash.css) once React has mounted, then removes it. StrictMode mounts
  // twice: the cleanup clears the first timer, and the second pass re-adds the class and re-arms the removal.
  useEffect(() => {
    const el = document.getElementById('splash');
    if (el === null) {
      return;
    }
    el.classList.add('splash-done');
    const timer = setTimeout(() => el.remove(), 250);
    return () => clearTimeout(timer);
  }, []);

  // The UI state file: read once, reconciled with the localStorage values, and kept in step after that. The file wins when it
  // has a valid value; a missing value is filled in from localStorage (see uiState.ts). With no file (no store), nothing changes.
  useEffect(() => {
    const load = api.getUiState().catch(() => null);
    uiLoaded.current = load;
    void load.then((remote) => {
      if (remote === null) {
        return;
      }
      uiReady.current = true;
      const panelSync = reconcilePanel(layoutRef.current, remote.panel);
      if (panelSync.apply !== null) {
        dispatchPanel({ type: 'replace', layout: panelSync.apply });
      }
      if (panelSync.migrate !== null) {
        persist(panelPatch(panelSync.migrate));
      }
      const fontSync = reconcileFont(tabs.currentFontSize(), remote.font_size);
      if (fontSync.apply !== null) {
        tabs.setFontSize(fontSync.apply, false);
      }
      if (fontSync.migrate !== null) {
        persist(fontPatch(fontSync.migrate));
      }
      const group = reconcileGroupBy(remote.history_group_by);
      if (group !== null) {
        setHistoryGroupBy(group);
      }
      const queued = reconcileQueueMode(remote.queue_mode);
      if (queued !== null) {
        setQueueMode(queued);
      }
      const thinking = reconcileThinkingMode(remote.thinking_mode);
      if (thinking !== null) {
        setThinkingMode(thinking);
      }
      const marks = reconcileHideMarks(remote.hide_marks);
      if (marks !== null) {
        setHideMarks(marks);
      }
      const suggest = reconcileSuggestPrompts(remote.suggest_prompts);
      if (suggest !== null) {
        setSuggestPrompts(suggest);
      }
      const notify = reconcileNotifications(remote.notifications);
      if (notify !== null) {
        setNotifications(notify);
      }
      const dev = reconcileDevtools(remote.devtools);
      if (dev !== null) {
        setDevtools(dev);
      }
      const newTabs = reconcileNewTabsVisible(remote.new_tabs_visible_to_agent);
      if (newTabs !== null) {
        setNewTabsVisible(newTabs);
      }
    });
    const unsubscribeFont = tabs.onFontSizeChange((size) => persist(fontPatch(size)));
    const flushOnHide = () => uiSaver.flush();
    window.addEventListener('pagehide', flushOnHide);
    return () => {
      unsubscribeFont();
      window.removeEventListener('pagehide', flushOnHide);
    };
  }, []);

  // Connect, then load the snapshot. The snapshot covers events that arrived before this listener was up.
  useEffect(() => {
    /**
     * Reopens the last conversation when the transcript is empty and no turn is running (so a send cannot race it). A failure
     * (not found, unreadable) forgets the last conversation, quietly. Nothing is shown. If the user acted while the load was
     * running (a send, a new conversation, an open), their state stands: the restored messages are not shown, and the status
     * is read again so the live conversation id matches the backend.
     */
    const restoreLast = async (status: Status) => {
      const chat = chatIdRef.current;
      if (restoring.current) {
        return;
      }
      restoring.current = true;
      const remote = await (uiLoaded.current ?? Promise.resolve(null));
      const lastId = remote?.last_conversation_id ?? null;
      const current = transcriptRef.current;
      if (lastId === null || !shouldRestoreLast({ lastId, itemCount: current.items.length, transcriptBusy: isBusy(current), statusBusy: status.agent_busy })) {
        return;
      }
      const started = epoch.current;
      try {
        const loaded = await api.loadConversation(chat, lastId);
        if (epoch.current !== started || transcriptRef.current.items.length > 0) {
          syncConversationId(chat);
          return;
        }
        epoch.current += 1;
        dispatchTranscript({ type: 'conversation_loaded', messages: loaded.messages, todos: loaded.todos, context: loaded.context });
        setConversationId(loaded.id);
      } catch {
        if (transcriptRef.current.items.length === 0) {
          api.patchUiState({ last_conversation_id: null }).catch(() => undefined);
        }
      }
    };

    // The terminal a chat's signal lands on: the event's own when it exists and the chat owns it (or none does),
    // else the chat's last terminal when it still owns it (stale entries are deleted), else its first owned tab.
    const resolveTarget = (chat: string, explicitId?: string): TabController | null => {
      if (explicitId !== undefined) {
        const named = tabs.get(explicitId);
        if (named !== undefined) {
          const owner = named.getSnapshot().owner;
          if (owner === chat || owner === null) {
            return named;
          }
        }
      }
      const lastId = lastTerminal.current.get(chat);
      if (lastId !== undefined) {
        const last = tabs.get(lastId);
        if (last !== undefined && last.getSnapshot().owner === chat) {
          return last;
        }
        lastTerminal.current.delete(chat);
      }
      return tabs.list().find((t) => isOwnedByChat(t.getSnapshot().owner, chat)) ?? null;
    };

    // Marks a tab for a chat's event, before the transcript takes it. Red is a failed tool call only (denied never
    // is); Incoming errors and shell exits never raise it. Attention is cleared by call id across every tab.
    const noteSignal = (ev: WireEvent, chat: string, wasBusy: boolean) => {
      if (isSessionEvent(ev)) {
        return;
      }
      switch (ev.type) {
        case 'approval_request': {
          if (ev.terminal !== undefined) {
            lastTerminal.current.set(chat, ev.terminal);
          }
          const target = resolveTarget(chat, ev.terminal);
          if (target !== null) {
            tabs.setSignal(target.id, raiseAttention(target.getSnapshot().signal, chat, ev.call_id));
          }
          return;
        }
        case 'question_request': {
          const target = resolveTarget(chat);
          if (target !== null) {
            tabs.setSignal(target.id, raiseAttention(target.getSnapshot().signal, chat, ev.call_id));
          }
          return;
        }
        case 'integration_request': {
          if (ev.phase === 'asking') {
            const target = resolveTarget(chat);
            if (target !== null) {
              tabs.setSignal(target.id, raiseAttention(target.getSnapshot().signal, chat, ev.call_id));
            }
          } else {
            tabs.clearAttention(chat, ev.call_id);
          }
          return;
        }
        case 'tool_result': {
          tabs.clearAttention(chat, ev.call_id);
          if (ev.ok === false && ev.decision !== 'denied') {
            const target = resolveTarget(chat);
            if (target !== null) {
              tabs.setSignal(target.id, raiseError(target.getSnapshot().signal, chat));
            }
          }
          return;
        }
        case 'done': {
          // The turn ended: any attention for the chat goes, on every tab. Error and idle survive.
          tabs.clearAttention(chat);
          if (wasBusy) {
            const target = resolveTarget(chat);
            if (target !== null) {
              // No blue dot on the tab the user is looking at: the shown chat's active tab while focused.
              const looking = chat === chatIdRef.current && target.id === tabs.getSnapshot().activeId && document.hasFocus();
              if (!looking) {
                tabs.setSignal(target.id, raiseIdle(target.getSnapshot().signal, chat));
              }
            }
          }
          return;
        }
        case 'agent_control': {
          if (ev.active === true && ev.terminal !== undefined) {
            lastTerminal.current.set(chat, ev.terminal);
          }
          return;
        }
        default:
          return;
      }
    };

    // The chat's events: the agent's, and the errors (see onMessage). The hold of the terminal is fed the agent's events too.
    const handleEvent = (ev: WireEvent, chat: string) => {
      if (isSessionEvent(ev)) {
        // The terminal's own events come through handleTabEvent (see the controller); none should arrive here.
        return;
      }
      noteSignal(ev, chat, isBusy(transcriptRef.current));
      agentTarget(ev, chat)?.applyAgentEvent(ev);
      switch (ev.type) {
        case 'integration_request':
          setAgentReq((cur) => agentRequestAfter(cur, ev));
          // The agent's question is the one that counts: a consent dialog the user opened for this shell gives way to it.
          if (ev.phase === 'asking') {
            setIntegrate({ kind: 'closed' });
          }
          return;
        case 'done':
          // The turn ended: a question still waiting for an answer is closed (nobody can answer it now).
          setAgentReq((cur) => agentRequestAfter(cur, ev));
          dispatchTranscript({ type: 'agent_event', event: ev, at: Date.now() });
          // Reconcile with the status: a lost finish event leaves a stale command id holding the border on,
          // but at a local idle prompt no agent command can still be running.
          {
            const target = agentTarget(ev, chat);
            if (target !== null) {
              refreshControl(target, chat);
            }
          }
          return;
        case 'steer_injected':
          // The turn took these: their rows leave the queue, and the transcript shows them at that step (transcript.ts).
          commitQueue(removeInjected(queueRef.current, ev.ids));
          dispatchTranscript({ type: 'agent_event', event: ev, at: Date.now() });
          return;
        case 'steer_returned':
          // The turn did not take these: they are plain queued messages again, sent at the end of the turn.
          commitQueue(unsteer(queueRef.current, ev.ids));
          return;
        case 'approval_request': {
          // Every approval card names the terminal it runs on (the backend sends its id): the card shows its title.
          const terminal = ev.terminal === undefined ? null : tabs.agentLabel(ev.terminal);
          dispatchTranscript({ type: 'agent_event', event: ev, at: Date.now(), terminal: terminal ?? undefined });
          return;
        }
        default:
          dispatchTranscript({ type: 'agent_event', event: ev, at: Date.now() });
      }
    };

    // The terminal's own events. Their state is in the controller (see tabState.ts); these are what the transcript and the
    // agent's question also show.
    const handleTabEvent = (source: TabController, ev: SessionEvent) => {
      // Only the chat's own terminals reach its transcript and its question: an unassigned one's events stay out of both.
      if (!isOwnedByChat(source.getSnapshot().owner, chatIdRef.current)) {
        return;
      }
      switch (ev.type) {
        case 'state':
          // A shell that exited ends a question still waiting (see agentRequestAfter).
          setAgentReq((cur) => agentRequestAfter(cur, ev));
          return;
        case 'levels':
          // The depth ends an interactive group a level was pushed above (see transcript.ts). The same for an integration the
          // agent asked for and one the user started. The approve-all state follows the new top level.
          dispatchTranscript({ type: 'levels_changed', depth: ev.levels.length });
          refreshAutoState(chatIdRef.current);
          return;
        case 'record_finished':
          // Closes the interactive group the command opened on, if there is one (see transcript.ts).
          dispatchTranscript({ type: 'record_finished', record: ev.record });
          return;
        default:
          return;
      }
    };

    /**
     * An event of a chat that is not shown: the terminal it names is told (its border), and the chat's record takes the event
     * (see chats.ts). The strip's badges re-render and the attention toast names the chat (see backgroundAttention). A
     * question or an approval notifies once per call: the toast is the in-app path while focused, the desktop notification
     * only fires when unfocused (see notifyAttention).
     */
    const handleBackground = (ev: WireEvent, chat: string) => {
      if (isSessionEvent(ev)) {
        return;
      }
      // A chat this page closed (or never made) has no record: its late events go nowhere, signals included.
      const record = chatRecords.current.get(chat);
      if (record === undefined) {
        return;
      }
      noteSignal(ev, chat, chatBadges(record).busy);
      agentTarget(ev, chat)?.applyAgentEvent(ev);
      if (ev.type === 'done') {
        const target = agentTarget(ev, chat);
        if (target !== null) {
          refreshControl(target, chat);
        }
      }
      if (ev.type === 'approval_request') {
        if (firstAttention(`approval:${ev.call_id}`)) {
          const shownInstead = showsDisplay(ev.name, ev.reason ?? null);
          notifyAttention(chat, { type: 'approval', text: shownInstead ? (ev.display ?? ev.text) : ev.text });
        }
      } else if (ev.type === 'question_request') {
        if (firstAttention(`question:${ev.call_id}`)) {
          notifyAttention(chat, { type: 'question', text: ev.questions[0]?.question ?? '' });
        }
      }
      const terminal = ev.type === 'approval_request' && ev.terminal !== undefined ? tabs.agentLabel(ev.terminal) : null;
      chatRecords.current.set(chat, reduceBackgroundEvent(record, ev, Date.now(), terminal));
      bumpChats();
    };

    const onMessage = (msg: Incoming, eventChat: string) => {
      if (msg.kind === 'error') {
        dispatchTranscript({ type: 'notice', text: msg.message });
        return;
      }
      if (eventChat !== chatIdRef.current) {
        handleBackground(msg.event, eventChat);
        return;
      }
      handleEvent(msg.event, eventChat);
    };

    const unsubscribe = tabs.subscribeChat(onMessage);
    const unsubscribeTabs = tabs.subscribeTabEvents(handleTabEvent);
    // A webview reload (the crash fallback, or WebView2 recovering the renderer) keeps the backend's chats, while a cold
    // start has none. Re-adopt them before the terminals connect: the strip comes back, each chat's channel re-attaches
    // (so its events are not dropped) and its terminals keep the right owner. An extra chat's transcript is not replayed
    // here; its conversation stays the backend's live one. Errors are ignored: main still starts below.
    void (async () => {
      try {
        const infos = await api.listChats();
        const restored = restoredChats(infos);
        if (restored.order.length > 0) {
          for (const [id, record] of restored.records) {
            if (!chatRecords.current.has(id)) {
              chatRecords.current.set(id, record);
            }
          }
          // The shown main chat's transcript is live, not taken from its record: seed its compaction phase here too.
          if (chatIdRef.current === CHAT_ID) {
            const mainInfo = infos.find((i) => i.id === CHAT_ID);
            const seed = mainInfo === undefined ? null : restoredCompactionEvent(mainInfo);
            if (seed !== null) {
              dispatchTranscript({ type: 'agent_event', event: seed });
            }
          }
          // A chat made while this read was in flight is kept after the restored ones. Its freed slots collapse, as before.
          setChatSlots((slots) => [...restored.order, ...slots.filter((id): id is string => id !== null && !restored.order.includes(id))]);
          bumpChats();
          // main attaches with the first terminal; every other chat attaches now, before the tabs connect.
          await Promise.all(
            restored.order.filter((id) => id !== CHAT_ID).map((id) => tabs.ensureChatAttached(id).catch(reportError)),
          );
        }
      } catch {
        // No chats to restore: a cold start, or the backend is not up yet. main still starts below.
      }
      // Reads the backend's terminals and connects them (see TabManager.start). The status is the active terminal's.
      try {
        const status = await tabs.start();
        const active = tabs.active;
        if (status !== null && active !== null) {
          applyStatus(status, active);
          void restoreLast(status);
        }
        await tabs.active?.fitToContainer();
      } catch (e) {
        reportError(e);
      }
    })();
    return () => {
      unsubscribe();
      unsubscribeTabs();
    };
  }, [applyStatus, refreshAutoState, refreshControl]);

  // The active terminal changed (a switch, a new one, a close). The new one is fitted to its host; it takes the keys unless
  // the focus is in the tab strip, where the arrow keys move it.
  useEffect(() => {
    if (!document.activeElement?.closest('.term-tabs')) {
      tab.focus();
    }
    void tab.fitToContainer();
  }, [tab]);

  // Focus follows the shell's end, not its commands (see focusAfter): the bar takes it when the shell exits, the
  // terminal when a new one starts.
  useEffect(() => {
    const target = focusAfter(prevEffective.current, effective);
    prevEffective.current = effective;
    if (target === 'xterm') {
      tab.focus();
    } else if (target === 'bar') {
      setFocusToken((t) => t + 1);
    }
  }, [effective]);

  // The panel closes while a full-screen program runs and opens again when it ends (see altPanel.ts). A user action in
  // that run goes through userPanel instead, and takes control of the panel.
  useEffect(() => {
    const step = altPanelStep(altPanel.current, { type: 'state', state: effective, open: layoutRef.current.open });
    altPanel.current = step.state;
    if (step.open !== null) {
      // Focus inside the panel would fall to <body> when it hides, and the full-screen program would lose the keys.
      if (step.open === false && panelRef.current?.contains(document.activeElement)) tab.focus();
      dispatchPanel({ type: 'open', open: step.open });
    }
  }, [effective]);

  // Saved on every change. A drag saves on each move; the write is a few hundred bytes. The UI state file gets the same
  // change, debounced (see uiSaver). While the panel is hidden for a full-screen program, the saved open state is the user's
  // (see layoutToSave), so the hiding is never saved as their choice.
  useEffect(() => {
    const saved = layoutToSave(panel, altPanel.current);
    savePanelLayout(saved, defaultSizeStorage());
    persist(panelPatch(saved));
  }, [panel]);

  // Refits the terminal once a dock change, a rail change or a drag's end is on screen. The fit reads the settled size
  // of .term-host. The ResizeObserver on .term-host refits too (with its own debounce); this one makes the final fit
  // land on the final layout. Runs after React has committed the change, so it never measures the old layout.
  useEffect(() => {
    const frame = requestAnimationFrame(() => void tab.fitToContainer());
    return () => cancelAnimationFrame(frame);
  }, [panel.dock, panel.open, settle]);

  // Ctrl+Shift+A (Cmd+Shift+A) focuses the agent bar, from anywhere it is offered. The app hotkeys (find, clear, zoom,
  // settings; see appHotkeys.ts for the Cmd keys on macOS and the Ctrl keys elsewhere) are handled here too. Capture
  // phase, so xterm does not also get the key, and a handled key is stopped here so it never reaches the PTY.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // While the AI settings are open they own the keyboard: only their own hotkey is taken here, so no shortcut reaches
      // the terminal or moves focus out of the dialog.
      if (settingsOpenRef.current) {
        const hotkey = appHotkeyFor(e);
        if (hotkey === 'settings') {
          e.preventDefault();
          e.stopPropagation();
        } else if (hotkey === 'find' || hotkey === 'find-terminal') {
          // No find while the settings are open, but the browser's own find never shows.
          e.preventDefault();
        }
        return;
      }
      if (isFocusBarHotkey(e)) {
        e.preventDefault();
        e.stopPropagation();
        // A side panel collapsed to the rail opens first. Both state changes land in one render, so the input is
        // visible when the focus effect in InputBar runs.
        const { open } = layoutRef.current;
        if (!open) {
          userPanel({ type: 'open', open: true });
        }
        const { bar } = routeRef.current;
        if (bar !== 'exited') {
          if (bar === 'collapsed') {
            setBarOpen(true);
          }
          setFocusToken((t) => t + 1);
        }
        return;
      }
      // Ctrl+A (Cmd+A) outside a field selects the focus zone's text, never the whole page. The terminal keeps its key.
      if (isSelectAllKey(e)) {
        const el = e.target instanceof Element ? e.target : null;
        const zone = selectAllTarget({
          editable: isEditableElement(el),
          inTerminal: el?.closest('.xterm') != null,
          inAgentPanel: el?.closest('.agent-panel') != null,
        });
        if (zone !== null) {
          e.preventDefault();
          if (zone === 'terminal') {
            tabs.active?.term.selectAll();
          } else {
            selectContentsOf(document.querySelector('.transcript-body'));
          }
          return;
        }
      }
      // In the terminal, off macOS, plain Ctrl+F is the shell's (see appHotkeys.ts); Ctrl+Shift+F still finds.
      const inTerminal = e.target instanceof Element && e.target.closest('.xterm') != null;
      const app = appHotkeyFor(e, undefined, inTerminal);
      if (app === null) {
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      switch (app) {
        case 'find': {
          // Cmd+F / Ctrl+F finds in the zone that has focus. Each zone's find is opened or, when open, its input is focused.
          const active = document.activeElement;
          if (findZone({ inAgentPanel: active?.closest('.agent-panel') != null }) === 'chat') {
            if (!active?.closest('.chat-find')) {
              chatFindOrigin.current = active;
            }
            setChatFindOpen(true);
            setChatFindToken((t) => t + 1);
          } else {
            setFindOpen(true);
            setFindToken((t) => t + 1);
          }
          return;
        }
        case 'find-terminal':
          setFindOpen(true);
          setFindToken((t) => t + 1);
          return;
        case 'clear':
          // Clears the scrollback locally; at the prompt Ctrl-L goes through the same route as typed keys (see clear.ts).
          tabs.active?.clear(effectiveRef.current, (data) => {
            const id = tabs.active?.id;
            if (id !== undefined) handleTerminalInput(id, data);
          });
          return;
        case 'zoom-in':
          tabs.zoomFont('in');
          return;
        case 'zoom-out':
          tabs.zoomFont('out');
          return;
        case 'zoom-reset':
          tabs.zoomFont('reset');
          return;
        case 'settings':
          openSettings();
          return;
        case 'new-tab': {
          // At the cap the strip's "+" is already disabled: the hotkey gets the same refusal as a muted notice.
          const refusal = tabCreateRefusal(tabs.getSnapshot().ids.length);
          if (refusal !== null) {
            dispatchTranscript({ type: 'notice', text: refusal, muted: true });
          } else {
            void tabs.createTab(newTabsVisibleRef.current, chatIdRef.current);
          }
          return;
        }
        case 'close-tab': {
          const { ids, activeId } = tabs.getSnapshot();
          if (activeId === null) {
            return;
          }
          // The last terminal never closes (its menu item is disabled): the hotkey gets a muted notice instead.
          const refusal = tabCloseRefusal(ids.length);
          if (refusal !== null) {
            dispatchTranscript({ type: 'notice', text: refusal, muted: true });
          } else {
            void tabs.close(activeId);
          }
          return;
        }
        case 'next-tab':
        case 'prev-tab': {
          // The strip's own arrow keys (see TabStrip): the same wrap-around, on the registry's order.
          const { ids, activeId } = tabs.getSnapshot();
          const next = activeId === null ? null : nextTabId(ids, activeId, app === 'next-tab' ? 'ArrowRight' : 'ArrowLeft');
          if (next !== null) {
            tabs.setActive(next);
          }
          return;
        }
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, []);

  // While settings.json cannot be used, returning to the window reads it again, so a file fixed by hand is picked up. Not
  // while it is ok, and not for last good: the backend leaves that only by a Reload.
  const settingsKind = recoveryKind(settingsState);
  useEffect(() => {
    if (settingsKind === 'ok') {
      return;
    }
    const onFocus = () => refreshSettingsState();
    const onVisibility = () => {
      if (document.visibilityState === 'visible') {
        refreshSettingsState();
      }
    };
    window.addEventListener('focus', onFocus);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      window.removeEventListener('focus', onFocus);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [settingsKind, refreshSettingsState]);

  // Replies also come from hidden tabs and while the agent holds keyboard control.
  const handleTerminalInput = useCallback((id: string, data: string) => {
    if (routeTerminalInput(data, id === tabs.active?.id, routeRef.current.keys === 'pty')) {
      api.writeUser(id, data).catch(reportError);
    }
  }, []);

  const closeFind = () => {
    setFindOpen(false);
    tab.focus();
  };

  // Esc in the chat find: closes it and gives focus back to where it was opened from. The terminal find is not touched.
  const closeChatFind = () => {
    setChatFindOpen(false);
    const origin = chatFindOrigin.current;
    chatFindOrigin.current = null;
    if (origin instanceof HTMLElement && origin.isConnected) {
      origin.focus();
    }
  };

  // The context menu's find items: the same as Ctrl+Shift+F, and Ctrl+F in the agent panel (see the keydown listener).
  const openTerminalFind = () => {
    setFindOpen(true);
    setFindToken((t) => t + 1);
  };

  const openChatFind = () => {
    const active = document.activeElement;
    if (!active?.closest('.chat-find')) {
      chatFindOrigin.current = active;
    }
    setChatFindOpen(true);
    setChatFindToken((t) => t + 1);
  };

  const sendRaw = (text: string) => {
    api.writeUser(tab.id, text).catch(reportError);
  };

  const sendAgent = async (chat: string, text: string, attachments: AttachmentInput[]): Promise<string | null> => {
    // Refused while a switch is in flight: the text stays in the bar, and nothing lands in the conversation being switched to.
    if (switching.current) {
      return SEND_WHILE_SWITCHING_NOTICE;
    }
    dropSuggestions();
    // A message is a new turn: what was saved for the reply before it no longer follows the chat.
    forgetLiveSuggestions();
    epoch.current += 1;
    clientIds.current += 1;
    const clientId = clientIds.current;
    // Added before the call, so the user's line lands above the agent's replies.
    dispatchTranscript({ type: 'user_sent', clientId, text, attachments: userAttachments(attachments) });
    pendingOps.current += 1;
    // A send starts a turn: the chat's old signals go, and the last terminal is forgotten.
    // Before the call: the backend accepts the message and events can arrive before it resolves.
    tabs.clearSignalsForChat(chat);
    lastTerminal.current.delete(chat);
    try {
      await api.agentMessage(chat, text, attachments);
      return null;
    } catch (e) {
      const message = errorText(e);
      dispatchTranscript({ type: 'user_failed', clientId, message });
      return message;
    } finally {
      pendingOps.current -= 1;
    }
  };

  /** Replaces the queue: the state for the render, and the ref for the steps that run outside it. */
  const commitQueue = (next: QueuedMessage[]) => {
    queueRef.current = next;
    setQueue(next);
  };

  /** The suggestions no longer follow the reply: they are cleared, and a request in flight is stale (its result is dropped). */
  const dropSuggestions = () => {
    suggestGen.current += 1;
    suggestAgain.current = false;
    setSuggestions([]);
  };

  /** The live conversation's saved suggestions are removed: a turn started, so they no longer follow the chat. */
  const forgetLiveSuggestions = () => {
    if (conversationRef.current !== null) {
      forgetSuggestions(cacheStorage, conversationRef.current);
    }
  };

  /** The conversation changed: what is queued was for the old one, so it is dropped rather than sent into the new one. */
  const clearQueue = () => {
    queueGen.current += 1;
    commitQueue([]);
    dropSuggestions();
  };

  /**
   * Takes what is queued back into the input (a Stop, a restart): nothing is sent. InputBar restores it when the tick moves,
   * so the queue's messages come back as an unqueue does, with their files.
   */
  const returnQueued = () => {
    if (queueRef.current.length === 0) {
      return;
    }
    returned.current = [...returned.current, ...queueRef.current];
    commitQueue([]);
    setRestoreTick((t) => t + 1);
  };

  /** The messages returned for the input to restore (see returnQueued). Read once. */
  const takeReturned = (): QueuedMessage[] => {
    const items = returned.current;
    returned.current = [];
    return items;
  };

  /**
   * Asks the backend to cancel the running turn, then reads the status again. If the backend is already idle, the busy
   * state follows it (applyStatus), so a turn the UI thought was running cannot stay busy.
   */
  const cancelRunning = () => {
    const chat = chatIdRef.current;
    api.cancelAgent(chat).catch(reportError).then(() => refreshStatus(chat));
  };

  /**
   * Waits until the backend's turn slot is free. `done` is emitted before the slot is released (see refreshControl), so a
   * send right after it can be refused. Polls the status; after QUEUE_SLOT_WAIT_MS it gives up waiting, and the send goes
   * anyway (a refusal then puts the messages back in the queue).
   */
  const waitForSlot = async (chat: string): Promise<void> => {
    const deadline = Date.now() + QUEUE_SLOT_WAIT_MS;
    for (;;) {
      try {
        const status = await api.getStatus(chat);
        if (!status.agent_busy) {
          return;
        }
      } catch {
        return;
      }
      if (Date.now() >= deadline) {
        return;
      }
      await new Promise((resolve) => setTimeout(resolve, QUEUE_SLOT_POLL_MS));
    }
  };

  /**
   * Sends what is queued, once a turn has ended: all of it as one message, or the first message in `one` mode. The
   * queue is read after the slot wait, so a message removed meanwhile is not sent. A refused send puts the messages back
   * at the front of the queue (no retry; the user sees the queue and the error in the transcript). One drain at a time.
   */
  const drainQueue = async () => {
    const chat = chatIdRef.current;
    // While a conversation is being switched, the queue is left alone: the switch clears it (clearQueue) when it lands.
    if (draining.current || switching.current) {
      return;
    }
    draining.current = true;
    pendingOps.current += 1;
    const gen = queueGen.current;
    try {
      await waitForSlot(chat);
      if (queueGen.current !== gen) {
        return;
      }
      const pending = queueRef.current;
      const { send, rest } = drainBatch(pending, queueMode);
      if (send === null) {
        return;
      }
      const taken = pending.slice(0, pending.length - rest.length);
      commitQueue(rest);
      const err = await sendAgent(chat, send.text, send.attachments);
      if (err !== null && queueGen.current === gen) {
        commitQueue([...taken, ...queueRef.current]);
      }
    } finally {
      draining.current = false;
      pendingOps.current -= 1;
      // A turn ended while this drain was running (its `done` can come before the send returns): the edge was not drained then.
      if (drainAgain.current) {
        drainAgain.current = false;
        if (queueRef.current.length > 0) {
          void drainQueue();
        }
      }
    }
  };

  /**
   * Asks for follow-up prompts for the reply that just ended. Read-only on the backend: it never touches busy, the
   * transcript or the queue. Errors are dropped silently, so a failed request shows nothing. One at a time: a request
   * asked for while one runs is run once more after it, unless the agent is busy or something is queued by then.
   */
  const requestSuggestions = async (): Promise<void> => {
    const chat = chatIdRef.current;
    if (suggesting.current) {
      suggestAgain.current = true;
      return;
    }
    suggesting.current = true;
    const gen = suggestGen.current;
    const conversation = conversationRef.current;
    try {
      const result = await api.suggestPrompts(chat);
      const shown = acceptSuggestions(result, { current: suggestGen.current === gen, busy: isBusy(transcriptRef.current) });
      setSuggestions(shown);
      // Kept under the conversation they were asked in, for its tail as it is now (see conversationCache.ts). A result shown
      // only when that conversation is still the live one.
      if (shown.length > 0 && conversation !== null && conversationRef.current === conversation) {
        saveSuggestions(cacheStorage, conversation, shown, transcriptSig(transcriptRef.current.items));
      }
    } catch {
      // Nothing to show: the input bar keeps its plain look.
    } finally {
      suggesting.current = false;
      if (suggestAgain.current) {
        suggestAgain.current = false;
        if (!isBusy(transcriptRef.current) && queueRef.current.length === 0) {
          void requestSuggestions();
        }
      }
    }
  };

  /** A suggested prompt was clicked: it is sent as a plain message, the same as a typed one but not through the command parser. */
  const sendSuggestion = (text: string) => {
    void sendAgent(chatIdRef.current, text, []);
  };

  /**
   * Offers a queued message to the running turn (steer_message): it goes in at the agent's next step. Accepted: the row is
   * marked steered. Refused or failed: the row stays a plain queued message, sent at the end of the turn as before (a
   * failure is not shown here; a send that really fails shows its error when it is sent). The row may be gone by the
   * answer (injected, withdrawn, restored by Stop): markSteered then changes nothing.
   */
  const steerQueued = (chat: string, id: number, text: string, attachments: AttachmentInput[]) => {
    api.steerMessage(chat, id, text, attachments, queueMode).then(
      (accepted) => {
        if (accepted) {
          commitQueue(markSteered(queueRef.current, id));
        }
      },
      () => undefined,
    );
  };

  /**
   * Takes a steered message back (withdraw_steer). The turn decides: if it was still waiting, the row goes and its text
   * comes back into the input, as an unqueue does. If the turn already took it, nothing is done here: steer_injected
   * removes the row. A failed call leaves the row as it is.
   */
  const withdrawSteered = async (id: number): Promise<void> => {
    const chat = chatIdRef.current;
    // Counted until the queue is updated below: a switch waits for it (the row is the shown chat's).
    pendingOps.current += 1;
    const waiting = await api.withdrawSteer(chat, id).then(
      (w) => {
        pendingOps.current -= 1;
        return w;
      },
      (e: unknown) => {
        pendingOps.current -= 1;
        reportError(e);
        return null;
      },
    );
    if (waiting === null) {
      return;
    }
    const { queue: next, removed } = takeWithdrawn(queueRef.current, id, waiting);
    if (removed !== null) {
      commitQueue(next);
      // Restored the way a Stop restores the queue: the input takes it on the tick (see InputBar's restoreTick).
      returned.current = [...returned.current, removed];
      setRestoreTick((t) => t + 1);
    }
  };

  /** Takes a queued message back, for the input to restore. Null when it is no longer queued, or when it is steered (withdrawSteered asks the turn first). */
  const unqueue = (id: number): QueuedMessage | null => {
    if (queueRef.current.some((q) => q.id === id && q.steered === true)) {
      void withdrawSteered(id);
      return null;
    }
    const { queue: next, removed } = removeQueued(queueRef.current, id);
    if (removed !== null) {
      commitQueue(next);
    }
    return removed;
  };

  /** The queue mode is applied at once and saved with the UI state. */
  const setQueueModeSetting = (mode: QueueMode) => {
    setQueueMode(mode);
    persist(queueModePatch(mode));
  };

  /** The reasoning setting is applied at once and saved with the UI state. */
  const setThinkingModeSetting = (mode: ThinkingMode) => {
    setThinkingMode(mode);
    persist(thinkingModePatch(mode));
  };

  /** The suggest-prompts setting is applied at once and saved. Turning it off drops what is shown or in flight, and what was saved. */
  const setSuggestPromptsSetting = (on: boolean) => {
    dropSuggestions();
    if (!on) {
      forgetAllSuggestions(cacheStorage);
    }
    setSuggestPrompts(on);
    persist(suggestPromptsPatch(on));
  };

  /** The notifications setting is applied at once and saved with the UI state. */
  const setNotificationsSetting = (on: boolean) => {
    setNotifications(on);
    persist(notificationsPatch(on));
  };

  /** The developer (layout inspector) setting is applied at once and saved with the UI state. */
  const setDevtoolsSetting = (on: boolean) => {
    setDevtools(on);
    persist(devtoolsPatch(on));
  };

  /** The new-tabs setting is applied at once and saved with the UI state. It only affects tabs made from now on. */
  const setNewTabsVisibleSetting = (on: boolean) => {
    setNewTabsVisible(on);
    persist(newTabsVisiblePatch(on));
  };

  // The chats. The shown chat's state is live (above); the others are records (chats.ts). A swap moves the state; the busy-edge
  // effects below skip it (see `swapping`).

  /**
   * Makes `target` the shown chat, with no checks (see switchChat). The shown chat's state goes into its record when `keep`
   * (a chat being closed keeps none). The target's record becomes the live state in one render. `swapping` stays set until
   * that render's effects have run, so they skip the swap. The target's status is read again after it.
   */
  const swapTo = (target: string, keep: boolean) => {
    const from = chatIdRef.current;
    const next = chatRecords.current.get(target);
    if (next === undefined || target === from) {
      return;
    }
    if (keep) {
      chatRecords.current.set(from, {
        transcript: transcriptRef.current,
        conversationId: conversationRef.current,
        queue: queueRef.current,
        agentReq,
        autoApprove,
        autoSuspended,
      });
    } else {
      chatRecords.current.delete(from);
    }
    swapping.current = true;
    // Whatever was waiting on the old chat's queue or epoch is stale now.
    epoch.current += 1;
    queueGen.current += 1;
    chatIdRef.current = target;
    transcriptRef.current = next.transcript;
    conversationRef.current = next.conversationId;
    queueRef.current = next.queue;
    dispatchTranscript({ type: 'replace', transcript: next.transcript });
    setChatId(target);
    setConversationId(next.conversationId);
    commitQueue(next.queue);
    setAgentReq(next.agentReq);
    setAutoApprove(next.autoApprove);
    setAutoSuspended(next.autoSuspended);
    // Suggestions are not kept per chat: the shown chat's saved ones come back through its conversation (see the effect below).
    dropSuggestions();
    bumpChats();
    refreshStatus(target);
    refreshAutoState(target);
  };

  /** Shows another chat. Refused (a notice; the text stays in the bar) while a side command, a switch or a send is in flight. */
  const switchChat = (target: string) => {
    if (target === chatIdRef.current) {
      return;
    }
    const refusal = chatSwitchRefusal({ sideBusy: sideBusyRef.current, switching: switching.current, pending: pendingOps.current > 0 });
    if (refusal !== null) {
      dispatchTranscript({ type: 'notice', text: refusal, muted: true });
      return;
    }
    swapTo(target, true);
  };
  // The latest switchChat, for a step that runs after an await (newChat): its closure then holds the state as it is now.
  const switchLatest = useRef(switchChat);
  useEffect(() => {
    switchLatest.current = switchChat;
  });

  /** New chat: a chat with no terminal and no conversation yet, shown at once. Refused where a switch is. */
  const newChat = async () => {
    const refusal = chatSwitchRefusal({ sideBusy: sideBusyRef.current, switching: switching.current, pending: pendingOps.current > 0 });
    if (refusal !== null) {
      dispatchTranscript({ type: 'notice', text: refusal, muted: true });
      return;
    }
    let id: string;
    try {
      id = await tabs.createChat();
    } catch (e) {
      reportError(e);
      return;
    }
    chatRecords.current.set(id, emptyRecord());
    setChatSlots((slots) => placeChat(slots, id));
    bumpChats();
    switchLatest.current(id);
  };

  /**
   * Closes a chat: the backend ends it and frees its terminals, which are read again. Refused while it runs, or while a
   * command is in flight in the shown chat. The last chat never closes. Closing the shown chat shows its neighbour.
   */
  const closeChat = async (id: string) => {
    const shown = id === chatIdRef.current;
    const busy = shown ? isBusy(transcriptRef.current) || sideBusyRef.current : chatBadges(chatRecords.current.get(id) ?? emptyRecord()).busy;
    const refusal =
      chatCloseRefusal(chatLabel(chatSlots, id), { count: liveIds.length, busy }) ??
      (shown ? chatSwitchRefusal({ sideBusy: false, switching: switching.current, pending: pendingOps.current > 0 }) : null);
    if (refusal !== null) {
      dispatchTranscript({ type: 'notice', text: refusal, muted: true });
      return;
    }
    try {
      await api.closeChat(id);
    } catch (e) {
      reportError(e);
      return;
    }
    // The chat is gone on the backend: a terminal restart must not attach it again.
    tabs.forgetChat(id);
    tabs.clearSignalsForChat(id);
    lastTerminal.current.delete(id);
    // Still the shown chat only if the user has not switched away while the close was in flight.
    const next = nextActiveAfterClose(liveIds, id);
    if (chatIdRef.current === id && next !== null) {
      swapTo(next, false);
    }
    chatRecords.current.delete(id);
    setChatSlots((slots) => releaseChat(slots, id));
    bumpChats();
    // The backend unassigned the chat's terminals: the owners are read again.
    tabs.refresh().catch(reportError);
  };

  // Clears the agent's conversation. Refused while the agent is busy or a side command runs (the button is also disabled then),
  // before the backend is asked. On error the reason is shown in the transcript, and the conversation stays as it was.
  const newConversation = () => {
    const chat = chatIdRef.current;
    const refusal = switchRefusal({ busy: isBusy(transcriptRef.current), sideBusy, switching: switching.current });
    if (refusal !== null) {
      dispatchTranscript({ type: 'notice', text: refusal });
      return;
    }
    switching.current = true;
    epoch.current += 1;
    api.newConversation(chat)
      .then(
        () => {
          clearQueue();
          dispatchTranscript({ type: 'conversation_reset' });
          tabs.clearSignalsForChat(chat);
          lastTerminal.current.delete(chat);
          // The new conversation has a new id, which the history view marks as current. Read before the switch ends.
          return refreshStatus(chat);
        },
        (e) => dispatchTranscript({ type: 'notice', text: errorText(e) }),
      )
      .finally(() => {
        switching.current = false;
      });
  };

  /** Opens the agent panel on the chat view and moves focus to the bar. */
  const showChat = () => {
    userPanel({ type: 'open', open: true });
    setPanelBody('chat');
    setFocusToken((t) => t + 1);
  };

  /** The `/history` command. It opens the panel if collapsed and shows History; unlike the button it never toggles it closed. */
  const showHistory = () => {
    if (!panel.open) {
      userPanel({ type: 'open', open: true });
    }
    // Remount, so the search field takes focus even when History is already shown.
    setHistoryKey((k) => k + 1);
    setPanelBody('history');
  };

  /**
   * Switches to a conversation the backend already adopted (`/compact`, `/fork`): the loaded messages, todos and
   * context become the live transcript at once. Never `openConversation`: that would reload from the store and race
   * a send, while this result is already the backend's live state.
   */
  const applyLoaded = (chat: string, loaded: LoadedConversation) => {
    epoch.current += 1;
    clearQueue();
    dispatchTranscript({ type: 'conversation_loaded', messages: loaded.messages, todos: loaded.todos, context: loaded.context });
    setConversationId(loaded.id);
    setPanelBody('chat');
    // `/compact` and `/fork` switch to a new conversation: the old chat's signals go with it.
    tabs.clearSignalsForChat(chat);
    lastTerminal.current.delete(chat);
    refreshStatus(chat);
  };

  /**
   * Runs a parsed slash command. `handled` means a local action ran (nothing is sent); `send` means the expanded
   * text goes to the agent as a normal user message; `unknown` means the name is not a command, so the original
   * text goes to the agent. Built-ins win over custom commands of the same name.
   */
  const runCommand = async (
    name: string,
    args: string,
    original: string,
  ): Promise<{ kind: 'send'; text: string } | { kind: 'handled' } | { kind: 'unknown' }> => {
    const chat = chatIdRef.current;
    const builtin = findBuiltin(name);
    // Not a built-in: fetch the catalog fresh (the cwd can change) and expand the template.
    if (builtin === null) {
      let catalog;
      try {
        catalog = await api.listCommands(tab.id);
      } catch {
        // The lookup failed: send the original text rather than swallow it.
        return { kind: 'send', text: original };
      }
      const cmd = catalog.commands.find((c) => c.name === name);
      if (cmd === undefined) {
        return { kind: 'unknown' };
      }
      return { kind: 'send', text: expandTemplate(cmd.template, args) };
    }
    switch (builtin.name) {
      case 'help': {
        loadHelp();
        setHelpOpen(true);
        return { kind: 'handled' };
      }
      case 'new': {
        newConversation();
        return { kind: 'handled' };
      }
      case 'stop': {
        // A side command holds no shell command: cancel it without touching the terminal.
        if (sideBusy) {
          cancelRunning();
          return { kind: 'handled' };
        }
        if (!isBusy(transcriptRef.current)) {
          dispatchTranscript({ type: 'notice', text: 'No turn is running.', muted: true });
          return { kind: 'handled' };
        }
        cancelRunning();
        // Queued messages come back into the input, not sent. This runs after the bar clears the typed "/stop" (it is still
        // in the bar until this returns), so the restored text is not lost with it.
        setTimeout(returnQueued, 0);
        // ^C only when the agent holds the shell, so stopping a thinking/waiting turn never kills the
        // user's own foreground process.
        if (!locked && borderActive(agentControl)) {
          sendRaw(CTRL_C);
        }
        return { kind: 'handled' };
      }
      case 'model': {
        // Bare `/model` opens Settings; with an argument the default model is switched.
        if (args === '') {
          openSettingsForModel();
          return { kind: 'handled' };
        }
        try {
          const view = await api.getSettings();
          const options: ModelChoice[] = view.settings.providers.flatMap((p) =>
            p.models.map((m) => ({
              ref: { provider_id: p.id, model_id: m.id },
              label: `${p.name} · ${m.id}`,
              provider: p.name,
              variants: effectiveVariants(m).map((v) => ({ id: v.id, label: v.label })),
            })),
          );
          const matched = matchModel(options, args);
          if (matched.status === 'match') {
            await api.setDefaultModel(matched.choice.ref);
            refreshStatus(chat);
            refreshSettingsState();
            const variant = matched.choice.ref.variant ?? null;
            dispatchTranscript({
              type: 'notice',
              text: `Default model: ${matched.choice.label}${variant ? `#${variant}` : ''}.`,
              muted: true,
            });
          } else if (matched.status === 'ambiguous') {
            const list = matched.candidates
              .slice(0, 8)
              .map((c) => `${c.ref.provider_id}/${c.ref.model_id}${c.ref.variant ? `#${c.ref.variant}` : ''}`)
              .join(', ');
            dispatchTranscript({ type: 'notice', text: `Multiple models match "${args}": ${list}.`, muted: true });
          } else if (matched.variants.length > 0) {
            const { base, variant } = splitModelVariant(args);
            dispatchTranscript({
              type: 'notice',
              text: `No variant "${variant ?? ''}" on "${base}". Available: ${matched.variants.slice(0, 8).join(', ')}.`,
              muted: true,
            });
          } else {
            const list = options
              .slice(0, 8)
              .map((c) => `${c.ref.provider_id}/${c.ref.model_id}`)
              .join(', ');
            dispatchTranscript({
              type: 'notice',
              text: options.length === 0 ? `No model matches "${args}".` : `No model matches "${args}". Available: ${list}.`,
              muted: true,
            });
          }
        } catch (e) {
          dispatchTranscript({ type: 'notice', text: errorText(e) });
        }
        return { kind: 'handled' };
      }
      case 'export': {
        try {
          const md = await api.exportConversation(chat);
          if (md.trim() === '') {
            dispatchTranscript({ type: 'notice', text: 'There is nothing to export yet.', muted: true });
            return { kind: 'handled' };
          }
          const ok = await copyText(md, { clipboard: navigator.clipboard ?? undefined, document });
          dispatchTranscript({
            type: 'notice',
            text: ok
              ? `Copied the conversation to the clipboard (${md.length} characters).`
              : 'Could not copy the conversation to the clipboard.',
            ...(ok ? { muted: true } : {}),
          });
        } catch (e) {
          dispatchTranscript({ type: 'notice', text: errorText(e) });
        }
        return { kind: 'handled' };
      }
      case 'plan':
        return { kind: 'send', text: expandTemplate(PLAN_TEMPLATE, args) };
      case 'review':
        return { kind: 'send', text: expandTemplate(REVIEW_TEMPLATE, args) };
      case 'init':
        return { kind: 'send', text: expandTemplate(INIT_TEMPLATE, args) };
      case 'context': {
        dispatchTranscript({ type: 'notice', text: renderContext(transcriptRef.current.context), muted: true });
        return { kind: 'handled' };
      }
      case 'history': {
        showHistory();
        return { kind: 'handled' };
      }
      case 'rename': {
        // With no title the agent suggests one: a side call outside a turn, never stored. Only the notices below
        // reach the transcript.
        if (args === '') {
          if (conversationId === null) {
            dispatchTranscript({ type: 'notice', text: 'There is no conversation to rename yet.', muted: true });
            return { kind: 'handled' };
          }
          if (sideBusy) {
            dispatchTranscript({ type: 'notice', text: 'A side command is still running. Wait for it to finish, or stop it first.', muted: true });
            return { kind: 'handled' };
          }
          if (isBusy(transcriptRef.current)) {
            dispatchTranscript({ type: 'notice', text: 'The agent is busy. Wait for the turn to finish, or stop it first.', muted: true });
            return { kind: 'handled' };
          }
          setSideBusy(true);
          dispatchTranscript({ type: 'notice', text: 'Naming the conversation...', muted: true });
          try {
            const name = await api.suggestName(chat);
            const meta = await api.renameConversation(conversationId, name);
            setHistoryKey((k) => k + 1);
            dispatchTranscript({ type: 'notice', text: `Renamed the conversation to "${meta.title}".`, muted: true });
          } catch (e) {
            dispatchTranscript({ type: 'notice', text: errorText(e) });
          } finally {
            setSideBusy(false);
          }
          return { kind: 'handled' };
        }
        if (conversationId === null) {
          dispatchTranscript({ type: 'notice', text: 'There is no conversation to rename yet.', muted: true });
          return { kind: 'handled' };
        }
        try {
          const meta = await api.renameConversation(conversationId, args);
          setHistoryKey((k) => k + 1);
          dispatchTranscript({ type: 'notice', text: `Renamed the conversation to "${meta.title}".`, muted: true });
        } catch (e) {
          dispatchTranscript({ type: 'notice', text: errorText(e) });
        }
        return { kind: 'handled' };
      }
      case 'btw': {
        // A side question: one model call outside a turn. The answer is only a muted notice, never stored.
        if (sideBusy) {
          dispatchTranscript({ type: 'notice', text: 'A side command is still running. Wait for it to finish, or stop it first.', muted: true });
          return { kind: 'handled' };
        }
        if (isBusy(transcriptRef.current)) {
          dispatchTranscript({ type: 'notice', text: 'The agent is busy. Wait for the turn to finish, or stop it first.', muted: true });
          return { kind: 'handled' };
        }
        if (args === '') {
          dispatchTranscript({ type: 'notice', text: 'Usage: /btw <question>.', muted: true });
          return { kind: 'handled' };
        }
        setSideBusy(true);
        try {
          const answer = await api.askBtw(chat, args);
          dispatchTranscript({ type: 'notice', text: `Side note:\n${answer}`, muted: true });
        } catch (e) {
          dispatchTranscript({ type: 'notice', text: errorText(e) });
        } finally {
          setSideBusy(false);
        }
        return { kind: 'handled' };
      }
      case 'compact': {
        // Summarize the conversation into a new one and switch to it atomically. The old one stays in history.
        if (sideBusy) {
          dispatchTranscript({ type: 'notice', text: 'A side command is still running. Wait for it to finish, or stop it first.', muted: true });
          return { kind: 'handled' };
        }
        if (isBusy(transcriptRef.current)) {
          dispatchTranscript({ type: 'notice', text: 'The agent is busy. Wait for the turn to finish, or stop it first.', muted: true });
          return { kind: 'handled' };
        }
        if (args !== '') {
          dispatchTranscript({ type: 'notice', text: 'Usage: /compact takes no arguments.', muted: true });
          return { kind: 'handled' };
        }
        setSideBusy(true);
        dispatchTranscript({ type: 'notice', text: 'Compacting the conversation...', muted: true });
        try {
          applyLoaded(chat, await api.compactConversation(chat));
          dispatchTranscript({ type: 'notice', text: 'Compacted into a new conversation.', muted: true });
        } catch (e) {
          dispatchTranscript({ type: 'notice', text: errorText(e) });
        } finally {
          setSideBusy(false);
        }
        return { kind: 'handled' };
      }
      case 'fork': {
        // Copy the conversation into a new one and switch to it atomically. The old one stays untouched.
        if (sideBusy) {
          dispatchTranscript({ type: 'notice', text: 'A side command is still running. Wait for it to finish, or stop it first.', muted: true });
          return { kind: 'handled' };
        }
        if (isBusy(transcriptRef.current)) {
          dispatchTranscript({ type: 'notice', text: 'The agent is busy. Wait for the turn to finish, or stop it first.', muted: true });
          return { kind: 'handled' };
        }
        if (args !== '') {
          dispatchTranscript({ type: 'notice', text: 'Usage: /fork takes no arguments.', muted: true });
          return { kind: 'handled' };
        }
        setSideBusy(true);
        try {
          applyLoaded(chat, await api.forkConversation(chat));
          dispatchTranscript({ type: 'notice', text: 'Forked into a new conversation.', muted: true });
        } catch (e) {
          dispatchTranscript({ type: 'notice', text: errorText(e) });
        } finally {
          setSideBusy(false);
        }
        return { kind: 'handled' };
      }
      default:
        return { kind: 'unknown' };
    }
  };

  /**
   * The bar's send: while a side command runs, every send is refused with an error so the InputBar keeps the text.
   * Otherwise a slash command runs locally or expands into a user message, anything else (including unknown
   * `/...`) is sent as it was typed. Template commands send the expanded text, so that is what the transcript and
   * the stored history hold.
   */
  const onAgent = async (text: string, attachments: AttachmentInput[]): Promise<string | null> => {
    const chat = chatIdRef.current;
    if (sideBusy) {
      return 'A side command is still running.';
    }
    // While a turn runs, a plain message (or an unknown `/...`, which is one) waits in the queue instead of being refused.
    // Read again after any await: the turn may have ended meanwhile.
    const queueIt = (queued: string): null => {
      queueSeq.current += 1;
      const id = queueSeq.current;
      commitQueue(enqueue(queueRef.current, id, queued, attachments));
      steerQueued(chat, id, queued, attachments);
      return null;
    };
    const parsed = parseCommand(text);
    if (parsed === null) {
      return isBusy(transcriptRef.current) ? queueIt(text) : sendAgent(chat, text, attachments);
    }
    const outcome = await runCommand(parsed.name, parsed.args, text);
    // A template expands into a message: queued as that message, like a plain one, while busy.
    if (outcome.kind === 'send') {
      return isBusy(transcriptRef.current) ? queueIt(outcome.text) : sendAgent(chat, outcome.text, attachments);
    }
    if (outcome.kind === 'unknown') {
      return isBusy(transcriptRef.current) ? queueIt(text) : sendAgent(chat, text, attachments);
    }
    return null;
  };

  /** The bar's send, counted as in flight until it returns: a switch waits for it (see chatSwitchRefusal). */
  const sendFromBar = (text: string, attachments: AttachmentInput[]): Promise<string | null> => {
    pendingOps.current += 1;
    return onAgent(text, attachments).finally(() => {
      pendingOps.current -= 1;
    });
  };

  /**
   * A saved conversation was opened from the History view: it becomes the live transcript, and the chat is shown with the
   * input focused. The backend refuses the load while the agent is busy. A send, a new conversation or another open that
   * happened while this one loaded is not overwritten: the result is refused, and the status is read again.
   * Resolves with the reason it was refused, or null when it was opened.
   */
  const openConversation = async (id: string): Promise<string | null> => {
    const chat = chatIdRef.current;
    const refusal = switchRefusal({ busy: isBusy(transcriptRef.current), sideBusy, switching: switching.current });
    if (refusal !== null) {
      return refusal;
    }
    switching.current = true;
    try {
      const started = epoch.current;
      let loaded: LoadedConversation;
      try {
        loaded = await api.loadConversation(chat, id);
      } catch (e) {
        return errorText(e);
      }
      if (epoch.current !== started || isBusy(transcriptRef.current)) {
        await syncConversationId(chat);
        return 'The chat changed while this conversation was loading, so it was not opened. Open it again.';
      }
      epoch.current += 1;
      clearQueue();
      dispatchTranscript({ type: 'conversation_loaded', messages: loaded.messages, todos: loaded.todos, context: loaded.context });
      setConversationId(loaded.id);
      setPanelBody('chat');
      setFocusToken((t) => t + 1);
      await refreshStatus(chat);
      return null;
    } finally {
      switching.current = false;
    }
  };

  /** A delete from the History view reset the live conversations of one or more chats; reset each chat to match. */
  const chatsReset = (resetChats: string[]) => {
    const chat = chatIdRef.current;
    const hiddenReset = resetChats.some((id) => id !== chat && chatRecords.current.has(id));
    const { shownReset, records } = chatsResetByDelete(chatRecords.current, resetChats, chat);
    chatRecords.current = records;
    if (hiddenReset) {
      bumpChats();
    }
    if (shownReset) {
      epoch.current += 1;
      clearQueue();
      dispatchTranscript({ type: 'conversation_reset' });
      // Its unsent text is dropped with it (see InputBar's draftDiscard), not saved under the deleted id.
      setDiscardDraft((d) => d + 1);
      setConversationId(null);
      refreshStatus(chat);
    }
  };

  /** A conversation was deleted from the History view (or all of them). What was kept for it goes too. */
  const conversationDeleted = (id: string | 'all') => {
    if (id === 'all') {
      forgetEverything(cacheStorage);
    } else {
      forgetConversation(cacheStorage, id);
    }
  };

  /** Moves focus to the History header button, so it is not lost when the view closes. */
  const focusHistoryButton = () => document.getElementById('history-button')?.focus();

  /** The History button. It opens the panel first if it is collapsed, so the view is visible. Closing returns focus to it. */
  const toggleHistory = () => {
    if (!panel.open) {
      userPanel({ type: 'open', open: true });
    }
    if (panelBody === 'history') {
      focusHistoryButton();
    }
    setPanelBody((b) => (b === 'history' ? 'chat' : 'history'));
  };

  /** Esc in the History view closes it, and focus goes back to the button. Opening a row does not come through here. */
  const closeHistory = () => {
    focusHistoryButton();
    setPanelBody('chat');
  };

  const setGroupBy = (groupBy: HistoryGroupBy) => {
    setHistoryGroupBy(groupBy);
    persist({ history_group_by: groupBy });
  };

  const setMarksHidden = (hide: boolean) => {
    setHideMarks(hide);
    persist(hideMarksPatch(hide));
  };

  const answer = (callId: string, approve: boolean) => {
    const chat = chatIdRef.current;
    dispatchTranscript({ type: 'approval_answering', callId, approve });
    api.approveTool(chat, callId, approve).then(
      () => {
        tabs.clearAttention(chat, callId);
        dispatchTranscript({ type: 'approval_sent', callId });
      },
      (e) => dispatchTranscript({ type: 'approval_failed', callId, message: errorText(e) }),
    );
  };

  /**
   * Answers the agent's clarification question. The answers go back through `answer_questions` only: they never reach
   * the shell or the approval paths. A refused send fails the card, so the user can retry it.
   */
  const answerQuestions = (callId: string, answers: QuestionAnswerInput[]) => {
    const chat = chatIdRef.current;
    dispatchTranscript({ type: 'question_answering', callId, answers });
    api.answerQuestions(chat, callId, answers).then(
      () => {
        tabs.clearAttention(chat, callId);
      },
      (e) => {
        dispatchTranscript({ type: 'question_failed', callId, message: errorText(e) });
      },
    );
  };

  /** Retries a failed automatic compaction in this chat. A refusal adds a quiet note and leaves the failure card in place. */
  const retryCompaction = () => {
    api.retryCompaction(chatIdRef.current).catch((e) => dispatchTranscript({ type: 'notice', text: errorText(e), muted: true }));
  };

  const pendingApproval = firstPendingApproval(transcript);
  // A question waiting for the user's answer: a focus blocker for the input bar (see inputFocus.ts).
  const questionPending = transcript.items.some((i) => i.kind === 'question' && i.state === 'pending');
  // The waiting card itself, for the toast while the chat body is hidden. Null when no card waits.
  const pendingApprovalItem =
    pendingApproval !== null
      ? (transcript.items.find(
          (i): i is Extract<TranscriptItem, { kind: 'approval' }> => i.kind === 'approval' && i.callId === pendingApproval,
        ) ?? null)
      : null;
  // Enter approves only once the card has been on screen a beat and the chat body is visible: a fresh card,
  // or a hidden/history-view card, cannot be approved by Enter. Escape still denies on the pending card alone.
  const [approvalArmed, setApprovalArmed] = useState(false);
  useEffect(() => {
    if (pendingApproval === null) {
      setApprovalArmed(false);
      return;
    }
    setApprovalArmed(false);
    const timer = setTimeout(() => setApprovalArmed(true), 500);
    return () => clearTimeout(timer);
  }, [pendingApproval]);
  const canApprove = approvalArmed && chatBodyShown(panel.open, panelBody);
  const busy = isBusy(transcript);
  // A turn or side command that has just ended sends what is queued (see drainQueue). The ref is the previous render's value.
  const active = busy || sideBusy;
  const wasActive = useRef(active);
  useEffect(() => {
    const prev = wasActive.current;
    wasActive.current = active;
    // A chat swap is not a turn starting or ending (see swapTo). The previous value is kept current above all the same.
    if (swapping.current) {
      return;
    }
    if (shouldDrain(prev, active, queueRef.current.length)) {
      if (draining.current) {
        drainAgain.current = true;
      } else {
        void drainQueue();
      }
    }
    // The same edge asks for follow-up prompts (see suggestions.ts). A turn starting clears what was shown, and what was saved.
    if (active) {
      dropSuggestions();
      forgetLiveSuggestions();
    } else if (
      shouldSuggest({
        enabled: suggestPrompts,
        turnJustEnded: prev,
        queueLength: queueRef.current.length,
        sideBusy,
        lastItemIsAgentText: endsWithAgentText(transcript.items),
      })
    ) {
      void requestSuggestions();
    }
  }, [active]);
  // The follow-up prompts saved for the live conversation come back when its transcript still ends with the reply they followed
  // (the signature matches), the setting is on, and nothing is running. Read on open, on start, and when the setting turns on.
  // A saved entry for another tail is stale: it is removed, once there is a transcript to compare with.
  useEffect(() => {
    if (!suggestPrompts || active || conversationId === null || suggestions.length > 0) {
      return;
    }
    const saved = loadSuggestions(cacheStorage, conversationId, transcriptSig(transcript.items));
    if (saved === 'stale') {
      if (transcript.items.length > 0) {
        forgetSuggestions(cacheStorage, conversationId);
      }
      return;
    }
    if (saved !== null) {
      setSuggestions(saved.items);
    }
  }, [conversationId, suggestPrompts, active, transcript.items]);
  // The window's focus, and a click on a notification (it brings the window forward). Registered once. When a listener
  // cannot be set up, the defaults stay: focused, and a click does nothing.
  useEffect(() => {
    const stops: Array<() => void> = [];
    let gone = false;
    const keep = (stop: () => void) => {
      if (gone) {
        stop();
      } else {
        stops.push(stop);
      }
    };
    watchWindowFocus((focused) => {
      windowFocused.current = focused;
    }).then(keep, () => undefined);
    onNotificationClick(() => {
      api.focusMainWindow().catch(() => undefined);
    }).then(keep, () => undefined);
    return () => {
      gone = true;
      stops.forEach((stop) => stop());
    };
  }, []);
  // The turn ended (the busy edge). Not for a side command. A queued message is about to be sent, so it is not idle.
  const wasBusy = useRef(busy);
  useEffect(() => {
    const prev = wasBusy.current;
    wasBusy.current = busy;
    if (swapping.current) {
      return;
    }
    if (prev && !busy) {
      const last = transcript.items[transcript.items.length - 1];
      notifyAttention(chatIdRef.current, { type: 'turn_idle', lastText: last !== undefined && last.kind === 'agent' ? last.text : null });
    }
  }, [busy]);
  // A question or an approval waiting for the user. Each card notifies once, keyed by its call id.
  const pendingQuestionItem =
    transcript.items.find(
      (i): i is Extract<TranscriptItem, { kind: 'question' }> => i.kind === 'question' && i.state === 'pending',
    ) ?? null;
  useEffect(() => {
    if (swapping.current || pendingQuestionItem === null || !firstAttention(`question:${pendingQuestionItem.callId}`)) {
      return;
    }
    notifyAttention(chatIdRef.current, { type: 'question', text: pendingQuestionItem.questions[0]?.question ?? '' });
  }, [pendingQuestionItem?.callId]);
  useEffect(() => {
    if (swapping.current || pendingApprovalItem === null || !firstAttention(`approval:${pendingApprovalItem.callId}`)) {
      return;
    }
    const shownInstead = showsDisplay(pendingApprovalItem.name, pendingApprovalItem.reason);
    const text = shownInstead ? (pendingApprovalItem.display ?? pendingApprovalItem.text) : pendingApprovalItem.text;
    notifyAttention(chatIdRef.current, { type: 'approval', text });
  }, [pendingApprovalItem?.callId]);
  // The swap is applied: the effects above have run for it, and skipped it. It ends here, so this one is declared after them.
  // A queue left by a turn that ended in the background is sent now, when the chat is idle (a swap sends nothing by itself).
  useEffect(() => {
    if (!swapping.current) {
      return;
    }
    swapping.current = false;
    if (!busy && !sideBusy && queueRef.current.length > 0) {
      void drainQueue();
    }
  });
  // Same busy as the input bar's loader (busy || sideBusy). An exited shell takes the border off even if a turn is still open.
  const border: BorderLevel = borderLevel(agentControl, (busy || sideBusy) && effective !== 'exited');
  const borderClass: Record<BorderLevel, string> = {
    off: 'agent-control',
    working: 'agent-control is-working',
    control: 'agent-control is-active',
  };

  // On turns it off. Off, or on in another shell (suspended), turns it on for this shell: the backend ties it to the top level.
  const toggleAutoApprove = () => {
    const chat = chatIdRef.current;
    const next = !(autoApprove && !autoSuspended);
    api.setAutoApprove(chat, next, activeTabIdRef.current).then(() => {
      // The flag is the shown chat's: a chat switch made meanwhile keeps its own.
      if (chatIdRef.current === chat) {
        setAutoApprove(next);
      }
      refreshAutoState(chat);
    }, (error) => { reportError(error); refreshAutoState(chat); });
  };

  /** Opens the consent dialog. Nothing is sent to the shell until the user confirms it there. */
  const openIntegrate = () => setIntegrate({ kind: 'consent' });

  /** Runs the integration, and shows its result in the dialog. The keys stay locked until it answers. */
  const startIntegrate = () => {
    setIntegrate({ kind: 'running' });
    api.integrateShell(tab.id).then(
      (outcome) => setIntegrate({ kind: 'result', outcome }),
      (e: unknown) => setIntegrate({ kind: 'result', outcome: { outcome: 'failed', hint: errorText(e) } }),
    );
  };

  const closeIntegrate = () => setIntegrate({ kind: 'closed' });

  /** Integrate on the agent's question: the handshake runs with the keys locked, and its `done` event brings the result. */
  const acceptAgent = () => {
    const chat = chatIdRef.current;
    if (agentReq?.kind !== 'asking') {
      return;
    }
    const { callId, label } = agentReq;
    setAgentReq({ kind: 'running', callId, label, shown: true });
    api.answerIntegration(chat, callId, true).catch((e: unknown) => {
      // Refused: no such question is pending (it timed out, or the turn ended). Nothing is running for it.
      setAgentReq((cur) => (cur?.kind === 'running' && cur.callId === callId ? null : cur));
      dispatchTranscript({ type: 'notice', text: errorText(e) });
    });
  };

  /** Decline on the agent's question (Decline, Escape, the backdrop). The dialog closes at once. */
  const declineAgent = () => {
    const chat = chatIdRef.current;
    if (agentReq?.kind !== 'asking') {
      return;
    }
    const { callId } = agentReq;
    setAgentReq(null);
    // A refused answer means the question was already settled (timed out or cut short): the dialog is closed either way.
    api.answerIntegration(chat, callId, false).catch(() => undefined);
  };

  const closeAgent = () => setAgentReq(null);

  // Escape in the bar gives the keyboard back to the terminal. On the alternate screen it also closes the strip.
  const closeBar = () => {
    setBarOpen(false);
    tab.focus();
  };

  // Starts a new shell after the old one exited. The terminal reset finishes first, so the new shell's prompt cannot
  // arrive before the reset and be wiped by it; the queue, the transcript, the approval card and the agent-control flag
  // publish only after the backend restart succeeds, so a refused restart hides nothing. Focus moves to the terminal when
  // the new shell starts (see focusAfter). Any terminal can be restarted (the strip's menu restarts one that is not the
  // active one); the bar restarts the active one (restartShell).
  const restartTab = (target: TabController) => {
    const chat = chatIdRef.current;
    // Only an exited shell restarts: a live shell's menu item is disabled and unactivatable, so this is the backstop.
    if (effectiveState(target.getSnapshot().input) !== 'exited') {
      return;
    }
    if (target.getSnapshot().restarting) {
      return;
    }
    target.setRestarting(true);
    // The chat's own terminal: the same conversation goes on, so what was queued comes back into the input rather than
    // being dropped. Another chat's or an unassigned terminal has none of that in this chat.
    const owned = isOwnedByChat(target.getSnapshot().owner, chat);
    target
      .resetForNewSession()
      .then(() => target.restart())
      .then(() => {
        if (owned) {
          returnQueued();
          clearQueue();
          dispatchTranscript({ type: 'session_reset' });
          setAgentReq((cur) => agentRequestClosedBySession(cur));
        }
        target.resetAgentControl();
      })
      .then(async () => {
        // The new shell boots async: keep reading the status until it leaves `booting` (up to 5s), so a slow or lost
        // startup event cannot leave the tab looking like it is still starting forever. Every read is applied.
        for (let attempt = 0; ; attempt++) {
          const s = await api.getStatus(chat, target.id);
          applyStatusFor(s, target, chat);
          if (s.state !== 'booting' || attempt >= 20) {
            return;
          }
          await new Promise<void>((resolve) => setTimeout(resolve, 250));
        }
      })
      .then(() => target.fitToContainer())
      .catch(reportError)
      // Still true until the status is applied, so a second click cannot land while the old exit state is shown.
      .finally(() => target.setRestarting(false));
  };

  const restartShell = () => restartTab(tab);

  const approveFirst = () => {
    if (pendingApproval !== null) {
      answer(pendingApproval, true);
    }
  };

  const denyFirst = () => {
    if (pendingApproval !== null) {
      answer(pendingApproval, false);
    }
  };

  const view = panelView(panel, workspace);
  // The panel's size on its axis as it is drawn now, read live for a drag's start and for each key.
  const measurePanel = () => {
    const el = panelRef.current;
    if (!el) {
      return 0;
    }
    return el.getBoundingClientRect().width;
  };
  const activity = agentActivity(transcript.items, transcript.thinking, sideBusy, transcript.compaction, busy);
  // The strip's chats: the shown one's badges come from the live transcript, the others' from their records.
  const shownBadges = chatBadges({ transcript });
  const stripChats = liveIds.map((id) => ({
    id,
    label: chatLabel(chatSlots, id),
    badges: id === chatId ? shownBadges : chatBadges(chatRecords.current.get(id) ?? emptyRecord()),
  }));
  // A background chat waiting for the user, for the toast. Read on render like the strip's badges; skipped while a
  // switch is in flight, when the records are mid-swap.
  const attention = switching.current ? null : backgroundAttention(chatSlots, chatRecords.current, chatId);

  return (
    <ActiveTabContext.Provider value={tab}>
    <ActiveChatContext.Provider value={chatId}>
    <div className="app">
      <StatusChip
        integration={integration}
        observer={observer}
        input={strip.state}
        foreground={strip.foreground}
        cwd={cwd}
        location={levels.length > 0 ? levels[levels.length - 1] : null}
        canIntegrate={integrate.kind === 'closed' && agentReq === null && canIntegrate(strip.state, strip.foreground)}
        onIntegrate={openIntegrate}
        integrating={agentIntegratingQuietly(agentReq)}
        llm={llm}
        settingsState={settingsState}
        onOpenSettings={openSettings}
      />
      {/* The terminal is always the first child and the panel the last (see Workspace). The dock only changes the CSS. */}
      <Workspace
        ref={workspaceRef}
        dock={panel.dock}
        fullscreen={chatFullscreen}
        terminal={
          <div className="terminal-area">
            <TabStrip newTabsVisible={newTabsVisible} chatId={chatId} chatSlots={chatSlots} />
            <div className="term-stack">
              {tabs.list().map((t) => (
                <TerminalView
                  key={t.id}
                  controller={t}
                  active={t === tab}
                  keysToPty={keyRoute.keys === 'pty'}
                  inputState={effective}
                  onInput={handleTerminalInput}
                  onAltChange={(alt) => t.dispatchInput({ type: 'alt', active: alt })}
                />
              ))}
              {/* Shown during the agent's turn ('working', softer) and while it holds the shell ('control'). Never takes clicks; sits above the terminal background, below its decorations. */}
              <div className={borderClass[border]} aria-hidden="true">
                <div className="agent-control-glow" />
              </div>
              {findOpen && <FindBar focusToken={findToken} onClose={closeFind} />}
              {!chatFullscreen && modelRefreshToastState !== null && <ModelRefreshToast removed={modelRefreshToastState.removed} onOpen={openSettingsModels} />}
            </div>
          </div>
        }
        divider={
          view.divider ? (
            <PanelDivider
              dock={panel.dock}
              container={workspace}
              valueNow={panelBox.width}
              measure={measurePanel}
              onResize={(size) => dispatchPanel({ type: 'size', dock: panel.dock, size })}
              onReset={() => dispatchPanel({ type: 'reset_size', dock: panel.dock })}
              onSettle={settleLayout}
            />
          ) : null
        }
        panel={
          <AgentPanel
            ref={panelRef}
            view={view}
            onExpand={() => userPanel({ type: 'toggle' })}
            busy={busy || sideBusy}
            thinking={transcript.thinking}
            approvalPending={pendingApproval !== null}
          >
            {(stripChats.length > 1 || chatFullscreen) && <ChatStrip chats={stripChats} activeId={chatId} onSelect={(id) => { if (chatFullscreen) exitChatFullscreen(); switchChat(id); }} onClose={closeChat} />}
            {chatFindOpen && <ChatFindBar focusToken={chatFindToken} onClose={closeChatFind} />}
            <Transcript
              items={transcript.items}
              busy={busy}
              thinking={transcript.thinking}
              thinkingStartedAt={transcript.thinkingStartedAt}
              fullscreen={chatFullscreen}
              onToggleFullscreen={toggleChatFullscreen}
              thinkingMode={thinkingMode}
              hasTerminal={tabs.list().some((t) => isOwnedByChat(t.getSnapshot().owner, chatId))}
              hasOlder={hasOlder(transcript)}
              onLoadOlder={() => dispatchTranscript({ type: 'older_loaded' })}
              approvalPending={pendingApproval !== null}
              compaction={transcript.compaction}
              onRetryCompaction={retryCompaction}
              open={panel.open}
              onToggle={() => userPanel({ type: 'toggle' })}
              onApprove={answer}
              onAnswerQuestions={answerQuestions}
              onNewConversation={newConversation}
              newBlocked={busy || sideBusy}
              onNewChat={newChat}
              banner={
                settingsState !== null && recoveryKind(settingsState) !== 'ok' && !settingsBannerHidden ? (
                  <SettingsBanner
                    state={settingsState}
                    onOpenSettings={openSettings}
                    onDismiss={() => {
                      setSettingsBannerHidden(true);
                      // The button unmounts with the banner. Focus goes to the panel's header button, which stays put.
                      document.querySelector<HTMLElement>('.transcript-head')?.focus();
                    }}
                  />
                ) : null
              }
              dock={panel.dock}
              onDock={(dock) => dispatchPanel({ type: 'dock', dock })}
              view={panelBody}
              onToggleHistory={toggleHistory}
              history={
                panelBody === 'history' ? (
                  <HistoryView
                    key={historyKey}
                    currentId={conversationId}
                    busy={busy || sideBusy}
                    groupBy={historyGroupBy}
                    onGroupBy={setGroupBy}
                    onOpen={openConversation}
                    onChatsReset={chatsReset}
                    onDeleted={conversationDeleted}
                    onClose={closeHistory}
                  />
                ) : null
              }
            />
            {chatBodyShown(panel.open, panelBody) && <TodoPanel items={transcript.todos} />}
            <ContextMeter usage={transcript.context} />
            <InputBar
              mode={barMode}
              hint={locked ? 'Integrating this shell. Keys are not sent until it is done.' : route.hint}
              hintInline={locked ? false : route.hintInline}
              locked={locked}
              questionPending={questionPending}
              hasPendingApproval={pendingApproval !== null}
              canApprove={canApprove}
              busy={busy || sideBusy}
              focusToken={focusToken}
              onFocusChange={setBarOpen}
              loadCommands={() => api.listCommands(tab.id)}
              onRestart={restartShell}
              restarting={restarting}
              onAgent={sendFromBar}
              autoApprove={autoApprove}
              autoSuspended={autoSuspended}
              onToggleAutoApprove={toggleAutoApprove}
              modelVision={modelVision}
              queue={queue}
              queueMode={queueMode}
              queueable={busy && !sideBusy}
              onUnqueue={unqueue}
              suggestions={suggestions}
              onSuggestion={sendSuggestion}
              onInterrupt={() => {
                // A side command holds no shell command: cancel it without touching the terminal.
                if (sideBusy) {
                  cancelRunning();
                  return;
                }
                // At an idle prompt there is nothing to stop: no cancel, and no ^C into the user's shell.
                if (!busy) {
                  return;
                }
                cancelRunning();
                // A stop does not send what is queued: it comes back into the input.
                returnQueued();
                // ^C only when the agent holds the shell, so stopping a thinking/waiting turn never kills
                // the user's own foreground process.
                if (!locked && borderActive(agentControl)) {
                  sendRaw(CTRL_C);
                }
              }}
              restoreTick={restoreTick}
              takeReturned={takeReturned}
              onApproveFirst={approveFirst}
              onDenyFirst={denyFirst}
              onClose={closeBar}
              draftKey={conversationId ?? (chatId === CHAT_ID ? NEW_DRAFT_KEY : `${NEW_DRAFT_KEY}:${chatId}`)}
              draftDiscard={discardDraft}
            />
            {chatFullscreen && modelRefreshToastState !== null && <ModelRefreshToast removed={modelRefreshToastState.removed} onOpen={openSettingsModels} />}
          </AgentPanel>
        }
      />
      {(busy || sideBusy || transcript.compaction === 'running' || transcript.compaction === 'waiting') &&
        pendingApprovalItem === null &&
        !chatBodyShown(panel.open, panelBody) && (
          <AgentActivityToast
            dock={panel.dock}
            text={activity.text}
            full={activity.full}
            title={(transcript.compaction === 'running' || transcript.compaction === 'waiting') && !busy && !sideBusy ? 'Compacting chat' : undefined}
            onOpen={showChat}
          />
        )}
      {pendingApprovalItem !== null && !chatBodyShown(panel.open, panelBody) && (
        <ApprovalToast approval={pendingApprovalItem} dock={panel.dock} onApprove={answer} onOpen={showChat} />
      )}
      {attention !== null && (
        <BackgroundAttentionToast
          label={attention.label}
          kind={attention.kind}
          dock={panel.dock}
          onOpen={() => {
            switchChat(attention.chatId);
            showChat();
          }}
        />
      )}
      {settingsOpen && (
        <SettingsDialog
          focusModel={settingsFocusModel}
          reloadToken={settingsReloadToken}
          tabRequest={settingsTabRequest}
          onClose={closeSettings}
          onChanged={() => refreshStatus(chatIdRef.current)}
          onViewLoaded={refreshSettingsState}
          hideMarks={hideMarks}
          onHideMarksChange={setMarksHidden}
          queueMode={queueMode}
          onQueueModeChange={setQueueModeSetting}
          thinkingMode={thinkingMode}
          onThinkingModeChange={setThinkingModeSetting}
          suggestPrompts={suggestPrompts}
          onSuggestPromptsChange={setSuggestPromptsSetting}
          notifications={notifications}
          onNotificationsChange={setNotificationsSetting}
          devtools={devtools}
          onDevtoolsChange={setDevtoolsSetting}
          newTabsVisible={newTabsVisible}
          onNewTabsVisibleChange={setNewTabsVisibleSetting}
        />
      )}
      {helpOpen && <HelpDialog load={helpState} onRetry={loadHelp} onClose={closeHelp} />}
      {agentPhase !== null ? (
        <IntegrateDialog key="agent" phase={agentPhase} agent={{ onDecline: declineAgent }} onStart={acceptAgent} onClose={closeAgent} local={localShell} />
      ) : (
        integrate.kind !== 'closed' && <IntegrateDialog key="user" phase={integrate} onStart={startIntegrate} onClose={closeIntegrate} local={localShell} />
      )}
      <ContextMenu
        terminal={{ state: effective, agentBusy: busy || sideBusy, pasteRoutesToPty: keyRoute.keys === 'pty' }}
        onClearTerminal={() => tab.clear(effectiveRef.current, (data) => handleTerminalInput(tab.id, data))}
        onFindTerminal={openTerminalFind}
        onFindChat={openChatFind}
        chatId={chatId}
        devtools={devtools}
        onRestartTab={(id) => {
          const target = tabs.get(id);
          if (target !== undefined) {
            restartTab(target);
          }
        }}
      />
    </div>
    </ActiveChatContext.Provider>
    </ActiveTabContext.Provider>
  );
}

/** The state of one terminal, as it changes. Its fields are the names the UI reads (see tabState.ts). */
function useTabState(tab: TabController): TabState {
  return useSyncExternalStore(tab.subscribe, tab.getSnapshot);
}

/**
 * The border-box size of an element, kept current with a ResizeObserver. `initial` is what the first render sees, before
 * the element has been measured (the layout effect measures before the first paint).
 */
function useElementSize(ref: RefObject<HTMLElement | null>, initial: Container): Container {
  const [size, setSize] = useState(initial);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) {
      return;
    }
    const measure = () => {
      const box = el.getBoundingClientRect();
      setSize((prev) => (prev.width === box.width && prev.height === box.height ? prev : { width: box.width, height: box.height }));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [ref]);
  return size;
}
