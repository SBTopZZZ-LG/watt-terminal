import { useCallback, useEffect, useId, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { api, errorText } from '../lib/api';
import { approvalInput, draftFromApproval, isApprovalDirty } from '../lib/approvalForm';
import type { ApprovalDraft } from '../lib/approvalForm';
import { defaultDraft, draftFromLimits, isLimitsDirty, limitsInput } from '../lib/limitsForm';
import type { LimitsDraft } from '../lib/limitsForm';
import {
  agentSettingsInput,
  buildSaveInput,
  carriedDefault,
  chatHost,
  defaultModelKey,
  draftFromPreset,
  draftFromProvider,
  draftNew,
  fetchSummaryText,
  isDirty,
  limitCommit,
  modelOptions,
  modelRefKey,
  validateDraft,
  variantOptions,
} from '../lib/settingsForm';
import type { ProviderDraft } from '../lib/settingsForm';
import { RECOVERY_BUSY_LABEL, REVERT_CONFIRM, reasonText, recoveryExplanation, recoveryKind } from '../lib/settingsRecovery';
import type {
  AgentRequests,
  ModelRef,
  OnDenied,
  ProviderPreset,
  QueueMode,
  ThinkingMode,
  RecoverAction,
  SettingsStateView,
  SettingsView,
} from '../lib/types';
import { AboutSection } from './AboutSection';
import { ApprovalSection } from './ApprovalSection';
import { LimitsSection } from './LimitsSection';
import { ProviderEditor, ProviderEditorFoot } from './ProviderEditor';
import type { ProviderEditorProps, TestState } from './ProviderEditor';
import { SettingsTabs } from './SettingsTabs';
import type { TabDef } from './SettingsTabs';
import { TerminalSection } from './TerminalSection';
import { QueueSection } from './QueueSection';
import { ThinkingSection } from './ThinkingSection';
import { NotifySection } from './NotifySection';
import { DevtoolsSection } from './DevtoolsSection';
import { McpTab } from './McpSection';
import { SkillsTab } from './SkillsSection';
import { Sheet, SheetHostContext } from './Sheet';
import { SuggestSection } from './SuggestSection';
import { secretStoreName } from '../lib/platform';

/** The recovery actions in flight or waiting for their confirm step. `busy` names the action that is running. */
export interface RecoveryState {
  busy: RecoverAction | 'reload' | null;
  /** The "Revert to last working settings" confirm step is showing. */
  confirming: boolean;
  error: string | null;
}

export const NO_RECOVERY: RecoveryState = { busy: null, confirming: false, error: null };

/** The settings as loaded. A failed load shows the error with Retry. */
export type LoadState = { kind: 'loading' } | { kind: 'error'; message: string } | { kind: 'ready'; view: SettingsView };

/** The editor's state: its draft and what is saved, and the in-flight and last results of its actions. */
export interface EditorState {
  /** The saved provider's id, or null for a provider not saved yet (shown at the end of the list). */
  forId: string | null;
  draft: ProviderDraft;
  /** The baseline the draft is compared with: the saved provider, or the draft a new provider started from. */
  saved: ProviderDraft | null;
  saving: boolean;
  saveError: string | null;
  fetching: boolean;
  fetchNote: string | null;
  fetchError: string | null;
  tests: Record<string, TestState>;
  askDelete: boolean;
  askDiscard: boolean;
  /** The saved models changed in the background (a model refresh) while a dirty draft was open: not editable. */
  stale: boolean;
}

/**
 * The tabs of the AI settings, in order. Models holds the default model, the context limit, the providers and the editor;
 * Approvals holds the approval rules; MCP holds the MCP servers and their tools (saved at once); Skills lists the skills found
 * (read-only); Limits holds the per-turn caps; Terminal holds the terminal's display preferences; About
 * shows the app's name and version. A new tab is one entry here and one panel in the dialog's render.
 */
export const SETTINGS_TABS: readonly TabDef[] = [
  { id: 'models', label: 'Models' },
  { id: 'approvals', label: 'Approvals' },
  { id: 'mcp', label: 'MCP' },
  { id: 'skills', label: 'Skills' },
  { id: 'limits', label: 'Limits' },
  { id: 'terminal', label: 'Terminal' },
  { id: 'about', label: 'About' },
];

/** The select value for "None" (default model) and "Blank provider" (add provider). Preset keys are never empty. */
const BLANK_PRESET = '';
const NO_KEY_TEXT = 'API keys are stored in the file named by WATT_SECRETS_FILE.';
const KEYCHAIN_TEXT = `API keys are stored in the ${secretStoreName()}.`;
const LIMIT_ERROR = 'Enter a whole number of at least 1, or clear the field.';

/** Where the secrets live, as a sentence for the top of the dialog. */
export function storeNote(kind: SettingsView['store_kind']): string {
  return kind === 'keychain' ? KEYCHAIN_TEXT : NO_KEY_TEXT;
}

function limitText(view: SettingsView): string {
  const limit = view.settings.global_context_limit;
  return limit === null ? '' : String(limit);
}

function newEditor(forId: string | null, draft: ProviderDraft, saved: ProviderDraft | null): EditorState {
  return {
    forId,
    draft,
    saved,
    saving: false,
    saveError: null,
    fetching: false,
    fetchNote: null,
    fetchError: null,
    tests: {},
    askDelete: false,
    askDiscard: false,
    stale: false,
  };
}

/** Moves focus back to the element that had it when the dialog opened, or to the terminal when that is gone. */
function restoreFocus(opener: Element | null) {
  if (opener instanceof HTMLElement && opener.isConnected && opener !== document.body) {
    opener.focus();
    return;
  }
  document.querySelector<HTMLElement>('.xterm-helper-textarea')?.focus();
}

const FOCUSABLE = 'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

interface RecoveryPanelProps {
  state: SettingsStateView;
  recovery: RecoveryState;
  onAskRevert(ask: boolean): void;
  onRecover(action: RecoverAction): void;
  onReload(): void;
}

/**
 * What to do about a settings.json that cannot be used: the reason, the file's path (selectable), what the state means, and
 * the actions. "Revert" keeps the broken file aside and restores the last working copy, after a confirm step. "Use last
 * working settings" runs the last copy for this session and leaves the file as it is. "Reload" re-reads the file, so a file
 * fixed by hand takes effect without a restart. Without a last working copy only the reason, the path and Reload are shown.
 */
function RecoveryPanel({ state, recovery, onAskRevert, onRecover, onReload }: RecoveryPanelProps) {
  const uid = useId();
  const kind = recoveryKind(state) === 'last_good' ? 'last_good' : 'broken';
  const { busy, confirming, error } = recovery;
  const title = kind === 'broken' ? 'settings.json is broken' : 'Running on the last working settings';
  const canUseLast = kind === 'broken' && state.last_good_available;
  return (
    <section className="settings-recovery" aria-labelledby={`${uid}-title`}>
      <h3 className="settings-section-title" id={`${uid}-title`}>
        {title}
      </h3>
      <p className="settings-error" role="alert">
        {`The file could not be used: ${reasonText(state)}`}
      </p>
      <p className="settings-path">{state.path}</p>
      <p className="settings-hint">{recoveryExplanation(kind)}</p>
      {error !== null && (
        <p className="settings-error" role="alert">
          {error}
        </p>
      )}
      {confirming ? (
        <div className="settings-inline">
          <span className="settings-warn">{REVERT_CONFIRM}</span>
          <button type="button" className="settings-danger" disabled={busy !== null} onClick={() => onRecover('revert')}>
            {busy === 'revert' ? RECOVERY_BUSY_LABEL.revert : 'Yes'}
          </button>
          <button type="button" disabled={busy !== null} onClick={() => onAskRevert(false)}>
            No
          </button>
        </div>
      ) : (
        <div className="settings-inline">
          {state.last_good_available && (
            <button type="button" disabled={busy !== null} onClick={() => onAskRevert(true)}>
              Revert to last working settings
            </button>
          )}
          {canUseLast && (
            <button type="button" disabled={busy !== null} onClick={() => onRecover('use_last_good')}>
              {busy === 'use_last_good' ? RECOVERY_BUSY_LABEL.use_last_good : 'Use last working settings this session'}
            </button>
          )}
          <button type="button" disabled={busy !== null} onClick={onReload}>
            {busy === 'reload' ? RECOVERY_BUSY_LABEL.reload : 'Reload settings file'}
          </button>
        </div>
      )}
      {!confirming && canUseLast && <p className="settings-hint">{recoveryExplanation('last_good')}</p>}
    </section>
  );
}

export interface SettingsNoticesProps {
  /** The settings as loaded, or null while they load (or after a failed load): nothing is shown then. */
  view: SettingsView | null;
  /** The recovery panel's state: which action runs, the revert confirm step, and the last error. */
  recovery: RecoveryState;
  onCheckAgain(): void;
  onAskRevert(ask: boolean): void;
  onRecover(action: RecoverAction): void;
  onReload(): void;
}

/**
 * What the dialog says about settings.json, above the tabs so it stays in view on every tab: the recovery panel while the
 * file cannot be used, or the banner when it cannot be read. Nothing when the file is in use.
 */
export function SettingsNotices({ view, recovery, onCheckAgain, onAskRevert, onRecover, onReload }: SettingsNoticesProps) {
  if (view === null) {
    return null;
  }
  const recovering = recoveryKind(view.settings_state) !== 'ok';
  const secretsError = view.secrets_error ?? null;
  if (!recovering && view.load_error === null && secretsError === null) {
    return null;
  }
  return (
    <div className="settings-notices">
      {recovering && (
        <RecoveryPanel state={view.settings_state} recovery={recovery} onAskRevert={onAskRevert} onRecover={onRecover} onReload={onReload} />
      )}
      {!recovering && view.load_error !== null && (
        <div className="settings-banner" role="alert">
          <span>{`settings.json could not be read: ${view.load_error}. Changes are disabled until it is fixed or removed.`}</span>
          <button type="button" onClick={onCheckAgain}>
            Check again
          </button>
        </div>
      )}
      {!recovering && secretsError !== null && (
        <div className="settings-banner settings-banner-warn" role="status">
          <span>{`API keys could not be checked because the secret store failed (${secretsError}); providers still load, but key presence is unknown.`}</span>
        </div>
      )}
    </div>
  );
}

export interface SettingsBodyProps {
  load: LoadState;
  /** The settings file is broken: every change is disabled. */
  locked: boolean;
  /**
   * Bare `/model` opened the dialog: focus the default-model select once the view is ready, so Space opens its
   * list. A normal open leaves focus alone. One-shot: later saves and re-renders never steal focus back.
   */
  focusModel?: boolean;
  defaults: { busy: boolean; error: string | null };
  limit: { text: string; error: string | null; busy: boolean };
  /** A message about the providers, such as "Save or cancel the open provider first." */
  notice: string | null;
  /** The provider whose editor sheet is open: its row shows as open. Null when no saved provider is being edited. */
  openId: string | null;
  onRetry(): void;
  onDefault(key: string): void;
  /** A variant id, or "" for the base model. Ignored with no default model. */
  onVariant(variant: string): void;
  onLimitText(text: string): void;
  onLimitCommit(): void;
  onLimitClear(): void;
  /** The automatic-compaction checkbox saved on change. */
  onAutoCompactChange(value: boolean): void;
  autoCompactBusy: boolean;
  autoCompactError: string | null;
  onOpenProvider(id: string): void;
  /** Opens the provider picker (the presets and a blank provider) in a sheet. */
  onAddProvider(): void;
}

/**
 * The settings' body: the default model, the global context limit and the providers, or the loading and error states. It
 * holds no state of its own, so it renders the same in a test as in the dialog. The provider editor and the picker are sheets
 * the dialog draws, not part of the body.
 */
export function SettingsBody(p: SettingsBodyProps) {
  const uid = useId();
  // Bare `/model` focuses the default-model select. The ref guards the one shot; the effect fires only once the
  // view is ready (the first render is still loading, after the dialog's own mount focus), and never again.
  const modelRef = useRef<HTMLSelectElement>(null);
  const focusedModel = useRef(false);
  useEffect(() => {
    if (p.focusModel === true && !focusedModel.current && p.load.kind === 'ready') {
      focusedModel.current = true;
      modelRef.current?.focus();
    }
  }, [p.focusModel, p.load]);

  if (p.load.kind === 'loading') {
    return <div className="settings-state">Loading settings...</div>;
  }
  if (p.load.kind === 'error') {
    return (
      <div className="settings-state settings-state-error" role="alert">
        {`Could not load the AI settings: ${p.load.message}`}
        <button type="button" onClick={p.onRetry}>
          Retry
        </button>
      </div>
    );
  }

  const { view } = p.load;
  const { settings } = view;
  const options = modelOptions(settings);
  const def = settings.default_model;
  const defaultKey = def ? modelRefKey(def) : BLANK_PRESET;
  const defaultProviderId = def?.provider_id ?? null;
  const off = p.locked;
  const variantOpts = variantOptions(settings, def);
  const variantValue = def?.variant ?? '';
  const variantOff = off || p.defaults.busy || def === null || variantOpts.length === 0;

  return (
    <>
      <p className="settings-note">{storeNote(view.store_kind)}</p>

      <section className="settings-section" aria-labelledby={`${uid}-default-title`}>
        <h3 className="settings-section-title" id={`${uid}-default-title`}>
          Default model
        </h3>
        <div className="settings-inline">
          <label htmlFor={`${uid}-default`}>Model</label>
          <select
            id={`${uid}-default`}
            ref={modelRef}
            value={defaultKey}
            disabled={off || p.defaults.busy}
            onChange={(e) => p.onDefault(e.target.value)}
          >
            <option value={BLANK_PRESET}>None (mock agent)</option>
            {options.map((o) => (
              <option key={o.key} value={o.key}>
                {o.label}
              </option>
            ))}
          </select>
          {p.defaults.busy && <span className="settings-hint">Saving...</span>}
        </div>
        <div className="settings-inline">
          <label htmlFor={`${uid}-variant`}>Variant</label>
          <select
            id={`${uid}-variant`}
            value={variantValue}
            disabled={variantOff}
            onChange={(e) => p.onVariant(e.target.value)}
          >
            <option value="">Model default</option>
            {variantOpts.map((o) => (
              <option key={o.id} value={o.id}>
                {o.label}
              </option>
            ))}
          </select>
          {p.defaults.busy && <span className="settings-hint">Saving...</span>}
        </div>
        <p className="settings-hint">
          {options.length === 0
            ? 'No models yet. Add one to a provider below. Used for new messages.'
            : 'Used for new messages. A running conversation keeps its history.'}
        </p>
        {p.defaults.error !== null && (
          <p className="settings-error" role="alert">
            {p.defaults.error}
          </p>
        )}
      </section>

      <section className="settings-section" aria-labelledby={`${uid}-limit-title`}>
        <h3 className="settings-section-title" id={`${uid}-limit-title`}>
          Global context limit
        </h3>
        <div className="settings-inline">
          <label htmlFor={`${uid}-limit`}>Tokens</label>
          <input
            id={`${uid}-limit`}
            type="number"
            min={1}
            step={1}
            placeholder="No limit"
            value={p.limit.text}
            disabled={off || p.limit.busy}
            aria-invalid={p.limit.error !== null || undefined}
            onChange={(e) => p.onLimitText(e.target.value)}
            onBlur={p.onLimitCommit}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                p.onLimitCommit();
              }
            }}
          />
          <button
            type="button"
            disabled={off || p.limit.busy}
            // Keeps the focus in the input, so the blur does not apply the typed text just before the clear.
            onMouseDown={(e) => e.preventDefault()}
            onClick={p.onLimitClear}
          >
            Clear
          </button>
        </div>
        <p className="settings-hint">Caps how much conversation is sent. Per-model limits below can lower it further.</p>
        {p.limit.error !== null && (
          <p className="settings-error" role="alert">
            {p.limit.error}
          </p>
        )}
        <label className="settings-check">
          <input
            type="checkbox"
            checked={settings.agent.auto_compact}
            disabled={off || p.autoCompactBusy}
            onChange={(e) => p.onAutoCompactChange(e.target.checked)}
          />
          Compact older context automatically
        </label>
        <p className="settings-hint">
          On by default. When the context nears the model's limit, older messages are summarised in the background and the chat carries on
          with the summary. Off: older context is only left out of requests to make room.
        </p>
        {p.autoCompactBusy && <span className="settings-hint">Saving...</span>}
        {p.autoCompactError !== null && (
          <p className="settings-error" role="alert">
            {p.autoCompactError}
          </p>
        )}
      </section>

      <section className="settings-section" aria-labelledby={`${uid}-providers-title`}>
        <h3 className="settings-section-title" id={`${uid}-providers-title`}>
          Providers
        </h3>
        {settings.providers.length === 0 && <p className="settings-hint">No providers yet. Add one to use an AI model.</p>}
        <ul className="settings-providers">
          {settings.providers.map((provider) => {
            const present = view.secrets[provider.id];
            const open = p.openId === provider.id;
            const isDefault = defaultProviderId === provider.id;
            return (
              <li key={provider.id} className="settings-provider">
                <button
                  type="button"
                  className={`settings-row${open ? ' is-open' : ''}`}
                  aria-expanded={open}
                  onClick={() => p.onOpenProvider(provider.id)}
                >
                  <span className="settings-row-name">{provider.name}</span>
                  <span className="settings-dim">{chatHost(provider.chat_url)}</span>
                  <span className={present?.api_key ? 'settings-tag settings-tag-ok' : 'settings-tag settings-tag-muted'}>
                    {present?.api_key ? 'key stored' : 'no key'}
                  </span>
                  <span className="settings-dim">{`${provider.models.length} ${provider.models.length === 1 ? 'model' : 'models'}`}</span>
                  {isDefault && <span className="settings-tag settings-tag-accent">default</span>}
                </button>
              </li>
            );
          })}
        </ul>

        {p.notice !== null && (
          <p className="settings-notice" role="status">
            {p.notice}
          </p>
        )}

        <div className="settings-inline">
          <button type="button" disabled={off} onClick={p.onAddProvider}>
            Add provider
          </button>
        </div>
      </section>
    </>
  );
}

