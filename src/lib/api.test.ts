import { beforeEach, describe, expect, it, vi } from 'vitest';

type Args = Record<string, unknown>;
const invoke = vi.fn(async (_cmd: string, _args?: Args) => undefined);
vi.mock('@tauri-apps/api/core', () => ({ invoke: (cmd: string, args?: Args) => invoke(cmd, args), Channel: class {} }));
const open = vi.fn(async (_options?: unknown): Promise<string | null> => null);
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: (options?: unknown) => open(options) }));

// Imported after the mock, so api.ts takes the mocked invoke.
const { api } = await import('./api');

const IMAGE = { name: 'shot.png', mime: 'image/png', kind: 'image' as const, data_b64: 'iVBORw0K', thumb: 'data:image/jpeg;base64,AAAA', w: 10, h: 20 };

describe('api.agentMessage', () => {
  beforeEach(() => invoke.mockClear());

  it('a text-only send is the same call as before: no attachments field', () => {
    void api.agentMessage('main', 'hello');
    expect(invoke).toHaveBeenCalledWith('agent_message', { chatId: 'main', text: 'hello' });
    const args = invoke.mock.calls[0][1] ?? {};
    expect(args).not.toHaveProperty('attachments');
  });

  it('an empty attachments list leaves the field out too', () => {
    void api.agentMessage('main', 'hello', []);
    expect(invoke.mock.calls[0][1]).toEqual({ chatId: 'main', text: 'hello' });
  });

  it('attachments are sent as given, with the text (which may be empty)', () => {
    void api.agentMessage('main', '', [IMAGE]);
    expect(invoke).toHaveBeenCalledWith('agent_message', { chatId: 'main', text: '', attachments: [IMAGE] });
  });

  it('the transcript-only sha256 of an image is not sent', () => {
    void api.agentMessage('main', '', [{ ...IMAGE, sha256: 'e'.repeat(64) }]);
    const args = invoke.mock.calls[0][1] as { attachments: Record<string, unknown>[] };
    expect(args.attachments).toEqual([IMAGE]);
    expect(args.attachments[0]).not.toHaveProperty('sha256');
  });
});

describe('api.getAttachment', () => {
  beforeEach(() => invoke.mockClear());

  it('asks the session for the stored image by its address and type', () => {
    const sha = 'f'.repeat(64);
    void api.getAttachment('main', sha, 'image/png');
    expect(invoke).toHaveBeenCalledWith('get_attachment', { chatId: 'main', sha256: sha, mime: 'image/png' });
  });
});

describe('api.steerMessage and api.withdrawSteer', () => {
  beforeEach(() => invoke.mockClear());

  it('a text-only steer sends the id, the text and the queue mode, with no attachments field', () => {
    void api.steerMessage('main', 4, 'hello', [], 'one');
    expect(invoke).toHaveBeenCalledWith('steer_message', { chatId: 'main', id: 4, text: 'hello', mode: 'one' });
    expect(invoke.mock.calls[0][1]).not.toHaveProperty('attachments');
  });

  it('the mode defaults to all', () => {
    void api.steerMessage('main', 4, 'hello');
    expect(invoke.mock.calls[0][1]).toMatchObject({ mode: 'all' });
  });

  it('attachments are sent as given, and the transcript-only sha256 is not', () => {
    void api.steerMessage('main', 5, '', [{ ...IMAGE, sha256: 'e'.repeat(64) }], 'all');
    const args = invoke.mock.calls[0][1] as { attachments: Record<string, unknown>[] };
    expect(args.attachments).toEqual([IMAGE]);
    expect(args.attachments[0]).not.toHaveProperty('sha256');
  });

  it('withdrawSteer asks the session to take the message back by its id', () => {
    void api.withdrawSteer('main', 6);
    expect(invoke).toHaveBeenCalledWith('withdraw_steer', { chatId: 'main', id: 6 });
  });
});

