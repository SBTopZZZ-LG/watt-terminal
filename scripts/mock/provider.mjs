import http from 'node:http';

// Scripts are selected from the most recent user message. Progress is derived from
// that turn's tool results, so concurrent chats do not share mutable scenario state.
function userText(message) {
  if (typeof message?.content === 'string') return message.content;
  if (Array.isArray(message?.content)) return message.content.filter(part => part.type === 'text').map(part => part.text ?? '').join('\n');
  return '';
}

function messageText(message) {
  const args = Array.isArray(message?.tool_calls)
    ? message.tool_calls.map(call => typeof call?.function?.arguments === 'string' ? call.function.arguments : JSON.stringify(call?.function?.arguments ?? '')).join('\n')
    : '';
  return `${userText(message)}\n${args}`;
}

// Mirrors the app's chars/4 token estimate so the context meter and auto-compaction grow with the request.
function estimate(input) {
  const messages = Array.isArray(input?.messages) ? input.messages : [];
  const chars = messages.map(messageText).join('\n').length + (input?.tools ? JSON.stringify(input.tools).length : 0);
  return Math.max(1, Math.ceil(chars / 4));
}

const SUMMARY_TEXT = 'Mock compacted summary: earlier messages were summarised for testing.';
// Watt sends a flattened transcript inside one user message. Only real user lines
// script compaction; assistant help text and tool output mention the same markers.
function compactionMarkers(messages) {
  return messages.filter(m => m.role === 'user').map(userText).map(text => {
    const lines = text.split(/\r?\n/).filter(line => /^User:\s?/.test(line)).map(line => line.replace(/^User:\s?/, ''));
    return lines.length ? lines.join('\n') : text;
  }).join('\n');
}
function isSummarizer(request) {
  const tools = request?.tools;
  if (tools && (!Array.isArray(tools) || tools.length > 0)) return false;
  const first = Array.isArray(request?.messages) ? request.messages[0] : null;
  return /context compaction/i.test(userText(first));
}

const tool = (name, args) => ({ name, args });
const questions = { questions: [
  { header: 'Choice', question: 'Which option should the mock use?', options: [{ label: 'First', recommended: true }, { label: 'Second' }] },
  { header: 'Features', question: 'Which features should be included?', multiple: true, options: [{ label: 'One' }, { label: 'Two' }] },
] };
const todos = [
  { content: 'Start mock work', status: 'completed' },
  { content: 'Inspect the terminal', status: 'in_progress' },
  { content: 'Finish mock work', status: 'pending' },
];

export function scenario(request, { compactDelayMs = 8000 } = {}) {
  const messages = Array.isArray(request.messages) ? request.messages : [];
  if (isSummarizer(request)) {
    const conversation = compactionMarkers(messages);
    if (conversation.includes('mock:compact-fail')) return { fault: 'http-500' };
    if (conversation.includes('mock:compact-slow')) return { text: SUMMARY_TEXT, wait: compactDelayMs };
    return { text: SUMMARY_TEXT };
  }
  const start = messages.findLastIndex(m => m.role === 'user');
  const text = userText(messages[start]).trim();
  const match = /^mock:([\w-]+)(?:\s+([\s\S]*))?$/i.exec(text);
  const name = match?.[1]?.toLowerCase() ?? 'help';
  const after = messages.slice(start + 1);
  const results = after.filter(m => m.role === 'tool');
  const step = results.length;
  const finish = () => ({ text: results.length ? `Mock tool result: ${String(results.at(-1).content ?? '').slice(0, 4000)}` : 'Mock scenario completed.' });
  if (name === 'tool') {
    if (step) return finish();
    const parts = /^(\S+)(?:\s+([\s\S]*))?$/.exec(match?.[2] ?? '');
    if (!parts) return { text: 'Use mock:tool TOOL_NAME {"argument":"value"}.' };
    try { return { call: tool(parts[1], JSON.parse(parts[2] || '{}')) }; }
    catch { return { text: 'Tool arguments must be valid JSON.' }; }
  }
  const scripts = {
    question: [tool('ask_user', questions)],
    approval: [tool('run_command', { command: 'echo Watt mock scenario', summary: 'Print a mock test message' })],
    todo: [tool('todo_write', { items: todos }), tool('todo_write', { items: todos.map(item => ({ ...item, status: 'completed' })) })],
    terminal: [tool('list_terminals', {}), tool('get_cwd', {}), tool('get_screen', {})],
    invalid: [tool('ask_user', { questions: [] })],
  };
  if (scripts[name]) return step < scripts[name].length ? { call: scripts[name][step] } : finish();
  if (name === 'stream') return { reasoning: 'Checking the scripted response. ', text: 'This response is streamed in small pieces.\n\n- First item\n- Second item\n\n**Mock complete.**', delay: 120 };
  if (name === 'slow') return { reasoning: 'This response is deliberately slow. ', text: 'Use this time to switch tabs, queue a message, or cancel the turn.', delay: 1000 };
  if (name === 'vision') {
    const hasImage = messages.some(m => Array.isArray(m.content) && m.content.some(part => part.type === 'image_url'));
    return hasImage ? { fault: 'vision' } : { text: 'Mock response without images.' };
  }
  if (name === 'timeout') return { fault: 'timeout' };
  if (name === 'disconnect') return { fault: 'disconnect' };
  if (name === 'malformed') return { fault: 'malformed' };
  if (name === 'stream-error') return { fault: 'stream-error' };
  if (name === 'http-429' || name === 'http-500' || name === 'http-400') return { fault: name };
  if (name === 'usage') {
    const arg = (match?.[2] ?? '').trim();
    if (!/^[1-9]\d*$/.test(arg) || !Number.isSafeInteger(Number(arg))) return { text: 'Use mock:usage N where N is a positive integer prompt token count.' };
    return { text: `Mock reply reporting ${arg} prompt tokens.`, usage: Number(arg) };
  }
  if (name === 'empty') return { text: '' };
  if (name === 'empty-once') return { text: '', retry: 'Mock reply after one empty reply.' };
  if (name === 'long') return { text: Array.from({ length: 100 }, (_, i) => `Paragraph ${i + 1}: mock output for scrolling and layout.`).join('\n\n'), delay: 5 };
  return { text: 'Mock scenarios: mock:stream, mock:slow, mock:question, mock:approval, mock:todo, mock:terminal, mock:invalid, mock:vision, mock:timeout, mock:disconnect, mock:malformed, mock:stream-error, mock:http-400, mock:http-429, mock:http-500, mock:usage N, mock:empty, mock:empty-once, mock:long. Put mock:compact-fail or mock:compact-slow in a user message to script compaction. Call any tool with mock:tool NAME {"argument":"value"}.' };
}

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const chunk = delta => `data: ${JSON.stringify({ choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`;
function pieces(text, size = 12) { return text.match(new RegExp(`[\\s\\S]{1,${size}}`, 'g')) ?? []; }

