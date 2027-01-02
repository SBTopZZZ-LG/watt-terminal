import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { EMPTY_TRANSCRIPT, transcriptReducer } from '../lib/transcript';
import type { TranscriptAction } from '../lib/transcript';
import { JumpToLatest, Transcript } from './Transcript';

function render(actions: TranscriptAction[], hasTerminal = true): string {
  const t = actions.reduce(transcriptReducer, EMPTY_TRANSCRIPT);
  return renderToStaticMarkup(
    <Transcript
      items={t.items}
      busy={false}
      thinking={false}
      open
      onToggle={() => {}}
      onApprove={() => {}}
      onAnswerQuestions={() => {}}
      onNewConversation={() => {}}
      hasTerminal={hasTerminal}
    />,
  );
}

const delta = (text: string): TranscriptAction => ({ type: 'agent_event', event: { type: 'text_delta', text } });
const done: TranscriptAction = { type: 'agent_event', event: { type: 'done' } };
const text = (t: string): TranscriptAction => ({ type: 'agent_event', event: { type: 'text', text: t } });

const COPY = 'aria-label="Copy as Markdown"';

it('colors the thinking activity before any reasoning tokens arrive', () => {
  vi.useFakeTimers();
  try {
    vi.setSystemTime(41_000);
    const html = renderToStaticMarkup(<Transcript items={[]} busy thinking thinkingStartedAt={1000} open onToggle={() => {}} onApprove={() => {}} onAnswerQuestions={() => {}} onNewConversation={() => {}} />);
    expect(html).toContain('agent-activity-row has-tone');
    expect(html).toContain('animation-delay:-40000ms;animation-play-state:running');
    expect(html).toContain('Thinking');
  } finally { vi.useRealTimers(); }
});

describe('Transcript: copy button', () => {
  it('is not shown while the agent message is still streaming', () => {
    const html = render([delta('partial reply')]);
    expect(html).toContain('partial reply');
    expect(html).not.toContain(COPY);
  });

  it('is shown once the streamed message is complete', () => {
    const html = render([delta('full '), delta('reply'), done]);
    expect(html).toContain(COPY);
    expect(html).toContain('data-tip="Copy as Markdown"');
  });

  it('is shown on a message that arrived as one text event', () => {
    const html = render([text('one shot')]);
    expect(html.split(COPY)).toHaveLength(2);
  });

  it('is not shown on user messages', () => {
    const html = render([{ type: 'user_sent', clientId: 1, text: 'hello' }]);
    expect(html).not.toContain(COPY);
  });
});

describe('Transcript: jump to latest', () => {
  // The scroll behaviour needs a DOM (no jsdom here), so only the initial render is checked: the button starts hidden.
  it('is not shown on the initial render, even with a long conversation', () => {
    const html = render([delta('a'.repeat(50)), done, text('more'), { type: 'user_sent', clientId: 2, text: 'next' }]);
    expect(html).not.toContain('jump-to-latest');
  });

  it('says Scroll to bottom when the agent is idle', () => {
    const html = renderToStaticMarkup(<JumpToLatest busy={false} onClick={() => {}} />);
    expect(html).toContain('aria-label="Scroll to bottom"');
    expect(html).toContain('type="button"');
  });

  it('says Follow the agent while it is busy', () => {
    const html = renderToStaticMarkup(<JumpToLatest busy onClick={() => {}} />);
    expect(html).toContain('aria-label="Follow the agent (resume auto-scroll)"');
  });
});