describe('api.listCommands', () => {
  beforeEach(() => invoke.mockClear());

  it('asks for the command catalog for this session', () => {
    void api.listCommands('main');
    expect(invoke).toHaveBeenCalledWith('list_commands', { sessionId: 'main' });
  });
});

describe('api.answerQuestions', () => {
  beforeEach(() => invoke.mockClear());

  it('answers the waiting question with its call id and answers', () => {
    const answers = [{ question_id: 'q1', selected: [0], skipped: false }];
    void api.answerQuestions('main', 'call-1', answers);
    expect(invoke).toHaveBeenCalledWith('answer_questions', { chatId: 'main', callId: 'call-1', answers });
  });
});

describe('api.setDefaultModel', () => {
  beforeEach(() => invoke.mockClear());

  it('sends the ref as given, variant included', () => {
    void api.setDefaultModel({ provider_id: 'acme', model_id: 'big/one', variant: 'high' });
    expect(invoke).toHaveBeenCalledWith('set_default_model', {
      model: { provider_id: 'acme', model_id: 'big/one', variant: 'high' },
    });
  });

  it('a base model and a clear pass through unchanged', () => {
    void api.setDefaultModel({ provider_id: 'acme', model_id: 'big/one', variant: null });
    expect(invoke).toHaveBeenCalledWith('set_default_model', {
      model: { provider_id: 'acme', model_id: 'big/one', variant: null },
    });
    void api.setDefaultModel(null);
    expect(invoke).toHaveBeenCalledWith('set_default_model', { model: null });
  });
});

describe('api side commands', () => {
  beforeEach(() => invoke.mockClear());

  it('askBtw sends the question text', () => {
    void api.askBtw('main', 'why did this fail?');
    expect(invoke).toHaveBeenCalledWith('ask_btw', { chatId: 'main', text: 'why did this fail?' });
  });

  it('suggestPrompts takes no arguments and asks for the suggestions', () => {
    void api.suggestPrompts('main');
    expect(invoke).toHaveBeenCalledWith('suggest_prompts', { chatId: 'main' });
  });

  it('focusMainWindow takes no arguments and asks the backend to bring the window forward', () => {
    void api.focusMainWindow();
    expect(invoke).toHaveBeenCalledWith('focus_main_window', undefined);
  });

  it('openDevtools takes no arguments and asks the backend to open DevTools', () => {
    void api.openDevtools();
    expect(invoke).toHaveBeenCalledWith('open_devtools', undefined);
  });

  it('compactConversation takes no arguments', () => {
    void api.compactConversation('main');
    expect(invoke).toHaveBeenCalledWith('compact_conversation', { chatId: 'main' });
  });

  it('forkConversation takes no arguments', () => {
    void api.forkConversation('main');
    expect(invoke).toHaveBeenCalledWith('fork_conversation', { chatId: 'main' });
  });

  it('exportConversation asks for the live conversation as Markdown', () => {
    void api.exportConversation('main');
    expect(invoke).toHaveBeenCalledWith('export_conversation', { chatId: 'main' });
  });
});

