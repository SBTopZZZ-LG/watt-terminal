import assert from 'node:assert/strict';
import { afterAll, beforeAll, test } from 'vitest';
import { createProvider, scenario } from './provider.mjs';

let server, url;
beforeAll(async () => {
  server = createProvider();
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  url = `http://127.0.0.1:${server.address().port}/v1/chat/completions`;
});
afterAll(() => { server.closeAllConnections(); server.close(); });
const request = (text, extra = {}) => ({ messages: [{ role: 'user', content: text }], stream: true, ...extra });
const post = body => fetch(url, { method: 'POST', body: JSON.stringify(body) });
const summarize = (text, extra = {}) => ({
  messages: [
    { role: 'system', content: 'You summarize conversations for context compaction. Reply with a concise summary only.' },
    { role: 'user', content: text },
  ],
  stream: false,
  ...extra,
});
const summarizeWithHelp = text => ({
  messages: [
    ...summarize(text).messages,
    { role: 'assistant', content: scenario(request('mock:help')).text },
  ],
  stream: false,
});
const summarizeFlattened = userMarker => ({
  messages: [
    { role: 'system', content: 'You summarize conversations for context compaction. Reply with a concise summary only.' },
    { role: 'user', content: [
      `User: ${userMarker}`,
      `Assistant: ${scenario(request('mock:help')).text}`,
      'Tool get_screen: terminal output',
    ].join('\n') },
  ],
  stream: false,
});

test('script advances using this turn’s tool results, independently of earlier turns', () => {
  const messages = [{ role: 'user', content: 'mock:question' }, { role: 'tool', content: 'old' }, { role: 'user', content: 'mock:todo' }];
  assert.equal(scenario({ messages }).call.name, 'todo_write');
  messages.push({ role: 'tool', content: 'first' });
  assert.equal(scenario({ messages }).call.args.items[1].status, 'completed');
  messages.push({ role: 'tool', content: 'second' });
  assert.match(scenario({ messages }).text, /second/);
});

test('multipart text and arbitrary tool arguments are preserved', () => {
  const result = scenario(request([{ type: 'text', text: 'mock:tool get_screen {"lines":4}' }, { type: 'image_url', image_url: {} }]));
  assert.deepEqual(result.call, { name: 'get_screen', args: { lines: 4 } });
  assert.match(scenario(request('mock:tool get_screen {')).text, /valid JSON/);
});

test('stream emits split tool calls and a finish marker', async () => {
  const response = await post(request('mock:question'));
  assert.equal(response.status, 200);
  const events = (await response.text()).split('\n\n').filter(Boolean).map(line => line.slice(6));
  assert.equal(events.pop(), '[DONE]');
  const chunks = events.map(JSON.parse);
  const calls = chunks.flatMap(c => c.choices[0].delta.tool_calls ?? []);
  assert.equal(calls[0].function.name, 'ask_user');
  assert.equal(JSON.parse(calls.map(c => c.function.arguments).join('')).questions.length, 2);
  assert.equal(chunks.at(-1).choices[0].finish_reason, 'tool_calls');
});

test('non-streaming completions and HTTP errors use provider shapes', async () => {
  const completion = await (await post(request('mock:approval', { stream: false }))).json();
  assert.equal(completion.choices[0].message.tool_calls[0].function.name, 'run_command');
  const failure = await post(request('mock:http-429'));
  assert.equal(failure.status, 429);
  assert.match((await failure.json()).error.message, /429/);
});

test('image rejection succeeds on retry without the image', async () => {
  const withImage = request([{ type: 'text', text: 'mock:vision' }, { type: 'image_url', image_url: { url: 'data:image/png;base64,AA==' } }]);
  assert.equal((await post(withImage)).status, 400);
  const retry = await (await post(request('mock:vision', { stream: false }))).json();
  assert.match(retry.choices[0].message.content, /without images/);
});