describe('Transcript: tool groups', () => {
  it('a single tool call with a resolved approval renders as a group, with its rows inside the indented block', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'tool_call', call_id: 'c1', name: 'run_command', args: {} } },
      { type: 'agent_event', event: { type: 'approval_request', call_id: 'c1', name: 'run_command', text: 'ls' } },
      {
        type: 'agent_event',
        event: { type: 'tool_result', call_id: 'c1', name: 'run_command', ok: true, decision: 'manual', result: {} },
      },
    ]);
    expect(html).toContain('1 tool call: run_command');
    expect(html).toContain('class="tool-group-items"');
    expect(html.indexOf('class="tool-group-items"')).toBeLessThan(html.indexOf('class="approval approval-resolved"'));
  });

  it('the group is a manual disclosure, not a details element: a header button over a body that starts closed, hidden and inert', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'tool_call', call_id: 'c1', name: 'run_command', args: {} } },
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'c1', name: 'run_command', ok: true, decision: 'read', result: {} } },
      { type: 'agent_event', event: { type: 'tool_call', call_id: 'c2', name: 'get_cwd', args: {} } },
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'c2', name: 'get_cwd', ok: true, decision: 'read', result: {} } },
    ]);
    expect(html).toContain('class="tool tool-group"');
    expect(html).not.toContain('<details');
    expect(html).not.toContain('<summary');
    expect(html).toContain('class="tool-head"');
    expect(html).toContain('aria-expanded="false"');
    const controls = /aria-controls="([^"]+)"/.exec(html)?.[1];
    expect(controls).toBeDefined();
    expect(html).toContain(`id="${controls}"`);
    expect(html).toMatch(/<div class="tool-group-items"[^>]*hidden/);
    expect(html).toMatch(/<div class="tool-group-items"[^>]*inert/);
  });
});

describe('Transcript: approval terminal label', () => {
  it('names the terminal on the card, even for a single-terminal chat', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'approval_request', call_id: 'c1', name: 'run_command', text: 'ls', terminal: 'main' }, terminal: 'Terminal 1' },
    ]);
    expect(html).toContain('class="approval-location">on Terminal 1<');
  });
});

describe('Transcript: approval countdown', () => {
  it('a pending card shows the countdown line when it has an expiry', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'approval_request', call_id: 'c1', name: 'run_command', text: 'ls' }, at: Date.now() },
    ]);
    expect(html).toContain('class="approval approval-pending"');
    expect(html).toContain('approval-countdown');
    expect(html).toMatch(/expires in \d+:\d\d/);
  });

  it('a card from an older session has no countdown line', () => {
    // A card with no expiresAt is the one an older session leaves; a loaded conversation never makes an approval card itself.
    const html = renderToStaticMarkup(
      <Transcript
        items={[{ id: 1, kind: 'approval', callId: 'c1', name: 'run_command', text: 'ls', display: null, state: 'pending', approve: null, reason: null, location: null }]}
        busy={false}
        thinking={false}
        open
        onToggle={() => {}}
        onApprove={() => {}}
        onAnswerQuestions={() => {}}
        onNewConversation={() => {}}
      />,
    );
    expect(html).toContain('class="approval approval-pending"');
    expect(html).not.toContain('approval-countdown');
  });
});

describe('Transcript: history button', () => {
  it('has the id App focuses when the History view closes, and is pressed while the view is shown', () => {
    const html = renderToStaticMarkup(
      <Transcript
        items={[]}
        busy={false}
        thinking={false}
        open
        onToggle={() => {}}
        onApprove={() => {}}
        onAnswerQuestions={() => {}}
        onNewConversation={() => {}}
        view="history"
        onToggleHistory={() => {}}
        history={<div>history</div>}
      />,
    );
    expect(html).toContain('id="history-button"');
    expect(html).toMatch(/id="history-button"[^>]*aria-pressed="true"|aria-pressed="true"[^>]*id="history-button"/);
  });
});

describe('Transcript: todo panel', () => {
  const base = { items: [], busy: false, thinking: false, onToggle: () => {}, onApprove: () => {}, onAnswerQuestions: () => {}, onNewConversation: () => {} };

  // The todo panel sits between the transcript and the context meter, rendered by App (see App.tsx), so it is never in here.
  it('is not rendered by the transcript, open or not', () => {
    expect(renderToStaticMarkup(<Transcript {...base} open />)).not.toContain('todo-panel');
    expect(renderToStaticMarkup(<Transcript {...base} open={false} />)).not.toContain('todo-panel');
  });

  it('todo_write rows never render as tool rows', () => {
    // Run through the reducer, as the view gets them: the reducer drops the call and its result.
    const t = [
      { type: 'user_sent' as const, clientId: 1, text: 'plan' },
      { type: 'agent_event' as const, event: { type: 'tool_call' as const, call_id: 't1', name: 'todo_write', args: {} } },
      { type: 'agent_event' as const, event: { type: 'tool_result' as const, call_id: 't1', name: 'todo_write', ok: true, decision: 'read' as const, result: {} } },
    ].reduce(transcriptReducer, EMPTY_TRANSCRIPT);
    const html = renderToStaticMarkup(<Transcript {...base} items={t.items} open />);
    expect(html).toContain('plan');
    expect(html).not.toContain('todo_write');
    expect(html).not.toContain('class="tool');
  });
});