/**
 * The picker's body: the blank provider, then each preset with its chat host. Choosing one starts a new provider from it.
 * Each choice is a button, so the list is keyboard-navigable with Tab.
 */
export function PresetPicker({ presets, onPick }: { presets: ProviderPreset[]; onPick(key: string): void }) {
  return (
    <>
      <p className="settings-hint">Start from a preset, which fills in its chat URL, models and headers, or start with a blank provider.</p>
      <ul className="settings-presets">
        <li>
          <button type="button" className="settings-preset" data-autofocus onClick={() => onPick(BLANK_PRESET)}>
            <span className="settings-row-name">Blank provider</span>
            <span className="settings-dim">Fill in every field yourself.</span>
          </button>
        </li>
        {presets.map((pr) => (
          <li key={pr.key}>
            <button type="button" className="settings-preset" onClick={() => onPick(pr.key)}>
              <span className="settings-row-name">{pr.label}</span>
              <span className="settings-dim">{[chatHost(pr.provider.chat_url), pr.needs_key ? 'needs a key' : null].filter(Boolean).join(' · ')}</span>
              {pr.note !== '' && <span className="settings-hint">{pr.note}</span>}
            </button>
          </li>
        ))}
      </ul>
    </>
  );
}

export interface SettingsDialogProps {
  /**
   * Bare `/model` opened the dialog: focus the default-model select once the view is ready. A normal open
   * leaves focus alone.
   */
  focusModel?: boolean;
  /**
   * Bumped by the caller when the saved settings changed in the background (a model refresh): the dialog refetches
   * the settings while open. A clean editor is rebuilt, a dirty one is marked stale. Absent: never refetched.
   */
  reloadToken?: number;
  /** A request to switch to a tab (the "Models refreshed" toast asks for Models), bumped by token. */
  tabRequest?: { tab: string; token: number };
  onClose(): void;
  /** A change was saved: the caller refreshes the status (the chip shows the default model). */
  onChanged(): void;
  /** The settings were loaded (on open, Retry or Check again): the caller reads the settings state again. */
  onViewLoaded?(): void;
  /** The Terminal tab's setting: true hides the command separators and agent labels. Owned by the caller (UI state). */
  hideMarks: boolean;
  onHideMarksChange(hide: boolean): void;
  /** The Terminal tab's queued-messages setting: how messages queued while the agent works are sent. Owned by the caller (UI state). */
  queueMode: QueueMode;
  onQueueModeChange(mode: QueueMode): void;
  /** The Terminal tab's reasoning setting: how reasoning blocks show in the agent. Owned by the caller (UI state). */
  thinkingMode: ThinkingMode;
  onThinkingModeChange(mode: ThinkingMode): void;
  /** Whether the agent suggests follow-up prompts after each reply. Owned by the caller (UI state). */
  suggestPrompts: boolean;
  onSuggestPromptsChange(on: boolean): void;
  /** Whether Watt notifies the user when the agent is done or needs them in the background. Owned by the caller (UI state). */
  notifications: boolean;
  onNotificationsChange(on: boolean): void;
  /** Whether the right-click menu offers the layout inspector. Owned by the caller (UI state). */
  devtools: boolean;
  onDevtoolsChange(on: boolean): void;
  /** Whether a new terminal joins the current chat at once. Owned by the caller (UI state). */
  newTabsVisible: boolean;
  onNewTabsVisibleChange(on: boolean): void;
}