test('stream failures and idle streams are controllable', async () => {
  const failure = await (await post(request('mock:stream-error'))).text();
  assert.match(failure, /Partial response/);
  assert.match(failure, /Scripted stream failure/);
  const controller = new AbortController();
  const idle = await fetch(url, { method: 'POST', body: JSON.stringify(request('mock:timeout')), signal: controller.signal });
  assert.equal(idle.status, 200);
  controller.abort();
});

test('tool conversations advance independently when requests are interleaved', async () => {
  const first = request('mock:todo', { stream: false });
  const second = request('mock:terminal', { stream: false });
  const readCall = async body => (await (await post(body)).json()).choices[0].message.tool_calls[0].function;
  assert.equal((await readCall(first)).name, 'todo_write');
  assert.equal((await readCall(second)).name, 'list_terminals');
  first.messages.push({ role: 'tool', content: 'first completed' });
  assert.equal(JSON.parse((await readCall(first)).arguments).items[1].status, 'completed');
  assert.equal((await readCall(second)).name, 'list_terminals');
  second.messages.push({ role: 'tool', content: 'first completed' });
  assert.equal((await readCall(second)).name, 'get_cwd');
});

test('bad requests and unsupported routes fail without stopping the provider', async () => {
  const bad = await fetch(url, { method: 'POST', body: '{' });
  assert.equal(bad.status, 400);
  const missing = await fetch(url.replace('/v1/chat/completions', '/missing'));
  assert.equal(missing.status, 404);
  const next = await post(request('mock:stream', { stream: false }));
  assert.equal(next.status, 200);
  assert.match((await next.json()).choices[0].message.content, /Mock complete/);
});

test('malformed and disconnected scenarios return failures followed by a healthy reply', async () => {
  const invalid = await post(request('mock:malformed'));
  assert.equal(await invalid.text(), 'not json');
  await assert.rejects(post(request('mock:disconnect')));
  const next = await post(request('mock:empty', { stream: false }));
  assert.equal((await next.json()).choices[0].message.content, '');
});

test('prompt usage grows with request size and mock:usage N overrides it in stream and non-stream', async () => {
  const small = await (await post(request('hi', { stream: false }))).json();
  const large = await (await post(request('x'.repeat(400), { stream: false }))).json();
  assert.ok(large.usage.prompt_tokens > small.usage.prompt_tokens);
  assert.equal(large.usage.completion_tokens, 25);
  const forced = await (await post(request('mock:usage 4500', { stream: false }))).json();
  assert.equal(forced.usage.prompt_tokens, 4500);
  assert.match(forced.choices[0].message.content, /4500/);
  const events = (await (await post(request('mock:usage 4500'))).text()).split('\n\n').filter(Boolean).map(line => line.slice(6));
  assert.equal(events.pop(), '[DONE]');
  assert.equal(JSON.parse(events.pop()).usage.prompt_tokens, 4500);
  const bad = await (await post(request('mock:usage 0', { stream: false }))).json();
  assert.match(bad.choices[0].message.content, /positive integer/);
});

test('summarizer requests ignore the mock scenario and return the scripted summary', async () => {
  const completion = await (await post(summarize('mock:http-500'))).json();
  assert.match(completion.choices[0].message.content, /Mock compacted summary/);
});

test('mock:compact-fail in the conversation makes the summarizer return HTTP 500', async () => {
  const failure = await post(summarize('mock:compact-fail'));
  assert.equal(failure.status, 500);
  const body = await failure.json();
  assert.equal(body.error.type, 'mock_error');
  assert.match(body.error.message, /http-500/);
});