describe('Transcript: approval reasons', () => {
  const callAndResult = (decision: 'auto' | 'manual' | 'denied', reason?: 'rule' | 'gate_chars') => [
    { type: 'agent_event' as const, event: { type: 'tool_call' as const, call_id: 'c1', name: 'run_command', args: {} } },
    {
      type: 'agent_event' as const,
      event: { type: 'tool_result' as const, call_id: 'c1', name: 'run_command', ok: decision !== 'denied', decision, ...(reason ? { reason } : {}), result: {} },
    },
  ];

  it('an automatic run shows its reason in the label, and why in the tooltip', () => {
    const html = render(callAndResult('auto', 'rule'));
    expect(html).toContain('auto · rule');
    expect(html).toContain('data-tip="Ran without asking: an allow rule matches this command."');
  });

  it('an approved call keeps the label "manual", and its tooltip says why it asked', () => {
    const html = render(callAndResult('manual', 'gate_chars'));
    expect(html).toContain('decision-manual');
    expect(html).not.toContain('manual · ');
    expect(html).toContain('data-tip="Asked because the command has a character outside letters, digits, spaces and _-./:=@+, so your rules do not apply to it."');
  });

  it('a call with no reason has the bare label and no tooltip', () => {
    const html = render(callAndResult('auto'));
    expect(html).toContain('decision-auto');
    expect(html).not.toContain('auto · ');
    expect(html).not.toContain('data-tip="Ran without');
  });

  it('the approval card says why it asks, in one muted line', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'approval_request', call_id: 'c1', name: 'run_command', text: 'ls | wc', reason: 'gate_chars' } },
    ]);
    expect(html).toContain('<div class="approval-reason">Asked because the command has a character outside');
  });

  it('an approval card without a reason has no reason line', () => {
    const html = render([{ type: 'agent_event', event: { type: 'approval_request', call_id: 'c1', name: 'send_keys', text: 'ls' } }]);
    expect(html).toContain('class="approval approval-pending"');
    expect(html).not.toContain('approval-reason');
  });
});

describe('Transcript: a request_integration row', () => {
  const callIntegrate: TranscriptAction = {
    type: 'agent_event',
    event: { type: 'tool_call', call_id: 'c1', name: 'request_integration', args: {} },
  };

  it('a declined request is a tool row with the status declined, not failed and not denied', () => {
    const html = render([
      callIntegrate,
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'c1', name: 'request_integration', ok: false, decision: 'denied', result: 'declined: the user did not integrate this shell' } },
    ]);
    expect(html).toContain('class="tool tool-declined"');
    expect(html).toContain('request_integration');
    expect(html).toContain(': declined</span>');
    expect(html).not.toContain('decision-denied');
    expect(html).not.toContain('tool-failed');
  });

  it('an integrated request is a plain ok row, like the other tool rows', () => {
    const html = render([
      callIntegrate,
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'c1', name: 'request_integration', ok: true, decision: 'manual', result: 'Integrated ssh ubuntu@lidia (zsh).' } },
    ]);
    expect(html).toContain('class="tool tool-ok"');
    expect(html).toContain('decision decision-manual');
    expect(html).toContain(': ok</span>');
  });

  it('a request run without a dialog (auto) shows auto, like any other tool', () => {
    const html = render([
      callIntegrate,
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'c1', name: 'request_integration', ok: true, decision: 'auto', result: 'x' } },
    ]);
    expect(html).toContain('auto');
  });
});