/**
 * The AI settings dialog: a modal over the window. It loads the settings, and holds the state of the default model, the
 * context limit, the provider editor, the approval draft and the agent integration setting. The notices about settings.json stay above a tab strip
 * (Models, Approvals); every tab stays mounted, so a switch keeps the drafts. Focus moves in on open, stays in while open,
 * and goes back to where it was on close. Esc closes; a click on the backdrop closes. Unsaved changes are asked about
 * before they are dropped.
 */
export function SettingsDialog({ focusModel, reloadToken, tabRequest, onClose, onChanged, onViewLoaded, hideMarks, onHideMarksChange, queueMode, onQueueModeChange, thinkingMode, onThinkingModeChange, suggestPrompts, onSuggestPromptsChange, notifications, onNotificationsChange, devtools, onDevtoolsChange, newTabsVisible, onNewTabsVisibleChange }: SettingsDialogProps) {
  const titleId = useId();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  // The card's element, kept as state as well: the sheets draw into it, so they render once it exists.
  const [sheetHost, setSheetHost] = useState<HTMLDivElement | null>(null);
  const setDialogNode = useCallback((el: HTMLDivElement | null) => {
    dialogRef.current = el;
    setSheetHost(el);
  }, []);
  const backdropPressed = useRef(false);
  const [opener] = useState<Element | null>(() => document.activeElement);
  const [attempt, setAttempt] = useState(0);
  const [load, setLoad] = useState<LoadState>({ kind: 'loading' });
  const [presets, setPresets] = useState<ProviderPreset[]>([]);
  const [defaults, setDefaults] = useState<{ busy: boolean; error: string | null }>({ busy: false, error: null });
  const [limit, setLimit] = useState<{ text: string; error: string | null; busy: boolean }>({ text: '', error: null, busy: false });
  const [notice, setNotice] = useState<string | null>(null);
  const [editor, setEditor] = useState<EditorState | null>(null);
  // The add-provider picker sheet is open.
  const [picking, setPicking] = useState(false);
  const [askClose, setAskClose] = useState(false);
  const [recovery, setRecovery] = useState<RecoveryState>(NO_RECOVERY);
  // The Approvals section's edit, or null when it shows the saved settings. Its baseline is the view's approval settings.
  const [approvalDraft, setApprovalDraft] = useState<ApprovalDraft | null>(null);
  const [approvalSaving, setApprovalSaving] = useState(false);
  const [approvalError, setApprovalError] = useState<string | null>(null);
  // The Limits section's edit, or null when it shows the saved limits. Its baseline is the view's limits.
  const [limitsDraft, setLimitsDraft] = useState<LimitsDraft | null>(null);
  const [limitsSaving, setLimitsSaving] = useState(false);
  const [limitsError, setLimitsError] = useState<string | null>(null);
  // The agent integration setting is saved on each change (its own command), so it has its own busy and error state.
  const [integrationSave, setIntegrationSave] = useState<{ busy: boolean; error: string | null }>({ busy: false, error: null });
  // The "when I deny a call" setting is saved on each change too, so it has its own busy and error state.
  const [deniedSave, setDeniedSave] = useState<{ busy: boolean; error: string | null }>({ busy: false, error: null });
  // The automatic compaction checkbox is saved on each change, with the same busy and error pattern.
  const [autoCompactSave, setAutoCompactSave] = useState<{ busy: boolean; error: string | null }>({ busy: false, error: null });
  // undefined while the built-in list loads; null when it could not be read.
  const [builtinDeny, setBuiltinDeny] = useState<string[] | null | undefined>(undefined);
  // The active tab. The dialog opens on the first one, and a closed dialog forgets it.
  const [tab, setTab] = useState(SETTINGS_TABS[0].id);

  const view = load.kind === 'ready' ? load.view : null;
  const dirty = editor !== null && isDirty(editor.draft, editor.saved);
  const approvalDirty = view !== null && approvalDraft !== null && isApprovalDirty(approvalDraft, view.settings.approval);
  const approvalShown = view === null ? null : (approvalDraft ?? draftFromApproval(view.settings.approval));
  const limitsDirtyNow = view !== null && limitsDraft !== null && isLimitsDirty(limitsDraft, view.settings.limits);
  const limitsShown = view === null ? null : (limitsDraft ?? draftFromLimits(view.settings.limits));

  // Load the settings each time the dialog opens or Retry is pressed. The presets are static, so a failure only hides them.
  useEffect(() => {
    let live = true;
    api.getSettings().then(
      (v) => {
        if (live) {
          setLoad({ kind: 'ready', view: v });
          setLimit((l) => ({ ...l, text: limitText(v) }));
          onViewLoaded?.();
        }
      },
      (e: unknown) => {
        if (live) {
          setLoad({ kind: 'error', message: errorText(e) });
        }
      },
    );
    return () => {
      live = false;
    };
  }, [attempt]);

  useEffect(() => {
    let live = true;
    api.providerPresets().then(
      (list) => {
        if (live) {
          setPresets(list);
        }
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, []);

  // The built-in deny list is fixed in the backend, so it is read once. A failure shows as "not available" in the section.
  useEffect(() => {
    let live = true;
    api.approvalBuiltinDeny().then(
      (list) => {
        if (live) {
          setBuiltinDeny(list);
        }
      },
      () => {
        if (live) {
          setBuiltinDeny(null);
        }
      },
    );
    return () => {
      live = false;
    };
  }, []);

  // Focus moves into the dialog on open. Focus that leaves it (by a shortcut or the terminal taking it) comes back.
  useEffect(() => {
    dialogRef.current?.focus();
    const pull = (e: FocusEvent) => {
      const dialog = dialogRef.current;
      if (dialog && e.target instanceof Node && !dialog.contains(e.target)) {
        dialog.focus();
      }
    };
    document.addEventListener('focusin', pull);
    return () => document.removeEventListener('focusin', pull);
  }, []);

  // Focus goes back to the opener when the dialog is unmounted.
  useEffect(() => () => restoreFocus(opener), [opener]);

  // Focus is lost when the focused control unmounts itself (Keep editing, Remove, Retry) or is disabled while busy. The
  // browser then puts it on <body> without a focusin, so the listener above never sees it, and Esc would do nothing. After
  // each render, a dialog with no usable focus takes it itself, so Esc and Tab work at once. The check waits for a timer:
  // a commit from a blur (Tab out of the limit field) renders while the browser is still moving focus, when activeElement
  // is <body>, and an immediate check would take the focus from the control Tab is moving to.
  useEffect(() => {
    const timer = window.setTimeout(() => {
      const active = document.activeElement;
      if (!active || active === document.body || !active.isConnected || active.matches(':disabled')) {
        dialogRef.current?.focus({ preventScroll: true });
      }
    }, 0);
    return () => window.clearTimeout(timer);
  });

  const applyView = (v: SettingsView) => setLoad({ kind: 'ready', view: v });

  // A save in flight: closing now would offer to discard a change that is being saved, and would drop its result. Esc, the
  // backdrop and Close are ignored until it settles.
  const saving = editor?.saving === true || approvalSaving || limitsSaving || integrationSave.busy || deniedSave.busy || autoCompactSave.busy;

  // A tab request (the "Models refreshed" toast asks for Models): switch when its token changes. The token seen at
  // mount counts as seen, so a dialog that opens on Models does not switch again; a bump while open does.
  const tabRequestSeen = useRef(tabRequest?.token ?? 0);
  useEffect(() => {
    if (tabRequest === undefined || tabRequest.token === tabRequestSeen.current) {
      return;
    }
    tabRequestSeen.current = tabRequest.token;
    setTab(tabRequest.tab);
  }, [tabRequest]);

  // The settings changed in the background (a model refresh bumped reloadToken): refetch them while open. Not while
  // anything is busy: the effect reruns when the busy flags clear, and then the pending token is handled. A clean
  // editor is rebuilt from the fresh provider (its fetch note and tests kept); a dirty one keeps its draft and is
  // marked stale; a new-provider editor is untouched. Approval/limits drafts and the limit text are never clobbered.
  const reloadHandled = useRef(reloadToken ?? 0);
  const fetchBusy =
    saving ||
    editor?.fetching === true ||
    defaults.busy ||
    limit.busy ||
    recovery.busy !== null ||
    integrationSave.busy ||
    deniedSave.busy ||
    autoCompactSave.busy;
  useEffect(() => {
    if (reloadToken === undefined || reloadToken === reloadHandled.current || load.kind !== 'ready' || fetchBusy) {
      return;
    }
    const token = reloadToken;
    let live = true;
    api.getSettings().then(
      (v) => {
        if (!live) {
          return;
        }
        reloadHandled.current = token;
        setLoad({ kind: 'ready', view: v });
        setEditor((cur) => {
          if (cur === null || cur.forId === null) {
            return cur;
          }
          if (isDirty(cur.draft, cur.saved)) {
            return { ...cur, stale: true };
          }
          const provider = v.settings.providers.find((p) => p.id === cur.forId);
          if (provider === undefined) {
            return null;
          }
          const draft = draftFromProvider(provider, v.secrets[cur.forId]);
          return { ...newEditor(cur.forId, draft, draft), fetchNote: cur.fetchNote, tests: cur.tests };
        });
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [reloadToken, load.kind, fetchBusy]);

  const requestClose = () => {
    if (saving) {
      return;
    }
    if (dirty || approvalDirty || limitsDirtyNow) {
      setAskClose(true);
      return;
    }
    onClose();
  };

  // The question the close guard asks, naming what is unsaved. Two or more unsaved areas share one question.
  const unsavedCount = [dirty, approvalDirty, limitsDirtyNow].filter(Boolean).length;
  const discardQuestion =
    unsavedCount > 1
      ? 'Discard unsaved changes?'
      : dirty
        ? 'Discard unsaved provider changes?'
        : approvalDirty
          ? 'Discard unsaved approval changes?'
          : 'Discard unsaved limits changes?';

  const discardAndClose = () => {
    setEditor(null);
    setAskClose(false);
    onClose();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (askClose) {
        setAskClose(false);
      } else if (editor?.askDiscard) {
        setEditor({ ...editor, askDiscard: false });
      } else if (editor?.askDelete) {
        setEditor({ ...editor, askDelete: false });
      } else if (recovery.confirming) {
        setRecovery((r) => ({ ...r, confirming: false }));
      } else {
        requestClose();
      }
      return;
    }
    if (e.key === 'Tab') {
      // Tab moves within the dialog: from the last control to the first, and back. Controls in a hidden tab panel, and the
      // inactive tabs (tabindex -1), are not on the Tab order, so they are not the first or last stop.
      const items = Array.from(dialogRef.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? []).filter(
        (el) => el.closest('[hidden]') === null && el.getAttribute('tabindex') !== '-1',
      );
      if (items.length === 0) {
        e.preventDefault();
        return;
      }
      const first = items[0];
      const last = items[items.length - 1];
      const active = document.activeElement;
      if (e.shiftKey && (active === first || active === dialogRef.current)) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && active === last) {
        e.preventDefault();
        first.focus();
      }
    }
  };

  // Saves the default model. The chip in the status strip follows through onChanged.
  const saveDefault = (ref: ModelRef | null) => {
    setDefaults({ busy: true, error: null });
    api.setDefaultModel(ref).then(
      (v) => {
        applyView(v);
        setDefaults({ busy: false, error: null });
        onChanged();
      },
      (e: unknown) => setDefaults({ busy: false, error: errorText(e) }),
    );
  };

  // Changes the default model, clearing any variant: a new base model runs with the provider defaults.
  const setDefault = (key: string) => {
    if (view === null) {
      return;
    }
    const option = modelOptions(view.settings).find((o) => o.key === key);
    if (key !== BLANK_PRESET && option === undefined) {
      return;
    }
    saveDefault(option ? { ...option.ref, variant: null } : null);
  };

  // Changes the default model's variant ("" is the base model). The busy, error and applyView path is the model's.
  const setDefaultVariant = (variant: string) => {
    if (view === null) {
      return;
    }
    const current = view.settings.default_model;
    if (current === null) {
      return;
    }
    const next = variant === '' ? null : variant;
    if ((current.variant ?? null) === next) {
      return;
    }
    saveDefault({ ...current, variant: next });
  };

  // A commit in flight blocks the next one. The field is disabled while busy, and the blur that follows the focus moving off
  // it would otherwise send the same value again before the first call has come back. A ref, since state lags a render.
  const limitInFlight = useRef(false);

  const commitLimit = (text: string) => {
    if (view === null || limitInFlight.current) {
      return;
    }
    const plan = limitCommit(text, view.settings.global_context_limit);
    if (plan.kind === 'invalid') {
      setLimit((l) => ({ ...l, error: LIMIT_ERROR }));
      return;
    }
    if (plan.kind === 'unchanged') {
      setLimit((l) => ({ ...l, error: null }));
      return;
    }
    limitInFlight.current = true;
    setLimit((l) => ({ ...l, busy: true, error: null }));
    api.setGlobalContextLimit(plan.value).then(
      (v) => {
        limitInFlight.current = false;
        applyView(v);
        setLimit({ text: limitText(v), error: null, busy: false });
        onChanged();
      },
      (e: unknown) => {
        limitInFlight.current = false;
        setLimit((l) => ({ ...l, busy: false, error: errorText(e) }));
      },
    );
  };

  /** Opening or adding a provider while another has unsaved changes is refused, with the reason shown. */
  const mayReplaceEditor = (): boolean => {
    if (dirty) {
      setNotice('Save or cancel the open provider first.');
      return false;
    }
    return true;
  };

  const openProvider = (id: string) => {
    if (view === null || !mayReplaceEditor()) {
      return;
    }
    if (editor?.forId === id) {
      setEditor(null);
      return;
    }
    const provider = view.settings.providers.find((p) => p.id === id);
    if (provider === undefined) {
      return;
    }
    const draft = draftFromProvider(provider, view.secrets[id]);
    setEditor(newEditor(id, draft, draft));
    setNotice(null);
  };

  const addProvider = (key: string) => {
    if (view === null || !mayReplaceEditor()) {
      return;
    }
    const taken = view.settings.providers.map((p) => p.id);
    let draft: ProviderDraft;
    if (key === BLANK_PRESET) {
      draft = draftNew();
    } else {
      const preset = presets.find((p) => p.key === key);
      if (preset === undefined) {
        return;
      }
      draft = draftFromPreset(preset, taken);
    }
    // A new provider's baseline is the draft it starts from, so it is clean until something is typed or added.
    setEditor(newEditor(null, draft, draft));
    setNotice(null);
  };

  const cancelEditor = () => {
    setEditor(null);
    setNotice(null);
  };

  // Esc, the close button and a backdrop click on the editor sheet. A question already showing is dismissed first. A draft with
  // unsaved changes asks before it is dropped (the sheet stays open until then). A saving editor does not close.
  const closeEditor = () => {
    if (editor === null || editor.saving) {
      return;
    }
    if (editor.askDelete || editor.askDiscard) {
      setEditor({ ...editor, askDelete: false, askDiscard: false });
      return;
    }
    if (dirty) {
      setEditor({ ...editor, askDiscard: true });
      return;
    }
    cancelEditor();
  };

  // The picker sheet: Add provider opens it, and a preset (or the blank provider) starts the editor. Refused while a provider
  // has unsaved changes, as opening one is.
  const openPicker = () => {
    if (view === null || !mayReplaceEditor()) {
      return;
    }
    setPicking(true);
  };

  const pickPreset = (key: string) => {
    setPicking(false);
    addProvider(key);
  };

  // The save button is disabled while saving. This ref guard holds for any other call (a second click or key) that lands before
  // that render, since the state read by the handler is the one from the render the click came from.
  const saveInFlight = useRef(false);

  const save = () => {
    if (view === null || editor === null || editor.saving || editor.stale || saveInFlight.current) {
      return;
    }
    const input = buildSaveInput(editor.draft);
    // An existing provider: send the models as loaded (the backend refuses if they changed in the background) and
    // carry a renamed default model's reference in the same save.
    if (editor.forId !== null && editor.saved !== null) {
      input.base_models = buildSaveInput(editor.saved).provider.models;
      const carried = carriedDefault(editor.saved, editor.draft, editor.forId, view.settings.default_model);
      if (carried !== undefined) {
        input.default_model = carried;
      }
    }
    const id = input.provider.id;
    saveInFlight.current = true;
    setAskClose(false);
    setEditor({ ...editor, saving: true, saveError: null });
    api.saveProvider(input).then(
      (v) => {
        saveInFlight.current = false;
        applyView(v);
        const provider = v.settings.providers.find((p) => p.id === id);
        if (provider === undefined) {
          setEditor(null);
        } else {
          // The draft is rebuilt from the saved provider: the typed secrets are gone, and the stored flags are the new ones.
          const draft = draftFromProvider(provider, v.secrets[id]);
          setEditor(newEditor(id, draft, draft));
        }
        setNotice(null);
        onChanged();
      },
      (e: unknown) => {
        saveInFlight.current = false;
        setEditor((cur) => (cur ? { ...cur, saving: false, saveError: errorText(e) } : cur));
      },
    );
  };

  const deleteProvider = () => {
    if (editor === null || editor.forId === null || editor.stale) {
      return;
    }
    const id = editor.forId;
    setEditor({ ...editor, saving: true, saveError: null, askDelete: false });
    api.deleteProvider(id).then(
      (v) => {
        applyView(v);
        setEditor(null);
        setNotice(null);
        onChanged();
      },
      (e: unknown) => setEditor((cur) => (cur ? { ...cur, saving: false, saveError: errorText(e) } : cur)),
    );
  };

  const fetchModels = () => {
    if (editor === null || editor.forId === null || editor.stale) {
      return;
    }
    const id = editor.forId;
    setEditor({ ...editor, fetching: true, fetchNote: null, fetchError: null });
    api.fetchModels(id).then(
      (out) => {
        applyView(out.view);
        const provider = out.view.settings.providers.find((p) => p.id === id);
        setEditor((cur) => {
          if (cur === null || cur.forId !== id) {
            return cur;
          }
          if (provider === undefined) {
            return null;
          }
          const draft = draftFromProvider(provider, out.view.secrets[id]);
          return { ...newEditor(id, draft, draft), fetchNote: fetchSummaryText(out.summary) };
        });
        onChanged();
      },
      (e: unknown) => setEditor((cur) => (cur && cur.forId === id ? { ...cur, fetching: false, fetchError: errorText(e) } : cur)),
    );
  };

  const testModel = (modelId: string) => {
    if (editor === null || editor.forId === null || editor.stale) {
      return;
    }
    const id = editor.forId;
    const show = (state: TestState) =>
      setEditor((cur) => (cur && cur.forId === id ? { ...cur, tests: { ...cur.tests, [modelId]: state } } : cur));
    show({ kind: 'running' });
    api.testConnection(id, modelId).then(
      (result) => show({ kind: 'done', result }),
      (e: unknown) => show({ kind: 'failed', message: errorText(e) }),
    );
  };

  /**
   * A recovery action: revert, use the last working copy, or reload the file. Refused while a provider has unsaved changes,
   * since the file underneath it changes. On success the returned view replaces the dialog's, and the status is read again.
   */
  const runRecovery = (action: RecoverAction | 'reload') => {
    if (view === null || recovery.busy !== null || !mayReplaceEditor()) {
      setRecovery((r) => ({ ...r, confirming: false }));
      return;
    }
    setRecovery({ busy: action, confirming: false, error: null });
    const call = action === 'reload' ? api.reloadSettings() : api.recoverSettings(action);
    call.then(
      (v) => {
        applyView(v);
        setEditor(null);
        setAskClose(false);
        setDefaults({ busy: false, error: null });
        setLimit({ text: limitText(v), error: null, busy: false });
        setApprovalDraft(null);
        setApprovalError(null);
        setLimitsDraft(null);
        setLimitsError(null);
        setRecovery(NO_RECOVERY);
        onChanged();
      },
      (e: unknown) => setRecovery((r) => ({ ...r, busy: null, error: errorText(e) })),
    );
  };

  /** Saves the agent integration setting as soon as it changes. A refused save shows its message; the box shows the saved value. */
  const setAgentRequests = (value: AgentRequests) => {
    if (view === null || integrationSave.busy) {
      return;
    }
    setIntegrationSave({ busy: true, error: null });
    api.setIntegrationSettings({ agent_requests: value }).then(
      (v) => {
        applyView(v);
        setIntegrationSave({ busy: false, error: null });
      },
      (e: unknown) => setIntegrationSave({ busy: false, error: errorText(e) }),
    );
  };

  /**
   * Saves what a denied call does as soon as it changes. `set_agent_settings` takes the whole struct, so both fields are
   * sent. A refused save shows its message; the choice shows the saved value.
   */
  const setOnDenied = (value: OnDenied) => {
    if (view === null || deniedSave.busy) {
      return;
    }
    setDeniedSave({ busy: true, error: null });
    api.setAgentSettings(agentSettingsInput(view.settings.agent, { on_denied: value })).then(
      (v) => {
        applyView(v);
        setDeniedSave({ busy: false, error: null });
      },
      (e: unknown) => setDeniedSave({ busy: false, error: errorText(e) }),
    );
  };

  /** Saves automatic compaction as soon as it changes, sending both agent settings. */
  const setAutoCompact = (value: boolean) => {
    if (view === null || autoCompactSave.busy) {
      return;
    }
    setAutoCompactSave({ busy: true, error: null });
    api.setAgentSettings(agentSettingsInput(view.settings.agent, { auto_compact: value })).then(
      (v) => {
        applyView(v);
        setAutoCompactSave({ busy: false, error: null });
      },
      (e: unknown) => setAutoCompactSave({ busy: false, error: errorText(e) }),
    );
  };

  /** Saves the Approvals draft. The backend checks the rules; a refused save shows its message and keeps the draft. */
  const saveApproval = () => {
    if (view === null || approvalDraft === null || approvalSaving) {
      return;
    }
    setApprovalSaving(true);
    setApprovalError(null);
    api.setApprovalSettings(approvalInput(approvalDraft)).then(
      (v) => {
        applyView(v);
        setApprovalDraft(null);
        setApprovalSaving(false);
        onChanged();
      },
      (e: unknown) => {
        setApprovalSaving(false);
        setApprovalError(errorText(e));
      },
    );
  };

  /** Saves the Limits draft. The backend checks the ranges; a refused save shows its message and keeps the draft. */
  const saveLimits = () => {
    if (view === null || limitsDraft === null || limitsSaving) {
      return;
    }
    const input = limitsInput(limitsDraft);
    if (input === null) {
      return;
    }
    setLimitsSaving(true);
    setLimitsError(null);
    api.setLimitsSettings(input).then(
      (v) => {
        applyView(v);
        setLimitsDraft(null);
        setLimitsSaving(false);
        onChanged();
      },
      (e: unknown) => {
        setLimitsSaving(false);
        setLimitsError(errorText(e));
      },
    );
  };

  const locked = view !== null && view.load_error !== null;
  // The Approvals and Limits sections are read-only while settings.json is not in use (broken, last good, or a load error).
  const approvalLocked = locked || (view !== null && recoveryKind(view.settings_state) !== 'ok');
  const limitsLocked = approvalLocked;
  const takenIds = view === null ? [] : view.settings.providers.filter((p) => p.id !== editor?.forId).map((p) => p.id);

  // The editor's props, for its body and its footer (both drawn in the editor sheet). Null when no editor is open.
  let editorProps: ProviderEditorProps | null = null;
  if (editor !== null && view !== null) {
    const defaultModel = view.settings.default_model;
    const ownsDefault = defaultModel !== null && defaultModel.provider_id === editor.forId;
    editorProps = {
      draft: editor.draft,
      saved: editor.saved,
      problems: validateDraft(editor.draft, takenIds),
      takenIds,
      locked,
      stale: editor.stale,
      saving: editor.saving,
      saveError: editor.saveError,
      defaultModelKey: defaultModelKey(editor.saved, editor.forId, defaultModel),
      defaultVariantId: ownsDefault ? (defaultModel.variant ?? null) : null,
      fetching: editor.fetching,
      fetchNote: editor.fetchNote,
      fetchError: editor.fetchError,
      tests: editor.tests,
      askDelete: editor.askDelete,
      askDiscard: editor.askDiscard,
      onChange: (draft) => setEditor((cur) => (cur ? { ...cur, draft } : cur)),
      onSave: save,
      onAskDelete: (ask) => setEditor((cur) => (cur ? { ...cur, askDelete: ask } : cur)),
      onDelete: deleteProvider,
      onAskDiscard: (ask) => setEditor((cur) => (cur ? { ...cur, askDiscard: ask } : cur)),
      onCancel: cancelEditor,
      onFetch: fetchModels,
      onTest: testModel,
    };
  }

  // The tabs whose draft is dirty: a dot on the tab, and the close guard's question.
  const dirtyTabs: string[] = [];
  if (dirty) {
    dirtyTabs.push('models');
  }
  if (approvalDirty) {
    dirtyTabs.push('approvals');
  }
  if (limitsDirtyNow) {
    dirtyTabs.push('limits');
  }

  const modelsPanel = (
    <SettingsBody
      load={load}
      locked={locked}
      focusModel={focusModel}
      defaults={defaults}
      limit={limit}
      notice={notice}
      openId={editor?.forId ?? null}
      onRetry={() => {
        setLoad({ kind: 'loading' });
        setAttempt((a) => a + 1);
      }}
      onDefault={setDefault}
      onVariant={setDefaultVariant}
      onLimitText={(text) => setLimit((l) => ({ ...l, text, error: null }))}
      onLimitCommit={() => commitLimit(limit.text)}
      onLimitClear={() => {
        setLimit((l) => ({ ...l, text: '' }));
        commitLimit('');
      }}
      onAutoCompactChange={setAutoCompact}
      autoCompactBusy={autoCompactSave.busy}
      autoCompactError={autoCompactSave.error}
      onOpenProvider={openProvider}
      onAddProvider={openPicker}
    />
  );

  const approvalsPanel =
    view !== null && approvalShown !== null ? (
      <ApprovalSection
        draft={approvalShown}
        dirty={approvalDirty}
        locked={approvalLocked}
        saving={approvalSaving}
        saveError={approvalError}
        builtinDeny={builtinDeny}
        integration={view.settings.integration.agent_requests}
        integrationBusy={integrationSave.busy}
        integrationError={integrationSave.error}
        onIntegrationChange={setAgentRequests}
        onDenied={view.settings.agent.on_denied}
        deniedBusy={deniedSave.busy}
        deniedError={deniedSave.error}
        onDeniedChange={setOnDenied}
        onChange={(draft) => {
          setApprovalDraft(draft);
          setApprovalError(null);
        }}
        onSave={saveApproval}
        onUndo={() => {
          setApprovalDraft(null);
          setApprovalError(null);
        }}
      />
    ) : null;

  const limitsPanel =
    view !== null && limitsShown !== null ? (
      <LimitsSection
        draft={limitsShown}
        dirty={limitsDirtyNow}
        locked={limitsLocked}
        saving={limitsSaving}
        saveError={limitsError}
        onChange={(draft) => {
          setLimitsDraft(draft);
          setLimitsError(null);
        }}
        onSave={saveLimits}
        onReset={() => {
          setLimitsDraft(defaultDraft());
          setLimitsError(null);
        }}
      />
    ) : null;

  const terminalPanel = (
    <>
      <TerminalSection
        hideMarks={hideMarks}
        onHideMarksChange={onHideMarksChange}
        newTabsVisible={newTabsVisible}
        onNewTabsVisibleChange={onNewTabsVisibleChange}
      />
      <QueueSection queueMode={queueMode} onQueueModeChange={onQueueModeChange} />
      <ThinkingSection thinkingMode={thinkingMode} onThinkingModeChange={onThinkingModeChange} />
      <SuggestSection suggestPrompts={suggestPrompts} onSuggestPromptsChange={onSuggestPromptsChange} />
      <NotifySection notifications={notifications} onNotificationsChange={onNotificationsChange} />
      <DevtoolsSection devtools={devtools} onDevtoolsChange={onDevtoolsChange} />
    </>
  );

  const aboutPanel = <AboutSection />;

  // The MCP and Skills tabs load when shown: `active` says whether the tab is the selected one, and `locked` makes their
  // edits read-only while settings.json is not in use (like Approvals and Limits).
  const mcpPanel = <McpTab active={tab === 'mcp'} locked={approvalLocked} />;
  const skillsPanel = <SkillsTab active={tab === 'skills'} locked={approvalLocked} />;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        backdropPressed.current = e.target === e.currentTarget;
      }}
      onClick={(e) => {
        // Only a press and release on the backdrop itself closes it, so a drag that ends outside a field does not.
        if (backdropPressed.current && e.target === e.currentTarget) {
          requestClose();
        }
      }}
    >
      <div
        ref={setDialogNode}
        className="settings-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        onKeyDown={onKeyDown}
      >
        <SheetHostContext.Provider value={sheetHost}>
          <header className="settings-head">
            <h2 className="settings-title" id={titleId}>
              AI settings
            </h2>
          </header>
          <SettingsNotices
            view={view}
            recovery={recovery}
            onCheckAgain={() => {
              setLoad({ kind: 'loading' });
              setAttempt((a) => a + 1);
            }}
            onAskRevert={(ask) => setRecovery((r) => ({ ...r, confirming: ask, error: null }))}
            onRecover={runRecovery}
            onReload={() => runRecovery('reload')}
          />
          <SettingsTabs
            label="AI settings sections"
            tabs={SETTINGS_TABS}
            selected={tab}
            dirty={dirtyTabs}
            onSelect={setTab}
            panel={(id) =>
              id === 'approvals'
                ? approvalsPanel
                : id === 'mcp'
                  ? mcpPanel
                  : id === 'skills'
                    ? skillsPanel
                    : id === 'limits'
                      ? limitsPanel
                      : id === 'terminal'
                        ? terminalPanel
                        : id === 'about'
                          ? aboutPanel
                          : modelsPanel
            }
          />
          <footer className="settings-foot">
            {askClose ? (
              <>
                <span className="settings-warn">{discardQuestion}</span>
                <button type="button" className="settings-danger" onClick={discardAndClose}>
                  Discard and close
                </button>
                <button type="button" onClick={() => setAskClose(false)}>
                  Keep editing
                </button>
              </>
            ) : (
              <button type="button" disabled={saving} onClick={requestClose}>
                Close
              </button>
            )}
          </footer>
          {editorProps !== null && editor !== null && (
            <Sheet
              key="editor"
              title={editor.forId === null ? 'New provider' : `Edit provider · ${editor.draft.name}`}
              wide
              onClose={closeEditor}
              footer={<ProviderEditorFoot {...editorProps} />}
            >
              <ProviderEditor key={editor.forId ?? 'new'} {...editorProps} />
            </Sheet>
          )}
          {picking && editor === null && (
            <Sheet
              key="picker"
              title="Add a provider"
              onClose={() => setPicking(false)}
              footer={
                <button type="button" onClick={() => setPicking(false)}>
                  Cancel
                </button>
              }
            >
              <PresetPicker presets={presets} onPick={pickPreset} />
            </Sheet>
          )}
        </SheetHostContext.Provider>
      </div>
    </div>
  );
}