describe('api MCP commands', () => {
  beforeEach(() => invoke.mockClear());

  const SERVER = {
    config: { name: 'fetch', enabled: true, approval: 'ask' as const, transport: { type: 'stdio' as const, command: 'uvx', args: [], env: ['TOKEN'] } },
    env_values: { TOKEN: 'typed-value' },
    header_values: {},
  };

  it('getMcp takes no arguments', () => {
    void api.getMcp();
    expect(invoke).toHaveBeenCalledWith('get_mcp', undefined);
  });

  it('getMcpStatus takes no arguments', () => {
    void api.getMcpStatus();
    expect(invoke).toHaveBeenCalledWith('get_mcp_status', undefined);
  });

  it('mcpImport sends the pasted text as text', () => {
    void api.mcpImport('{"mcpServers": {}}');
    expect(invoke).toHaveBeenCalledWith('mcp_import', { text: '{"mcpServers": {}}' });
  });

  it('mcpSaveServer sends the input as input, with its secret values', () => {
    void api.mcpSaveServer(SERVER);
    expect(invoke).toHaveBeenCalledWith('mcp_save_server', { input: SERVER });
  });

  it('mcpSetToolApproval sends a null level as null, which clears the override', () => {
    void api.mcpSetToolApproval('fetch', 'search', null);
    expect(invoke).toHaveBeenCalledWith('mcp_set_tool_approval', { name: 'fetch', tool: 'search', level: null });
    void api.mcpSetToolApproval('fetch', 'search', 'never');
    expect(invoke).toHaveBeenLastCalledWith('mcp_set_tool_approval', { name: 'fetch', tool: 'search', level: 'never' });
  });

  it('the server commands send the server name', () => {
    void api.mcpRemoveServer('fetch');
    expect(invoke).toHaveBeenLastCalledWith('mcp_remove_server', { name: 'fetch' });
    void api.mcpSetEnabled('fetch', false);
    expect(invoke).toHaveBeenLastCalledWith('mcp_set_enabled', { name: 'fetch', enabled: false });
    void api.mcpSetServerApproval('fetch', 'auto');
    expect(invoke).toHaveBeenLastCalledWith('mcp_set_server_approval', { name: 'fetch', level: 'auto' });
    void api.mcpRestart('fetch');
    expect(invoke).toHaveBeenLastCalledWith('mcp_restart', { name: 'fetch' });
    void api.mcpLogs('fetch');
    expect(invoke).toHaveBeenLastCalledWith('mcp_logs', { name: 'fetch' });
  });
});

describe('api skills commands', () => {
  beforeEach(() => invoke.mockClear());

  it('listSkills passes the session id; the backend picks the project folders from the session', () => {
    void api.listSkills('main');
    expect(invoke).toHaveBeenLastCalledWith('list_skills', { chatId: 'main' });
  });

  it('setSkillsSettings sends the folders (null for the defaults), the switched-off names and the approval levels as one input', () => {
    void api.setSkillsSettings({ folders: ['~/team/skills'], disabled: ['pdf'], approval: 'ask', overrides: { pdf: 'auto' } });
    expect(invoke).toHaveBeenLastCalledWith('set_skills_settings', {
      input: { folders: ['~/team/skills'], disabled: ['pdf'], approval: 'ask', overrides: { pdf: 'auto' } },
    });
    void api.setSkillsSettings({ folders: null, disabled: [], approval: 'auto', overrides: {} });
    expect(invoke).toHaveBeenLastCalledWith('set_skills_settings', { input: { folders: null, disabled: [], approval: 'auto', overrides: {} } });
  });
});

describe('api.pickFolder', () => {
  beforeEach(() => open.mockClear());

  it('opens a folder-only dialog with a title, starting at the given folder', async () => {
    open.mockResolvedValueOnce('/home/me/skills');
    await expect(api.pickFolder('/home/me')).resolves.toBe('/home/me/skills');
    expect(open).toHaveBeenCalledWith({ directory: true, multiple: false, title: 'Choose a skill folder', defaultPath: '/home/me' });
  });

  it('resolves null when the user cancels', async () => {
    open.mockResolvedValueOnce(null);
    await expect(api.pickFolder()).resolves.toBeNull();
    expect(open.mock.calls[0][0]).toMatchObject({ directory: true, multiple: false });
    expect(open.mock.calls[0][0]).toHaveProperty('defaultPath', undefined);
  });

  it('rejects when the dialog cannot open, so the caller can show why', async () => {
    open.mockRejectedValueOnce(new Error('dialog unavailable'));
    await expect(api.pickFolder()).rejects.toThrow('dialog unavailable');
  });
});