describe('Transcript: interactive command groups', () => {
  const started = (at: number): TranscriptAction[] => [
    { type: 'agent_event', event: { type: 'tool_call', call_id: 'rc', name: 'run_command', args: { command: 'ssh ubuntu@lidia' } }, at },
    {
      type: 'agent_event',
      event: { type: 'tool_result', call_id: 'rc', name: 'run_command', ok: true, decision: 'auto', result: { outcome: 'running', record_id: 7 } },
    },
  ];
  const wait: TranscriptAction[] = [
    { type: 'agent_event', event: { type: 'tool_call', call_id: 'w1', name: 'wait', args: {} } },
    { type: 'agent_event', event: { type: 'tool_result', call_id: 'w1', name: 'wait', ok: true, decision: 'read', result: {} } },
  ];
  const endOf7: TranscriptAction = {
    type: 'record_finished',
    record: { id: 7, command: 'ssh ubuntu@lidia', source: { kind: 'agent', call_id: 'rc' }, exit_code: 0, status: 'complete', used_alt_screen: false, output_bytes: 0 },
  };

  it('a running command is a wrapper with the accent rail and a header that says running', () => {
    const html = render([...started(Date.now()), ...wait]);
    expect(html).toContain('class="interactive interactive-running"');
    expect(html).toMatch(/<span class="interactive-state" aria-hidden="true">Interactive · running \d+s<\/span>/);
    expect(html).toContain('<span class="interactive-command" aria-hidden="true" data-tip="ssh ubuntu@lidia" data-tip-clip=""> · ssh ubuntu@lidia</span>');
    expect(html).toMatch(/<div class="interactive-header" role="group" aria-label="Interactive · running \d+s · ssh ubuntu@lidia">/);
    expect(html).toContain('class="interactive-items"');
    // The run_command row is the header, not a row inside the group.
    expect(html).not.toContain('>run_command');
  });

  it('a finished command has no rail and its header says finished with the exit code', () => {
    const html = render([...started(Date.now()), ...wait, endOf7]);
    expect(html).toContain('class="interactive interactive-ended"');
    expect(html).not.toContain('interactive-running');
    expect(html).toContain('<span class="interactive-state" aria-hidden="true">Interactive · finished · exit 0</span>');
    expect(html).toContain('aria-label="Interactive · finished · exit 0 · ssh ubuntu@lidia"');
  });

  it('an item after the end is outside the wrapper', () => {
    const html = render([...started(Date.now()), endOf7, { type: 'agent_event', event: { type: 'text', text: 'after the end' } }]);
    const wrapperEnd = html.indexOf('interactive-items');
    expect(wrapperEnd).toBeGreaterThan(-1);
    expect(html.indexOf('after the end')).toBeGreaterThan(html.indexOf('interactive-ended'));
    expect(html.slice(wrapperEnd).indexOf('after the end')).toBeGreaterThan(-1);
  });

  it('a record_end with no group shows nothing', () => {
    const html = render([endOf7]);
    expect(html).not.toContain('interactive');
    expect(html).not.toContain('record');
  });

  it('a send_keys row shows what it typed, and its approval card the decoded keys in a block', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'approval_request', call_id: 'k1', name: 'send_keys', text: 'echo hi⏎', display: 'echo hi⏎', reason: 'unintegrated_shell' } },
      { type: 'agent_event', event: { type: 'tool_call', call_id: 'k1', name: 'send_keys', args: { text: 'echo hi', keys: ['Enter'] } } },
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'k1', name: 'send_keys', ok: true, decision: 'manual', reason: 'unintegrated_shell', result: {} } },
    ]);
    expect(html).toContain('The agent wants to type into a running command');
    expect(html).toContain('<code class="approval-text approval-keys">echo hi⏎</code>');
    expect(html).toContain('Typed into a shell without integration: your rules cannot check this.');
    expect(html).toContain('echo hi⏎');
    expect(html).toContain('send_keys');
  });

  it('a long typed text is cut in the row summary', () => {
    const long = 'x'.repeat(80);
    const html = render([{ type: 'agent_event', event: { type: 'tool_call', call_id: 'k2', name: 'send_keys', args: { text: long } } }]);
    // The header's text is cut; the full text is in its tip (data-tip, not visible) and in the row's body (its <pre>).
    const head = /<button[^>]*class="tool-head"[^>]*>([\s\S]*?)<\/button>/.exec(html)?.[1] ?? '';
    expect(head).toContain(`${'x'.repeat(59)}…`);
    expect(head.replace(/data-tip="[^"]*"/, '')).not.toContain('x'.repeat(60));
    expect(head).toContain(`data-tip="${'x'.repeat(80)}"`);
    expect(html).toContain('x'.repeat(80));
  });

  it('a run_command row is two lines: the name and caption, then the command', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'tool_call', call_id: 'c1', name: 'run_command', args: { command: 'git status', summary: 'Check the working tree' } } },
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'c1', name: 'run_command', ok: true, decision: 'read', result: {} } },
    ]);
    expect(html).toContain('<span class="tool-line">run_command<span class="tool-caption"> · Check the working tree</span>');
    expect(html).toContain('<span class="tool-detail" data-tip="git status" data-tip-clip="">git status</span>');
  });

  it('a tool row without a caption or preview is one line with the bare name', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'tool_call', call_id: 'c1', name: 'get_cwd', args: {} } },
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'c1', name: 'get_cwd', ok: true, decision: 'read', result: {} } },
    ]);
    expect(html).toContain('<span class="tool-line">get_cwd<span class="decision decision-read"> read</span>: ok</span>');
    expect(html).not.toContain('tool-detail');
  });

  it('a send_keys row shows the bare name with the typed input on the detail line', () => {
    const html = render([
      { type: 'agent_event', event: { type: 'tool_call', call_id: 'k1', name: 'send_keys', args: { text: 'echo hi', keys: ['Enter'] } } },
      { type: 'agent_event', event: { type: 'tool_result', call_id: 'k1', name: 'send_keys', ok: true, decision: 'read', result: {} } },
    ]);
    expect(html).toContain('<span class="tool-line">send_keys<span class="decision decision-read"> read</span>: ok</span>');
    expect(html).toContain('<span class="tool-detail" data-tip="echo hi⏎" data-tip-clip="">echo hi⏎</span>');
    expect(html).not.toContain('send_keys &quot;');
  });
});