export function createProvider({ compactDelayMs = 8000 } = {}) {
  const emptyOnce = new Map();
  return http.createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') { res.writeHead(404).end(); return; }
    let body = '';
    try {
      for await (const data of req) {
        body += data;
        if (body.length > 32 * 1024 * 1024) { res.writeHead(413).end(); return; }
      }
      const input = JSON.parse(body);
      let result = scenario(input, { compactDelayMs });
      if (result.retry) {
        const messages = Array.isArray(input.messages) ? input.messages : [];
        const lastUser = messages.findLastIndex(m => m.role === 'user');
        const key = `${userText(messages[lastUser])}\0${messages.length}`;
        const first = !emptyOnce.has(key);
        if (emptyOnce.size > 200) emptyOnce.delete(emptyOnce.keys().next().value);
        emptyOnce.set(key, true);
        result = first ? { text: '' } : { text: result.retry };
      }
      const promptTokens = result.usage ?? estimate(input);
      if (result.wait) await sleep(result.wait);
      if (result.fault === 'vision') {
        res.writeHead(400, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: { message: 'Images are not supported by this mock model.' } })); return;
      }
      if (result.fault?.startsWith('http-')) {
        res.writeHead(Number(result.fault.slice(5)), { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ error: { message: `Scripted ${result.fault} failure`, type: 'mock_error' } })); return;
      }
      if (result.fault === 'disconnect') { res.destroy(); return; }
      if (result.fault === 'malformed') { res.writeHead(200, { 'Content-Type': 'application/json' }); res.end('not json'); return; }
      if (result.fault === 'timeout') {
        res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
        res.flushHeaders();
        return;
      }
      const call = result.call && { id: `mock_call_${Date.now()}`, type: 'function', function: { name: result.call.name, arguments: JSON.stringify(result.call.args) } };
      const message = { role: 'assistant', content: result.text ?? null, ...(result.reasoning ? { reasoning_content: result.reasoning } : {}), ...(call ? { tool_calls: [call] } : {}) };
      if (!input.stream) {
        if (result.fault === 'stream-error') { res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: { message: 'Scripted provider failure' } })); return; }
        res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ choices: [{ message, finish_reason: call ? 'tool_calls' : 'stop' }], usage: { prompt_tokens: promptTokens, completion_tokens: 25 } })); return;
      }
      res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
      if (result.fault === 'stream-error') {
        res.write(chunk({ content: 'Partial response before error. ' }));
        res.end(`data: ${JSON.stringify({ error: { message: 'Scripted stream failure' } })}\n\n`); return;
      }
      const deltas = [...pieces(result.reasoning ?? '').map(reasoning_content => ({ reasoning_content })), ...pieces(result.text ?? '').map(content => ({ content }))];
      if (call) {
        const args = call.function.arguments;
        const mid = Math.ceil(args.length / 2);
        deltas.push({ tool_calls: [{ index: 0, id: call.id, type: 'function', function: { name: call.function.name, arguments: args.slice(0, mid) } }] });
        deltas.push({ tool_calls: [{ index: 0, function: { arguments: args.slice(mid) } }] });
      }
      for (const delta of deltas) {
        if (res.destroyed) return;
        res.write(chunk(delta));
        if (result.delay) await sleep(result.delay);
      }
      if (!res.destroyed) res.end(`data: ${JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: call ? 'tool_calls' : 'stop' }], usage: { prompt_tokens: promptTokens, completion_tokens: 25 } })}\n\ndata: [DONE]\n\n`);
    } catch {
      if (!res.headersSent) res.writeHead(400, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: { message: 'Invalid mock request' } }));
      else res.destroy();
    }
  });
}