describe('api.setAgentSettings', () => {
  beforeEach(() => invoke.mockClear());

  it('sends both agent fields as the input of set_agent_settings', () => {
    void api.setAgentSettings({ on_denied: 'stop', auto_compact: true });
    expect(invoke).toHaveBeenCalledWith('set_agent_settings', { input: { on_denied: 'stop', auto_compact: true } });
    void api.setAgentSettings({ on_denied: 'continue', auto_compact: false });
    expect(invoke).toHaveBeenLastCalledWith('set_agent_settings', { input: { on_denied: 'continue', auto_compact: false } });
  });
});

describe('api.retryCompaction', () => {
  beforeEach(() => invoke.mockClear());

  it('invokes retry_compaction with chatId', () => {
    void api.retryCompaction('c2');
    expect(invoke).toHaveBeenCalledWith('retry_compaction', { chatId: 'c2' });
  });
});

describe('api tab and chat commands', () => {
  beforeEach(() => invoke.mockClear());

  it('a terminal is closed by its session id', () => {
    void api.closeSession('t2');
    expect(invoke).toHaveBeenCalledWith('close_session', { sessionId: 't2' });
  });

  it('a title is sent as given, null clears it', () => {
    void api.setTabTitle('main', 'npm test');
    expect(invoke).toHaveBeenLastCalledWith('set_tab_title', { sessionId: 'main', title: 'npm test' });
    void api.setTabTitle('main', null);
    expect(invoke).toHaveBeenLastCalledWith('set_tab_title', { sessionId: 'main', title: null });
  });

  it('a terminal is assigned to a chat by both ids', () => {
    void api.assignTab('c1', 'main', true);
    expect(invoke).toHaveBeenCalledWith('assign_tab_cmd', { chatId: 'c1', sessionId: 'main', on: true });
  });

  it('a chat is created, closed and listed, and terminals are listed', () => {
    void api.createChat();
    expect(invoke).toHaveBeenLastCalledWith('create_chat', undefined);
    void api.closeChat('c1');
    expect(invoke).toHaveBeenLastCalledWith('close_chat', { chatId: 'c1' });
    void api.listChats();
    expect(invoke).toHaveBeenLastCalledWith('list_chats', undefined);
    void api.listTabs();
    expect(invoke).toHaveBeenLastCalledWith('list_tabs', undefined);
  });
});

describe('api.getStatus', () => {
  beforeEach(() => invoke.mockClear());

  it('sends the chat id, and the terminal id when one is given', () => {
    void api.getStatus('main', 't2');
    expect(invoke).toHaveBeenLastCalledWith('get_status', { chatId: 'main', sessionId: 't2' });
    void api.getStatus('main');
    expect(invoke).toHaveBeenLastCalledWith('get_status', { chatId: 'main', sessionId: null });
  });
});

describe('api bypass commands', () => {
  beforeEach(() => invoke.mockClear());

  it('setAutoApprove carries the active terminal id when given, and omits it otherwise', () => {
    void api.setAutoApprove('main', true, 't2');
    expect(invoke).toHaveBeenLastCalledWith('set_auto_approve', { chatId: 'main', on: true, sessionId: 't2' });
    void api.setAutoApprove('main', false);
    expect(invoke).toHaveBeenLastCalledWith('set_auto_approve', { chatId: 'main', on: false });
  });

  it('autoApproveState carries the active terminal id when given, and omits it otherwise', () => {
    void api.autoApproveState('main', 't2');
    expect(invoke).toHaveBeenLastCalledWith('auto_approve_state', { chatId: 'main', sessionId: 't2' });
    void api.autoApproveState('main');
    expect(invoke).toHaveBeenLastCalledWith('auto_approve_state', { chatId: 'main' });
  });
});

describe('api.redactNotificationText', () => {
  beforeEach(() => invoke.mockClear());

  it('asks the backend to redact a notification body for the chat', () => {
    void api.redactNotificationText('c2', 'API_KEY=sk-0123456789abcdef0123456789abcdef');
    expect(invoke).toHaveBeenLastCalledWith('redact_notification_text', {
      chatId: 'c2',
      text: 'API_KEY=sk-0123456789abcdef0123456789abcdef',
    });
  });
});