describe('Transcript: attachments on a message the user sent', () => {
  const THUMB = 'data:image/jpeg;base64,/9j/AAAA';

  it('a live message shows its image as a thumbnail and its document as a chip with name and size, under the text', () => {
    const html = render([
      {
        type: 'user_sent',
        clientId: 1,
        text: 'what is in these',
        attachments: [
          { kind: 'image', name: 'shot.png', bytes: 2048, thumb: THUMB },
          { kind: 'file', name: 'notes.md', bytes: 300 },
        ],
      },
    ]);
    expect(html).toContain('<div class="msg-attachments">');
    expect(html).toContain(`<img class="msg-attach-thumb" src="${THUMB}" alt="shot.png" data-tip="shot.png" draggable="false"/>`);
    expect(html).toContain('<span class="msg-attach-name" data-tip="notes.md" data-tip-clip="">notes.md</span><span class="msg-attach-size">300 B</span>');
    // The text comes first, then the attachments.
    expect(html.indexOf('what is in these')).toBeLessThan(html.indexOf('msg-attachments'));
  });

  it('an attachment-only message renders with no text, and no empty text row is needed', () => {
    const html = render([{ type: 'user_sent', clientId: 2, text: '', attachments: [{ kind: 'file', name: 'only.md', bytes: 4096 }] }]);
    expect(html).toContain('<span class="msg-attach-name" data-tip="only.md" data-tip-clip="">only.md</span><span class="msg-attach-size">4 KB</span>');
  });

  it('an image with no stored thumbnail is a chip with its name, not an image', () => {
    const html = render([{ type: 'user_sent', clientId: 3, text: 'x', attachments: [{ kind: 'image', name: 'p.jpg', bytes: 900 }] }]);
    expect(html).toContain('class="msg-attach is-placeholder"');
    expect(html).toContain('<span class="msg-attach-name" data-tip="p.jpg" data-tip-clip="">p.jpg</span>');
    expect(html).not.toContain('msg-attach-thumb');
  });

  it('names are shown as text: markup is escaped and bidi overrides are removed', () => {
    const html = render([
      { type: 'user_sent', clientId: 4, text: 'x', attachments: [{ kind: 'file', name: '<img src=x onerror=alert(1)>‮evil.txt', bytes: 1 }] },
    ]);
    expect(html).toContain('&lt;img src=x onerror=alert(1)&gt;evil.txt');
    expect(html).not.toContain('<img src=x');
    expect(html).not.toContain('‮');
  });

  it('a sent image with a thumbnail or a stored address opens the viewer; a placeholder with neither does not', () => {
    const html = render([
      {
        type: 'user_sent',
        clientId: 6,
        text: 'x',
        attachments: [
          { kind: 'image', name: 'shot.png', bytes: 900, thumb: THUMB, sha256: 'a'.repeat(64), mime: 'image/png' },
          { kind: 'image', name: 'stored.jpg', bytes: 900, sha256: 'b'.repeat(64), mime: 'image/jpeg' },
          { kind: 'image', name: 'gone.png', bytes: 900 },
          { kind: 'file', name: 'notes.md', bytes: 300 },
        ],
      },
    ]);
    expect(html).toContain('<button type="button" class="msg-attach-open" aria-label="View shot.png" data-tip="shot.png">');
    expect(html).toContain('<button type="button" class="msg-attach-open" aria-label="View stored.jpg">');
    expect(html).not.toContain('aria-label="View gone.png"');
    expect(html).not.toContain('aria-label="View notes.md"');
    expect(html.match(/msg-attach-open/g)).toHaveLength(2);
  });

  it('a message with no attachments has no attachment row', () => {
    expect(render([{ type: 'user_sent', clientId: 5, text: 'plain' }])).not.toContain('msg-attachments');
  });
});

