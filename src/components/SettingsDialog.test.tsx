import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { NO_RECOVERY, PresetPicker, SETTINGS_TABS, SettingsBody, SettingsDialog, SettingsNotices, storeNote } from './SettingsDialog';
import type { LoadState, SettingsBodyProps, SettingsNoticesProps } from './SettingsDialog';
import { modelRefKey } from '../lib/settingsForm';
import type { Provider, ProviderPreset, Settings, SettingsView } from '../lib/types';

const ACME: Provider = {
  id: 'acme',
  name: 'Acme',
  chat_url: 'https://api.acme.test/v1/chat/completions',
  models_url: null,
  headers: [{ name: 'X-Key', value: '', secret: true }],
  stream: true,
  max_tokens: null,
  models: [
    { id: 'big/one', context_limit: null, provider_context: 128000, source: 'fetched' },
    { id: 'mini', context_limit: 4000, provider_context: null, source: 'custom' },
  ],
};

const LOCAL: Provider = {
  id: 'local',
  name: 'Local box',
  chat_url: 'http://localhost:8080/v1/chat/completions',
  models_url: null,
  headers: [],
  stream: true,
  max_tokens: null,
  models: [],
};

const SETTINGS: Settings = {
  version: 1,
  providers: [ACME, LOCAL],
  default_model: { provider_id: 'acme', model_id: 'big/one' },
  global_context_limit: 8000,
  approval: { mode: 'manual', allow: [], deny: [], nested: 'ask' },
  integration: { agent_requests: 'ask' },
  agent: { on_denied: 'continue', auto_compact: true },
  limits: { max_model_calls: 50, model_calls_unlimited: false, max_poll_calls: 60, max_commands_per_turn: 30, max_wait_minutes: 30 },
  mcp: { servers: [] },
};

function view(over: Partial<SettingsView> = {}): SettingsView {
  return {
    settings: SETTINGS,
    secrets: {
      acme: { api_key: true, headers: [] },
      local: { api_key: false, headers: [] },
    },
    store_kind: 'keychain',
    load_error: null,
    settings_state: { kind: 'ok', reason: null, last_good_available: false, path: '/config/settings.json' },
    ...over,
  };
}

const PRESET: ProviderPreset = {
  key: 'openrouter',
  label: 'OpenRouter',
  provider: { ...ACME, id: 'openrouter', name: 'OpenRouter', chat_url: 'https://openrouter.ai/api/v1/chat/completions' },
  needs_key: true,
  note: '',
};

const NOOP = () => undefined;

function props(over: Partial<SettingsBodyProps> = {}): SettingsBodyProps {
  const load: LoadState = over.load ?? { kind: 'ready', view: view() };
  return {
    load,
    locked: false,
    defaults: { busy: false, error: null },
    limit: { text: '8000', error: null, busy: false },
    notice: null,
    openId: null,
    onRetry: NOOP,
    onDefault: NOOP,
    onVariant: NOOP,
    onLimitText: NOOP,
    onLimitCommit: NOOP,
    onLimitClear: NOOP,
    onAutoCompactChange: NOOP,
    autoCompactBusy: false,
    autoCompactError: null,
    onOpenProvider: NOOP,
    onAddProvider: NOOP,
    ...over,
  };
}

const html = (over: Partial<SettingsBodyProps> = {}) => renderToStaticMarkup(<SettingsBody {...props(over)} />);

/** The notices above the tabs (the recovery panel, the load banner), for a view. Empty when there is nothing to say. */
function noticesProps(over: Partial<SettingsNoticesProps> = {}): SettingsNoticesProps {
  return {
    view: view(),
    recovery: NO_RECOVERY,
    onCheckAgain: NOOP,
    onAskRevert: NOOP,
    onRecover: NOOP,
    onReload: NOOP,
    ...over,
  };
}

const notices = (over: Partial<SettingsNoticesProps> = {}) => renderToStaticMarkup(<SettingsNotices {...noticesProps(over)} />);

describe('SETTINGS_TABS', () => {
  it('Models first, then Approvals, MCP, Skills, Limits, Terminal and About, each with its label', () => {
    expect(SETTINGS_TABS.map((t) => [t.id, t.label])).toEqual([
      ['models', 'Models'],
      ['approvals', 'Approvals'],
      ['mcp', 'MCP'],
      ['skills', 'Skills'],
      ['limits', 'Limits'],
      ['terminal', 'Terminal'],
      ['about', 'About'],
    ]);
  });
});