test('mock:compact-slow delays the summarizer by compactDelayMs', async () => {
  const slow = createProvider({ compactDelayMs: 30 });
  await new Promise(resolve => slow.listen(0, '127.0.0.1', resolve));
  try {
    const slowUrl = `http://127.0.0.1:${slow.address().port}/v1/chat/completions`;
    const started = Date.now();
    const completion = await (await fetch(slowUrl, { method: 'POST', body: JSON.stringify(summarize('mock:compact-slow')) })).json();
    assert.ok(Date.now() - started >= 20);
    assert.match(completion.choices[0].message.content, /Mock compacted summary/);
  } finally {
    slow.closeAllConnections();
    slow.close();
  }
});

test('summarizer markers come from user messages only, with fail before slow', () => {
  assert.match(scenario(request('mock:help')).text, /in a user message/);
  assert.deepEqual(scenario(summarizeWithHelp('ordinary message')), { text: 'Mock compacted summary: earlier messages were summarised for testing.' });
  assert.deepEqual(scenario(summarizeWithHelp('mock:compact-slow'), { compactDelayMs: 30 }), { text: 'Mock compacted summary: earlier messages were summarised for testing.', wait: 30 });
  assert.deepEqual(scenario(summarizeWithHelp('mock:compact-fail')), { fault: 'http-500' });
});

test('mock:compact-slow in a user message still works when help text mentions compact-fail', async () => {
  const slow = createProvider({ compactDelayMs: 30 });
  await new Promise(resolve => slow.listen(0, '127.0.0.1', resolve));
  try {
    const slowUrl = `http://127.0.0.1:${slow.address().port}/v1/chat/completions`;
    const started = Date.now();
    const response = await fetch(slowUrl, { method: 'POST', body: JSON.stringify(summarizeWithHelp('mock:compact-slow')) });
    assert.equal(response.status, 200);
    assert.ok(Date.now() - started >= 20);
    assert.match((await response.json()).choices[0].message.content, /Mock compacted summary/);
  } finally {
    slow.closeAllConnections();
    slow.close();
  }
});

test('mock:compact-fail in a user message returns 500 even when assistant text mentions compact-slow', async () => {
  const failure = await post(summarizeWithHelp('mock:compact-fail'));
  assert.equal(failure.status, 500);
  assert.match((await failure.json()).error.message, /http-500/);
});

test('flattened transcript reads only User: lines so mock:compact-slow ignores help text in the same message', async () => {
  const slow = createProvider({ compactDelayMs: 30 });
  await new Promise(resolve => slow.listen(0, '127.0.0.1', resolve));
  try {
    const slowUrl = `http://127.0.0.1:${slow.address().port}/v1/chat/completions`;
    const started = Date.now();
    const response = await fetch(slowUrl, { method: 'POST', body: JSON.stringify(summarizeFlattened('mock:compact-slow')) });
    assert.equal(response.status, 200);
    assert.ok(Date.now() - started >= 20);
    assert.match((await response.json()).choices[0].message.content, /Mock compacted summary/);
    assert.deepEqual(scenario(summarizeFlattened('mock:compact-slow'), { compactDelayMs: 30 }), { text: 'Mock compacted summary: earlier messages were summarised for testing.', wait: 30 });
  } finally {
    slow.closeAllConnections();
    slow.close();
  }
});

test('flattened transcript with User: mock:compact-fail returns 500 despite compact-slow in assistant help text', async () => {
  const failure = await post(summarizeFlattened('mock:compact-fail'));
  assert.equal(failure.status, 500);
  assert.match((await failure.json()).error.message, /http-500/);
  assert.deepEqual(scenario(summarizeFlattened('mock:compact-fail')), { fault: 'http-500' });
});

test('mock:empty-once answers the identical retry while mock:empty stays empty', async () => {
  const once = request('mock:empty-once', { stream: false });
  assert.equal((await (await post(once)).json()).choices[0].message.content, '');
  assert.match((await (await post(once)).json()).choices[0].message.content, /after one empty reply/);
  const empty = request('mock:empty', { stream: false });
  assert.equal((await (await post(empty)).json()).choices[0].message.content, '');
  assert.equal((await (await post(empty)).json()).choices[0].message.content, '');
});