describe('Transcript: the trim note', () => {
  const usage = (trimmed: boolean): TranscriptAction => ({
    type: 'agent_event',
    event: { type: 'context_usage', limit: 8000, used: 100, reserved_output: 4096, trimmed, calibrated: false, categories: [] },
  });

  it('is a muted notice, not a warning', () => {
    const html = render([{ type: 'user_sent', clientId: 1, text: 'hi' }, usage(true)]);
    expect(html).toContain('<div class="notice notice-muted">Older messages or tool output were left out of the request');
  });

  it('a request that was not trimmed shows no note, and no meter markup', () => {
    const html = render([{ type: 'user_sent', clientId: 1, text: 'hi' }, usage(false)]);
    expect(html).not.toContain('notice');
    expect(html).not.toContain('context-meter');
  });
});

describe('Transcript: the no-terminal hint', () => {
  const HINT = 'No terminal is visible to this chat.';

  it('shows the hint on an empty chat with no terminal', () => {
    const html = render([], false);
    expect(html).toContain('class="empty"');
    expect(html).toContain(HINT);
    expect(html).toContain('class="empty-hint"');
  });

  it('shows no hint on an empty chat with a terminal', () => {
    const html = render([]);
    expect(html).toContain('class="empty"');
    expect(html).not.toContain(HINT);
    expect(html).not.toContain('empty-hint');
  });

  it('shows no hint once the chat has messages, even with no terminal', () => {
    const html = render([{ type: 'user_sent', clientId: 1, text: 'hello' }], false);
    expect(html).toContain('hello');
    expect(html).not.toContain('class="empty"');
    expect(html).not.toContain(HINT);
  });
});

describe('Transcript: approval badge and resolved outcome', () => {
  const pending = (callId: string): TranscriptAction => ({
    type: 'agent_event',
    event: { type: 'approval_request', call_id: callId, name: 'run_command', text: 'ls' },
  });
  const answering = (callId: string, approve: boolean): TranscriptAction => ({ type: 'approval_answering', callId, approve });
  const resolved = (callId: string): TranscriptAction => ({
    type: 'agent_event',
    event: { type: 'tool_result', call_id: callId, name: 'run_command', ok: true, decision: 'manual', result: {} },
  });

  it('shows an approval-needed badge in the header while a card waits', () => {
    const withPending = renderToStaticMarkup(
      <Transcript
        items={[]}
        busy={false}
        thinking={false}
        approvalPending
        open
        onToggle={() => {}}
        onApprove={() => {}}
        onAnswerQuestions={() => {}}
        onNewConversation={() => {}}
      />,
    );
    expect(withPending).toContain('approval-needed');
    expect(withPending).toContain('approval needed');

    const idle = renderToStaticMarkup(
      <Transcript
        items={[]}
        busy={false}
        thinking={false}
        open
        onToggle={() => {}}
        onApprove={() => {}}
        onAnswerQuestions={() => {}}
        onNewConversation={() => {}}
      />,
    );
    expect(idle).not.toContain('approval-needed');
  });

  it('a resolved card says Approved, Denied, or Closed based on the answer', () => {
    expect(render([pending('a'), answering('a', true), resolved('a')])).toContain('>Approved</div>');
    expect(render([pending('d'), answering('d', false), resolved('d')])).toContain('>Denied</div>');
    expect(render([pending('c'), resolved('c')])).toContain('>Closed</div>');
    expect(render([pending('c'), resolved('c')])).not.toContain('>Resolved</div>');
  });
});