/** The opening tag of the option with this value, or ''. */
function optionTag(out: string, value: string): string {
  const escaped = value.replace(/&/g, '&amp;').replace(/"/g, '&quot;');
  return out.match(new RegExp(`<option[^>]*value="${escaped.replace(/[[\]]/g, '\\$&')}"[^>]*>`))?.[0] ?? '';
}

describe('SettingsBody: load states', () => {
  it('loading shows a line and nothing else', () => {
    const out = html({ load: { kind: 'loading' } });
    expect(out).toContain('Loading settings...');
    expect(out).not.toContain('Default model');
  });

  it('a failed load shows the message with Retry', () => {
    const out = html({ load: { kind: 'error', message: 'store is gone' } });
    expect(out).toContain('role="alert"');
    expect(out).toContain('Could not load the AI settings: store is gone');
    expect(out).toContain('>Retry</button>');
  });
});

describe('SettingsBody: broken settings file', () => {
  const broken = view({ load_error: 'settings are invalid: not valid JSON', settings: { ...SETTINGS, providers: [] } });

  it('shows the banner with the reason, and says changes are disabled', () => {
    const out = notices({ view: broken });
    expect(out).toContain(
      'settings.json could not be read: settings are invalid: not valid JSON. Changes are disabled until it is fixed or removed.',
    );
    expect(out).toContain('>Check again</button>');
  });

  it('disables the default model, the context limit, and adding a provider', () => {
    const out = html({ load: { kind: 'ready', view: broken }, locked: true });
    expect(out).toMatch(/<select[^>]*id="[^"]*-default"[^>]*disabled=""/);
    expect(out).toMatch(/<input[^>]*id="[^"]*-limit"[^>]*disabled=""/);
    expect(out).toMatch(/<button[^>]*disabled=""[^>]*>Add provider<\/button>/);
  });

  it('a readable file has no banner', () => {
    expect(html()).not.toContain('could not be read');
    expect(notices()).toBe('');
  });
});

describe('SettingsBody: store note', () => {
  it('keychain and file each have their sentence', () => {
    expect(storeNote('keychain')).toBe('API keys are stored in the macOS Keychain.');
    expect(storeNote('file')).toBe('API keys are stored in the file named by WATT_SECRETS_FILE.');
    expect(html()).toContain('API keys are stored in the macOS Keychain.');
    expect(html({ load: { kind: 'ready', view: view({ store_kind: 'file' }) } })).toContain('WATT_SECRETS_FILE');
  });
});

describe('SettingsBody: default model', () => {
  it('lists every model of every provider, labelled "Provider · model", with None first', () => {
    const out = html();
    expect(out).toContain('None (mock agent)');
    expect(out).toContain('Acme · big/one');
    expect(out).toContain('Acme · mini');
    expect(out.indexOf('None (mock agent)')).toBeLessThan(out.indexOf('Acme · big/one'));
  });

  it('the current default is the selected option, and only that one', () => {
    const out = html();
    const key = modelRefKey({ provider_id: 'acme', model_id: 'big/one' });
    expect(optionTag(out, key)).toContain('selected=""');
    expect(optionTag(out, modelRefKey({ provider_id: 'acme', model_id: 'mini' }))).not.toContain('selected');
    expect(optionTag(out, '')).not.toContain('selected');
  });

  it('with no models, it says how to get one, and the hint says what it is for', () => {
    const out = html({ load: { kind: 'ready', view: view({ settings: { ...SETTINGS, providers: [LOCAL], default_model: null } }) } });
    expect(out).toContain('No models yet. Add one to a provider below.');
    expect(html()).toContain('Used for new messages. A running conversation keeps its history.');
  });

  it('a failed change shows its error, as an alert', () => {
    const out = html({ defaults: { busy: false, error: 'the default model cannot be used' } });
    expect(out).toContain('role="alert"');
    expect(out).toContain('the default model cannot be used');
  });
});

describe('SettingsBody: variant select', () => {
  const VARIANTS = {
    ...SETTINGS,
    providers: [
      {
        ...ACME,
        models: [
          {
            id: 'big/one',
            context_limit: null,
            provider_context: 128000,
            source: 'fetched' as const,
            variants: [
              { id: 'high', label: 'High effort', body: { reasoning: { effort: 'high' } }, source: 'manual' as const },
              { id: 'low', label: 'Low', body: { reasoning: { effort: 'low' } }, source: 'auto' as const },
            ],
          },
        ],
      },
    ],
    default_model: { provider_id: 'acme', model_id: 'big/one', variant: 'high' },
  };

  /** The variant select's opening tag, or ''. */
  function variantTag(out: string): string {
    return out.match(/<select[^>]*id="[^"]*-variant"[^>]*>/)?.[0] ?? '';
  }

  it('lists Model default and the effective variants, tagging the manual ones, with the current one selected', () => {
    const out = html({ load: { kind: 'ready', view: view({ settings: VARIANTS }) } });
    expect(variantTag(out)).not.toContain('disabled');
    expect(out).toContain('>Model default</option>');
    expect(out).toContain('>High effort (manual)</option>');
    expect(out).toContain('>Low</option>');
    expect(optionTag(out, 'high')).toContain('selected=""');
    expect(optionTag(out, 'low')).not.toContain('selected');
    expect(optionTag(out, '')).not.toContain('selected');
  });

  it('with no default model it is disabled with only Model default', () => {
    const out = html({ load: { kind: 'ready', view: view({ settings: { ...VARIANTS, default_model: null } }) } });
    expect(variantTag(out)).toContain('disabled');
    expect(out).toContain('>Model default</option>');
    expect(out).not.toContain('(manual)</option>');
  });

  it('with a model without variants it is disabled', () => {
    const out = html();
    expect(variantTag(out)).toContain('disabled');
    expect(out).toContain('>Model default</option>');
  });

  it('busy and locked disable it, like the model select', () => {
    expect(variantTag(html({ defaults: { busy: true, error: null } }))).toContain('disabled');
    expect(variantTag(html({ load: { kind: 'ready', view: view() }, locked: true }))).toContain('disabled');
  });
});

describe('SettingsBody: global context limit', () => {
  it('shows the limit, and its hint', () => {
    const out = html();
    expect(out).toMatch(/<input[^>]*id="[^"]*-limit"[^>]*value="8000"/);
    expect(out).toContain('Caps how much conversation is sent. Per-model limits below can lower it further.');
  });

  it('with no limit, the input says so', () => {
    const out = html({ limit: { text: '', error: null, busy: false } });
    expect(out).toMatch(/<input[^>]*id="[^"]*-limit"[^>]*placeholder="No limit"/);
  });

  it('a bad entry shows its message as an alert', () => {
    const out = html({ limit: { text: '0', error: 'Enter a whole number of at least 1, or clear the field.', busy: false } });
    expect(out).toContain('Enter a whole number of at least 1, or clear the field.');
  });

  it('offers automatic compaction under the context limit, checked for the saved default-on setting', () => {
    const out = html();
    expect(out).toMatch(/<label class="settings-check"><input type="checkbox" checked=""[^>]*>Compact older context automatically<\/label>/);
    expect(out).toContain('On by default. When the context nears the model&#x27;s limit, older messages are summarised in the background');
  });

  it('shows the saved off value, and disables the checkbox while busy or locked', () => {
    const off = view({ settings: { ...SETTINGS, agent: { ...SETTINGS.agent, auto_compact: false } } });
    expect(html({ load: { kind: 'ready', view: off } })).toMatch(
      /<label class="settings-check"><input type="checkbox"[^>]*>Compact older context automatically<\/label>/,
    );
    expect(html({ autoCompactBusy: true })).toMatch(/type="checkbox" disabled="" checked=""/);
    expect(html({ locked: true })).toMatch(/type="checkbox" disabled="" checked=""/);
    expect(html({ autoCompactError: 'settings.json could not be saved' })).toContain('settings.json could not be saved');
  });
});

describe('SettingsBody: providers', () => {
  it('an empty list says how to add one', () => {
    const out = html({ load: { kind: 'ready', view: view({ settings: { ...SETTINGS, providers: [] } }) } });
    expect(out).toContain('No providers yet. Add one to use an AI model.');
  });

  it('each row shows the name, the chat host, the key state and the model count', () => {
    const out = html();
    expect(out).toContain('Acme');
    expect(out).toContain('api.acme.test');
    expect(out).toContain('key stored');
    expect(out).toContain('2 models');
    expect(out).toContain('Local box');
    expect(out).toContain('no key');
    expect(out).toContain('0 models');
  });

  it('only the default model’s provider is marked default', () => {
    // The default marker is a tag in the row; the default-model select has no tag.
    const out = html();
    expect(out.split('settings-tag-accent">default<').length).toBe(2);
    expect(out.indexOf('>default<')).toBeGreaterThan(out.indexOf('Acme'));
    expect(out.indexOf('>default<')).toBeLessThan(out.indexOf('Local box'));
  });

  it('the open provider has its row expanded; its editor is in a sheet, not in the list', () => {
    const out = html({ openId: 'acme' });
    expect(out).toContain('aria-expanded="true"');
    expect(out.split('aria-expanded="true"').length).toBe(2);
    expect(out).not.toContain('settings-editor');
  });

  it('a notice about the open editor is shown as a status line', () => {
    const out = html({ notice: 'Save or cancel the open provider first.' });
    expect(out).toContain('role="status"');
    expect(out).toContain('Save or cancel the open provider first.');
  });

  it('the add control is one button, with no preset select: it opens the picker', () => {
    const out = html();
    expect(out).toContain('>Add provider</button>');
    expect(out).not.toContain('-preset');
  });

  it('a provider name is shown as text, not markup', () => {
    const named = { ...ACME, name: '<img src=x>' };
    const out = html({ load: { kind: 'ready', view: view({ settings: { ...SETTINGS, providers: [named] } }) } });
    expect(out).not.toContain('<img src=x>');
    expect(out).toContain('&lt;img src=x&gt;');
  });
});

describe('PresetPicker', () => {
  const picker = (presets: ProviderPreset[] = [PRESET]) => renderToStaticMarkup(<PresetPicker presets={presets} onPick={NOOP} />);

  it('offers the blank provider first, then each preset with its chat host and whether it needs a key', () => {
    const out = picker();
    expect(out.indexOf('Blank provider')).toBeLessThan(out.indexOf('OpenRouter'));
    expect(out).toContain('openrouter.ai');
    expect(out).toContain('needs a key');
  });

  it('each choice is a button, and the blank provider takes the focus when the picker opens', () => {
    const out = picker();
    expect(out.split('class="settings-preset"').length).toBe(3);
    expect(out.split('data-autofocus').length).toBe(2);
    expect(out.indexOf('data-autofocus')).toBeLessThan(out.indexOf('Blank provider'));
  });

  it('a preset with a note shows it, and one without shows none', () => {
    expect(picker([{ ...PRESET, note: 'Free tier only.' }])).toContain('Free tier only.');
    expect(picker()).not.toContain('Free tier only.');
  });
});

describe('SettingsBody: secret store warning', () => {
  it('shows a warning banner when the secret store could not be read, even with no recovery or load error', () => {
    const out = notices({ view: view({ secrets_error: 'Keychain failed' }) });
    expect(out).toContain('settings-banner settings-banner-warn');
    expect(out).toContain('role="status"');
    expect(out).toContain('API keys could not be checked because the secret store failed (Keychain failed)');
    expect(out).toContain('providers still load, but key presence is unknown');
    expect(out).not.toContain('settings-recovery');
  });

  it('shows alongside the load banner, and hides with no error', () => {
    const out = notices({ view: view({ load_error: 'gone', secrets_error: 'Keychain failed' }) });
    expect(out).toContain('could not be read');
    expect(out).toContain('could not be checked');
    expect(notices()).toBe('');
  });
});

describe('SettingsBody: recovery panel (settings.json cannot be used)', () => {
  const REASON = 'settings are invalid: not valid JSON';
  const BROKEN_STATE = { kind: 'broken' as const, reason: REASON, last_good_available: true, path: '/config/settings.json' };
  const LAST_GOOD_STATE = { kind: 'last_good' as const, reason: REASON, last_good_available: true, path: '/config/settings.json' };
  const NO_LAST_GOOD_STATE = { kind: 'broken' as const, reason: REASON, last_good_available: false, path: '/config/settings.json' };
  const withState = (settings_state: SettingsView['settings_state'], over: Partial<SettingsNoticesProps> = {}) =>
    notices({
      view: view({ settings_state, load_error: settings_state.kind === 'ok' ? null : REASON }),
      ...over,
    });

  it('ok: no recovery panel and no recovery buttons', () => {
    const out = notices();
    expect(out).not.toContain('settings-recovery');
    expect(out).not.toContain('Reload settings file');
    expect(out).not.toContain('Revert to last working settings');
  });

  it('broken with a last working copy: the reason, the path, Revert, Use and Reload, and the use-last explanation', () => {
    const out = withState(BROKEN_STATE);
    expect(out).toContain('settings-recovery');
    expect(out).toContain('settings.json is broken');
    expect(out).toContain(`The file could not be used: ${REASON}`);
    expect(out).toContain('class="settings-path">/config/settings.json</p>');
    expect(out).toContain('>Revert to last working settings</button>');
    expect(out).toContain('>Use last working settings this session</button>');
    expect(out).toContain('>Reload settings file</button>');
    expect(out).toContain('settings.json stays as it is on disk; editing is disabled until you fix it and reload or restart.');
    expect(out).toContain('Changes are disabled until the file is fixed, reverted or reloaded.');
  });

  it('broken without a last working copy: the reason, the path and Reload only', () => {
    const out = withState(NO_LAST_GOOD_STATE);
    expect(out).toContain(REASON);
    expect(out).toContain('/config/settings.json');
    expect(out).toContain('>Reload settings file</button>');
    expect(out).not.toContain('Revert to last working settings');
    expect(out).not.toContain('Use last working settings this session');
  });

  it('last good: the running state, Revert and Reload, with no Use button (it is already in use)', () => {
    const out = withState(LAST_GOOD_STATE);
    expect(out).toContain('Running on the last working settings');
    expect(out).toContain('>Revert to last working settings</button>');
    expect(out).toContain('>Reload settings file</button>');
    expect(out).not.toContain('Use last working settings this session');
    expect(out).toContain('settings.json stays as it is on disk');
  });

  it('the rest of the dialog is read-only while the file is broken', () => {
    const out = html({ load: { kind: 'ready', view: view({ settings_state: BROKEN_STATE, load_error: REASON }) }, locked: true });
    expect(out).toMatch(/<select[^>]*id="[^"]*-default"[^>]*disabled=""/);
    expect(out).toMatch(/<button[^>]*disabled=""[^>]*>Add provider<\/button>/);
  });

  it('the revert confirm step names the kept file and offers Yes and No', () => {
    const out = withState(BROKEN_STATE, { recovery: { busy: null, confirming: true, error: null } });
    expect(out).toContain('This keeps the broken file as settings.json.broken-&lt;unix time&gt; and restores the last working one. Revert?');
    expect(out).toContain('>Yes</button>');
    expect(out).toContain('>No</button>');
    expect(out).not.toContain('>Revert to last working settings</button>');
  });

  it('a running action shows its busy label and disables the actions', () => {
    const out = withState(BROKEN_STATE, { recovery: { busy: 'use_last_good', confirming: false, error: null } });
    expect(out).toContain('>Switching...</button>');
    expect(out).toMatch(/<button[^>]*disabled=""[^>]*>Switching\.\.\.<\/button>/);
    expect(out).toMatch(/<button[^>]*disabled=""[^>]*>Reload settings file<\/button>/);
  });

  it('a failed action shows its error as an alert', () => {
    const out = withState(BROKEN_STATE, { recovery: { busy: null, confirming: false, error: 'there are no last working settings' } });
    expect(out).toContain('there are no last working settings');
    expect(out.match(/role="alert"/g)?.length ?? 0).toBeGreaterThanOrEqual(2);
  });
});

describe('SettingsBody: focusModel', () => {
  it('bare /model renders the same default-model select; the focus itself is runtime-only', () => {
    const out = html({ focusModel: true });
    expect(out).toMatch(/<select[^>]*id="[^"]*-default"/);
    expect(out).toContain('None (mock agent)');
  });

  it('the dialog takes focusModel without changing the card', () => {
    vi.stubGlobal('document', { activeElement: null });
    try {
      const out = renderToStaticMarkup(<SettingsDialog focusModel onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(out).toMatch(/<div class="modal-backdrop"><div class="settings-dialog" role="dialog"/);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SettingsDialog: backdrop', () => {
  it('the dialog sits in the shared modal backdrop, which dims the window behind it', () => {
    // The dialog reads document.activeElement when it first renders, and the test environment is node, so stub it.
    vi.stubGlobal('document', { activeElement: null });
    try {
      const out = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      // Not anchored at the start: React's server renderer puts <link rel="preload"> tags before the markup for the About images.
      expect(out).toMatch(/<div class="modal-backdrop"><div class="settings-dialog" role="dialog"/);
      expect(out).not.toContain('settings-backdrop');
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SettingsDialog: About tab', () => {
  it('has an About tab whose panel holds the about section, and the footer Close button is still there', () => {
    vi.stubGlobal('document', { activeElement: null });
    try {
      const out = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(out).toMatch(/<button[^>]*role="tab"[^>]*>(?:(?!<\/button>).)*About/);
      expect(out).toContain('class="about"');
      expect(out).toContain('Watt Terminal');
      expect(out).toContain('>Close<');
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SettingsDialog: Terminal tab', () => {
  it('has a Terminal tab, and its panel holds the hide-marks checkbox, checked when the setting is on', () => {
    vi.stubGlobal('document', { activeElement: null });
    try {
      const on = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(on).toMatch(/<button[^>]*role="tab"[^>]*>(?:(?!<\/button>).)*Terminal/);
      expect(on).toContain('Hide command separators and agent labels in the terminal');
      expect(on).toMatch(/<input type="checkbox"[^>]*checked=""[^>]*\/>Hide command separators/);
      const off = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks={false} onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(off).toMatch(/<input type="checkbox"[^>]*\/>Hide command separators/);
      expect(off).not.toMatch(/<input type="checkbox"[^>]*checked=""[^>]*\/>Hide command separators/);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SettingsDialog: suggested prompts', () => {
  it('the Terminal tab holds the suggest checkbox, checked only when the setting is on', () => {
    vi.stubGlobal('document', { activeElement: null });
    try {
      const on = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(on).toContain('Suggested prompts');
      expect(on).toMatch(/<input type="checkbox"[^>]*checked=""[^>]*\/>Suggest follow-up prompts after each reply/);
      expect(on).toContain('Makes one extra model call per reply. On by default.');
      const off = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(off).toMatch(/<input type="checkbox"[^>]*\/>Suggest follow-up prompts after each reply/);
      expect(off).not.toMatch(/<input type="checkbox"[^>]*checked=""[^>]*\/>Suggest follow-up/);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SettingsDialog: notifications', () => {
  it('the Terminal tab holds the notifications checkbox, checked only when the setting is on', () => {
    vi.stubGlobal('document', { activeElement: null });
    try {
      const on = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(on).toContain('Notifications');
      expect(on).toMatch(/<input type="checkbox"[^>]*checked=""[^>]*\/>Notify me when the agent is done or needs me while Watt is in the background/);
      expect(on).toContain('System notification plus a taskbar flash (Windows) or dock bounce (macOS). Click it to bring Watt back.');
      const off = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications={false} onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(off).toMatch(/<input type="checkbox"[^>]*\/>Notify me when the agent is done/);
      expect(off).not.toMatch(/<input type="checkbox"[^>]*checked=""[^>]*\/>Notify me/);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SettingsDialog: developer', () => {
  it('the Terminal tab holds the layout inspector checkbox, checked only when the setting is on, and off by default', () => {
    vi.stubGlobal('document', { activeElement: null });
    try {
      const on = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(on).toContain('Developer');
      expect(on).toMatch(/<input type="checkbox"[^>]*checked=""[^>]*\/>Enable the layout inspector/);
      expect(on).toContain('Adds Open layout inspector to the right-click menu. Applies at once.');
      const off = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(off).toMatch(/<input type="checkbox"[^>]*\/>Enable the layout inspector/);
      expect(off).not.toMatch(/<input type="checkbox"[^>]*checked=""[^>]*\/>Enable the layout inspector/);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SettingsDialog: queued messages', () => {
  it('the Terminal tab holds the queue mode radios, with the saved mode checked', () => {
    vi.stubGlobal('document', { activeElement: null });
    try {
      const all = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="all" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(all).toContain('When messages are sent while the agent works');
      expect(all).toContain('Send them together, at the agent&#x27;s next step (default)');
      expect(all).toMatch(/<input type="radio"(?=[^>]*value="all")(?=[^>]*checked="")[^>]*\/>Send them together/);
      expect(all).toMatch(/<input type="radio"(?![^>]*checked="")[^>]*value="one"[^>]*\/>Send them one at a time/);
      const one = renderToStaticMarkup(<SettingsDialog onClose={NOOP} onChanged={NOOP} hideMarks onHideMarksChange={NOOP} queueMode="one" onQueueModeChange={NOOP} thinkingMode="auto" onThinkingModeChange={NOOP} suggestPrompts={false} onSuggestPromptsChange={NOOP} notifications onNotificationsChange={NOOP} devtools={false} onDevtoolsChange={NOOP} newTabsVisible={false} onNewTabsVisibleChange={NOOP} />);
      expect(one).toMatch(/<input type="radio"(?=[^>]*value="one")(?=[^>]*checked="")[^>]*\/>Send them one at a time/);
      expect(one).not.toMatch(/<input type="radio"(?=[^>]*value="all")(?=[^>]*checked="")/);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