describe('Transcript: a clarification question card', () => {
  const ask = (callId: string): TranscriptAction => ({
    type: 'agent_event',
    event: {
      type: 'question_request',
      call_id: callId,
      questions: [
        {
          id: 'q1',
          question: 'Which capa?',
          header: 'Capa',
          options: [
            { label: 'a', description: 'the first', recommended: true },
            { label: 'b', description: '', recommended: false },
          ],
          multiple: false,
        },
        {
          id: 'q2',
          question: 'Which sizes?',
          header: 'Size',
          options: [
            { label: 's', description: '', recommended: false },
            { label: 'm', description: '', recommended: false },
          ],
          multiple: true,
        },
      ],
    },
  });
  const result = (callId: string, ok = true): TranscriptAction => ({
    type: 'agent_event',
    event: {
      type: 'tool_result',
      call_id: callId,
      name: 'ask_user',
      ok,
      decision: 'read',
      result: ok
        ? { answers: [{ question_id: 'q1', question: 'Which capa?', header: 'Capa', status: 'answered', selected: ['a'], other: 'typed' }] }
        : { error: 'no questions' },
    },
  });

  it('a pending card shows the first question only, with a counter and a disabled Next', () => {
    const html = render([ask('q-call')]);
    expect(html).toContain('<div class="question">');
    expect(html).toContain('<span class="question-counter">1 / 2</span>');
    expect(html).toContain('<span class="question-chip">Capa</span>');
    expect(html).toContain('Which capa?');
    expect(html).toContain('type="radio"');
    expect(html).not.toContain('type="checkbox"');
    expect(html).not.toContain('Which sizes?');
    expect(html).toContain('the first');
    expect(html).toContain('<span class="question-recommended">Recommended</span>');
    expect(html).toContain('placeholder="Other..."');
    expect(html).toContain('>Next</button>');
    expect(html).toContain('Skip all');
    // Next starts disabled: the first question is not settled yet. Submit is only on the last step.
    expect(html).toContain('disabled=""');
    expect(html).not.toContain('>Submit</button>');
    // The question is a plain group container: no fieldset/legend (whose border crossed the wrapped question text)
    // and no inner scroll (the transcript body scrolls). Radios stay grouped by name.
    expect(html).not.toContain('<fieldset');
    expect(html).not.toContain('<legend');
    expect(html).toContain('role="group"');
    expect(html).toContain('aria-labelledby="question-q-call-q0-label"');
    expect(html).toContain('name="question-q-call-q0"');
    // A single-select question carries no multi-select hint.
    expect(html).not.toContain('Select all that apply');
    // The call itself never renders as a tool row.
    expect(html).not.toContain('class="tool');
  });

  it('a multi-select question shows the select-all hint with checkboxes', () => {
    const html = render([
      {
        type: 'agent_event',
        event: {
          type: 'question_request',
          call_id: 'multi',
          questions: [
            {
              id: 'q1',
              question: 'Which sizes?',
              header: 'Size',
              options: [
                { label: 's', description: '', recommended: false },
                { label: 'm', description: '', recommended: false },
              ],
              multiple: true,
            },
          ],
        },
      },
    ]);
    expect(html).toContain('type="checkbox"');
    expect(html).toContain('<div class="question-hint">Select all that apply</div>');
    expect(html).not.toContain('<fieldset');
    expect(html).not.toContain('<legend');
    expect(html).toContain('role="group"');
  });

  it('a failed send keeps the form, shows the error, and offers a retry on the last step', () => {
    const html = render([ask('q-call'), result('q-call', false)]);
    expect(html).toContain('<div class="question question-failed">');
    expect(html).toContain('<div class="question-error">no questions</div>');
    expect(html).toContain('>Next</button>');
    expect(html).toContain('type="radio"');
    expect(html).not.toContain('<fieldset');
    expect(html).not.toContain('<legend');
  });

  it('a failed send restores its answers and starts at the first unsettled question', () => {
    const answers = [
      { question_id: 'q1', selected: [0], skipped: false },
      { question_id: 'q2', selected: [], skipped: true },
    ];
    const html = render([
      ask('q-call'),
      { type: 'question_answering', callId: 'q-call', answers },
      { type: 'question_failed', callId: 'q-call', message: 'gone' },
    ]);
    expect(html).toContain('<div class="question question-failed">');
    // The first question is settled by the restored answer, so the card starts on the second one.
    expect(html).toContain('<span class="question-counter">2 / 2</span>');
    // The restored skip shows, and the restored answers settle every question, so Retry is enabled.
    expect(html).toContain('aria-pressed="true"');
    expect(html).toContain('>Unskip</button>');
    expect(html).toContain('class="question-submit">Retry</button>');
    // One retry button, not a Submit plus a Retry: the last step's Submit is the retry.
    expect(html.split('>Retry</button>').length - 1).toBe(1);
    expect(html).not.toContain('>Submit</button>');
    expect(html).not.toContain('<fieldset');
  });

  it('a failed Skip all (sent from the first step) restores to a single enabled Retry', () => {
    const answers = [
      { question_id: 'q1', selected: [], skipped: true },
      { question_id: 'q2', selected: [], skipped: true },
    ];
    const html = render([
      ask('q-call'),
      { type: 'question_answering', callId: 'q-call', answers },
      { type: 'question_failed', callId: 'q-call', message: 'gone' },
    ]);
    // Every draft is skipped, so every question is settled: the retry submits the whole payload at once.
    expect(html).toContain('<span class="question-counter">2 / 2</span>');
    expect(html).toContain('<div class="question-error">gone</div>');
    // Enabled (no disabled attribute on it): the restored skips settle every question.
    expect(html).toContain('class="question-submit">Retry</button>');
    expect(html.split('>Retry</button>').length - 1).toBe(1);
  });

  it('a closed card shows the summaries and the note, with no inputs or buttons', () => {
    const html = render([ask('q-call'), done]);
    expect(html).toContain('<div class="question question-closed">');
    expect(html).toContain('<span class="question-status question-status-cancelled">Cancelled</span>');
    expect(html).toContain('<div class="question-note">The turn ended before this question was answered.</div>');
    expect(html).not.toContain('type="radio"');
    expect(html).not.toContain('type="checkbox"');
    expect(html).not.toContain('question-other');
    expect(html).not.toContain('question-actions');
    expect(html).not.toContain('class="tool');
  });

  it('an answering card shows the wait, and no form', () => {
    const html = render([ask('q-call'), { type: 'question_answering', callId: 'q-call', answers: [{ question_id: 'q1', selected: [0], skipped: false }] }]);
    expect(html).toContain('<div class="question question-answering">');
    expect(html).toContain('Sending the answers...');
    expect(html).not.toContain('type="radio"');
  });

  it('a resolved card shows the outcome grouped by question', () => {
    const html = render([ask('q-call'), result('q-call')]);
    expect(html).toContain('<div class="question question-resolved">');
    expect(html).toContain('<span class="question-chip">Capa</span>');
    expect(html).toContain('<span class="question-status question-status-answered">Answered</span>');
    expect(html).toContain('<div class="question-line">a</div>');
    expect(html).toContain('<div class="question-line">Other: typed</div>');
    expect(html).not.toContain('type="radio"');
    expect(html).not.toContain('class="tool');
  });
});

describe('Transcript: the todo list the agent set', () => {
  const update = (items: Array<{ content: string; status: 'pending' | 'in_progress' | 'completed' }>): TranscriptAction => ({
    type: 'agent_event',
    event: { type: 'todo_update', items },
  });

  it('shows a title, then every item with its status word and text', () => {
    const html = render([
      update([
        { content: 'Read the spec', status: 'completed' },
        { content: 'Write <code> & tests', status: 'in_progress' },
        { content: 'Ship', status: 'pending' },
      ]),
    ]);
    expect(html).toContain('<div class="todo-set"><div class="notice notice-muted">TODO list</div>');
    expect(html).toContain('<li class="todo-item todo-completed"><span class="todo-mark" aria-hidden="true"></span><span class="todo-sr-only">Done: </span><span class="todo-text">Read the spec</span></li>');
    expect(html).toContain('<span class="todo-sr-only">In progress: </span><span class="todo-text">Write &lt;code&gt; &amp; tests</span>');
    expect(html).toContain('<span class="todo-sr-only">Pending: </span><span class="todo-text">Ship</span>');
  });

  it('a clear shows the cleared line, with no rows', () => {
    const html = render([update([{ content: 'a', status: 'pending' }]), update([])]);
    expect(html).toContain('<div class="notice notice-muted">TODO list cleared</div>');
    expect(html.match(/todo-item/g)?.length).toBe(1);
  });

  it('a status-only tick adds no second line', () => {
    const html = render([
      update([{ content: 'a', status: 'pending' }]),
      update([{ content: 'a', status: 'completed' }]),
    ]);
    expect(html.match(/TODO list</g)?.length ?? 0).toBe(1);
  });
});
