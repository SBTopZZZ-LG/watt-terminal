import { describe, expect, it } from 'vitest';
import {
  agentSettingsInput,
  buildSaveInput,
  carriedDefault,
  chatHost,
  defaultModelKey,
  draftFromPreset,
  draftFromProvider,
  draftNew,
  effectiveVariants,
  emptySampling,
  fetchSummaryText,
  hasProblems,
  hostChangeNotice,
  hostOf,
  isAutoTicked,
  isCredentialName,
  isDirty,
  isLocalHttp,
  modelOptions,
  modelRefKey,
  modelSourceLabel,
  limitCommit,
  modelsUrlFor,
  newHeaderDraft,
  newModelDraft,
  newVariantDraft,
  parsePositiveInt,
  parseVariantBody,
  renameHeader,
  slugify,
  toggleSecret,
  urlProblem,
  validateDraft,
  variantOptions,
  withId,
  withModelId,
  withName,
} from './settingsForm';
import type { ProviderDraft, SamplingDraft, VariantDraft } from './settingsForm';
import type { Model, Provider, ProviderPreset, Settings } from './types';

const SAVED: Provider = {
  id: 'acme',
  name: 'Acme',
  chat_url: 'https://api.acme.test/v1/chat/completions',
  models_url: null,
  headers: [
    { name: 'X-Team', value: 'blue', secret: false },
    { name: 'X-Key', value: '', secret: true },
  ],
  stream: true,
  max_tokens: 512,
  models: [
    { id: 'big/one', context_limit: 8000, provider_context: 128000, source: 'fetched' },
    { id: 'mini', context_limit: null, provider_context: null, source: 'custom' },
  ],
};

const PRESENT = { api_key: true, headers: ['X-Key'] };

/** A saved provider's draft, as the editor starts from. */
function saved(over: Partial<Provider> = {}, present = PRESENT): ProviderDraft {
  return draftFromProvider({ ...SAVED, ...over }, present);
}

describe('parsePositiveInt', () => {
  it('reads whole numbers of at least 1, trimmed', () => {
    expect(parsePositiveInt('42')).toBe(42);
    expect(parsePositiveInt('  7 ')).toBe(7);
    expect(parsePositiveInt('007')).toBe(7);
    expect(parsePositiveInt('4294967295')).toBe(4294967295);
  });

  it('rejects blank, zero, negative, fractional, non-numeric and values over u32', () => {
    for (const text of ['', '   ', '0', '-1', '1.5', '1e3', 'abc', '12px', '4294967296']) {
      expect(parsePositiveInt(text), text).toBeNull();
    }
  });
});

describe('agentSettingsInput', () => {
  it('sends both agent fields when either one changes', () => {
    const saved = { on_denied: 'continue' as const, auto_compact: true };
    expect(agentSettingsInput(saved, { on_denied: 'stop' })).toEqual({ on_denied: 'stop', auto_compact: true });
    expect(agentSettingsInput(saved, { auto_compact: false })).toEqual({ on_denied: 'continue', auto_compact: false });
    expect(saved).toEqual({ on_denied: 'continue', auto_compact: true });
  });
});

describe('limitCommit', () => {
  it('refuses text that is neither blank nor a whole number of at least 1', () => {
    for (const text of ['0', '-3', 'abc', '1.5']) {
      expect(limitCommit(text, null), text).toEqual({ kind: 'invalid' });
    }
  });

  it('leaves the saved limit alone when the text matches it, blank included', () => {
    expect(limitCommit('12000', 12000)).toEqual({ kind: 'unchanged' });
    expect(limitCommit(' 12000 ', 12000)).toEqual({ kind: 'unchanged' });
    expect(limitCommit('', null)).toEqual({ kind: 'unchanged' });
  });

  it('sends the new value, or null when the text is cleared', () => {
    expect(limitCommit('15000', 12000)).toEqual({ kind: 'send', value: 15000 });
    expect(limitCommit('7', null)).toEqual({ kind: 'send', value: 7 });
    expect(limitCommit('', 12000)).toEqual({ kind: 'send', value: null });
  });
});

describe('slugify', () => {
  it('lower-cases the name and joins runs of other characters with a dash', () => {
    expect(slugify('OpenCode Go', [])).toBe('opencode-go');
    expect(slugify('  My  Local_LLM!! ', [])).toBe('my-local-llm');
  });

  it('gives an empty id when the name has no letters or digits', () => {
    expect(slugify('', [])).toBe('');
    expect(slugify('!!!', [])).toBe('');
  });

  it('keeps the id unique among the taken ids', () => {
    expect(slugify('Acme', ['acme'])).toBe('acme-2');
    expect(slugify('Acme', ['acme', 'acme-2'])).toBe('acme-3');
    expect(slugify('Acme', ['other'])).toBe('acme');
  });

  it('is at most 40 characters, with the unique suffix inside that limit and no trailing dash', () => {
    const long = 'a'.repeat(60);
    const first = slugify(long, []);
    expect(first).toHaveLength(40);
    const second = slugify(long, [first]);
    expect(second).toHaveLength(40);
    expect(second.endsWith('-2')).toBe(true);
    expect(second).not.toMatch(/--/);
    expect(slugify('x'.repeat(39) + ' y', [])).toBe('x'.repeat(39));
  });
});

describe('preset and new drafts', () => {
  const preset: ProviderPreset = {
    key: 'openrouter',
    label: 'OpenRouter',
    provider: {
      id: 'openrouter',
      name: 'OpenRouter',
      chat_url: 'https://openrouter.ai/api/v1/chat/completions',
      models_url: 'https://openrouter.ai/api/v1/models',
      headers: [{ name: 'X-Title', value: '{session_id}', secret: false }],
      stream: true,
      max_tokens: null,
      models: [],
    },
    needs_key: true,
    note: '',
  };

  it('a preset becomes a new draft with its URLs and a unique id from the name', () => {
    const d = draftFromPreset(preset, ['openrouter']);
    expect(d.isNew).toBe(true);
    expect(d.id).toBe('openrouter-2');
    expect(d.name).toBe('OpenRouter');
    expect(d.models_url).toBe('https://openrouter.ai/api/v1/models');
    expect(d.headers).toHaveLength(1);
    expect(d.headers[0].value).toBe('{session_id}');
    expect(d.apiKey).toBe('');
    expect(d.storedKey).toBe(false);
  });

  it('a blank new provider has no id until a name is typed', () => {
    const d = draftNew();
    expect(d.id).toBe('');
    expect(withName(d, 'Local Box', []).id).toBe('local-box');
  });

  it('a new provider id follows the name until the id is typed by hand', () => {
    let d = draftNew();
    d = withName(d, 'Local', []);
    expect(d.id).toBe('local');
    d = withName(d, 'Local Box', ['local']);
    expect(d.id).toBe('local-box');
    d = withId(d, 'mybox');
    d = withName(d, 'Something else', []);
    expect(d.id).toBe('mybox');
    expect(d.name).toBe('Something else');
  });

  it('a saved provider keeps its id when its name changes', () => {
    const d = withName(saved(), 'Renamed', []);
    expect(d.id).toBe('acme');
    expect(d.name).toBe('Renamed');
  });

  it('an untouched new draft, blank or from a preset, is clean against the draft it started from', () => {
    const fromPreset = draftFromPreset(preset, ['openrouter']);
    expect(isDirty(fromPreset, fromPreset)).toBe(false);
    const blank = draftNew();
    expect(isDirty(blank, blank)).toBe(false);
  });

  it('any edit to an untouched new draft makes it dirty: name, URL, typed key, header, model', () => {
    const start = draftFromPreset(preset, ['openrouter']);
    expect(isDirty(withName(start, 'OpenRouter Two', ['openrouter']), start)).toBe(true);
    expect(isDirty({ ...start, chat_url: 'https://openrouter.ai/api/v2/chat/completions' }, start)).toBe(true);
    expect(isDirty({ ...start, apiKey: 'sk-live' }, start)).toBe(true);
    expect(isDirty({ ...start, headers: [...start.headers, newHeaderDraft()] }, start)).toBe(true);
    expect(isDirty({ ...start, models: [newModelDraft('gpt')] }, start)).toBe(true);
  });

  it('typing a name and typing it back is clean again', () => {
    const start = draftFromPreset(preset, ['openrouter']);
    const typed = withName(start, 'Other', ['openrouter']);
    expect(isDirty(typed, start)).toBe(true);
    expect(isDirty(withName(typed, 'OpenRouter', ['openrouter']), start)).toBe(false);
  });
});

describe('draftFromProvider and the save round trip', () => {
  it('an untouched draft sends no secrets: api_key null, no header secret', () => {
    const input = buildSaveInput(saved());
    expect(input.api_key).toBeNull();
    expect(input.header_secrets).toEqual({});
  });

  it('the stored indicators come from the presence flags, and the draft holds no secret value', () => {
    const d = saved();
    expect(d.storedKey).toBe(true);
    expect(d.storedHeaders).toEqual(['X-Key']);
    expect(d.apiKey).toBe('');
    expect(d.headers.find((h) => h.name === 'X-Key')?.value).toBe('');
  });

  it('an untouched round trip gives back the saved provider, with secret header values as ""', () => {
    const input = buildSaveInput(saved());
    expect(input.provider).toEqual(SAVED);
  });

  it('the models list is always sent whole, with source, provider context and overrides kept', () => {
    const d = saved();
    d.models[0].context_limit = ' 4000 ';
    const input = buildSaveInput(d);
    expect(input.provider.models).toEqual([
      { id: 'big/one', context_limit: 4000, provider_context: 128000, source: 'fetched' },
      { id: 'mini', context_limit: null, provider_context: null, source: 'custom' },
    ]);
  });

  it('vision round-trips through the draft: true and false kept, absent and null omitted', () => {
    const d = saved({
      models: [
        { id: 'see', context_limit: null, provider_context: null, vision: true, source: 'fetched' },
        { id: 'blind', context_limit: null, provider_context: null, vision: false, source: 'fetched' },
        { id: 'unknown', context_limit: null, provider_context: null, source: 'custom' },
        { id: 'null-vision', context_limit: null, provider_context: null, vision: null, source: 'custom' },
      ],
    });
    expect(d.models.map((m) => m.vision)).toEqual([true, false, null, null]);
    const input = buildSaveInput(d);
    expect(input.provider.models[0]).toEqual({ id: 'see', context_limit: null, provider_context: null, vision: true, source: 'fetched' });
    expect(input.provider.models[1]).toEqual({ id: 'blind', context_limit: null, provider_context: null, vision: false, source: 'fetched' });
    expect(input.provider.models[2]).not.toHaveProperty('vision');
    expect(JSON.stringify(input.provider.models[2])).not.toContain('"vision"');
    expect(input.provider.models[3]).not.toHaveProperty('vision');
    expect(newModelDraft('fresh').vision).toBeNull();
  });
});

describe('buildSaveInput: API key', () => {
  it('a typed key is sent trimmed', () => {
    const d = { ...saved(), apiKey: '  sk-live-123  ' };
    expect(buildSaveInput(d).api_key).toBe('sk-live-123');
  });

  it('a key of spaces only is not a removal: it is treated as untouched', () => {
    const d = { ...saved(), apiKey: '   ' };
    expect(buildSaveInput(d).api_key).toBeNull();
  });

  it('a requested removal sends ""', () => {
    const d = { ...saved(), clearKey: true };
    expect(buildSaveInput(d).api_key).toBe('');
  });

  it('a typed key wins over a removal request', () => {
    const d = { ...saved(), clearKey: true, apiKey: 'sk-new' };
    expect(buildSaveInput(d).api_key).toBe('sk-new');
  });
});

describe('buildSaveInput: headers and secret headers', () => {
  it('a secret header is sent with value "", and only a typed value goes to header_secrets', () => {
    const d = saved();
    const secret = d.headers.find((h) => h.name === 'X-Key')!;
    secret.value = '  tok-9  ';
    const input = buildSaveInput(d);
    expect(input.header_secrets).toEqual({ 'X-Key': 'tok-9' });
    const sent = input.provider.headers.find((h) => h.name === 'X-Key')!;
    expect(sent).toEqual({ name: 'X-Key', value: '', secret: true });
  });

  it('a secret header with nothing typed is absent from header_secrets, which keeps the stored value', () => {
    const input = buildSaveInput(saved());
    expect(input.header_secrets).toEqual({});
  });

  it('a stored secret header asked to clear sends "" in header_secrets', () => {
    const d = saved();
    d.headers.find((h) => h.name === 'X-Key')!.clearStored = true;
    expect(buildSaveInput(d).header_secrets).toEqual({ 'X-Key': '' });
  });

  it('a typed value wins over a clear request for the same header', () => {
    const d = saved();
    const h = d.headers.find((x) => x.name === 'X-Key')!;
    h.clearStored = true;
    h.value = 'fresh';
    expect(buildSaveInput(d).header_secrets).toEqual({ 'X-Key': 'fresh' });
  });

  it('a plain header value is sent as typed, trimmed, and never goes to header_secrets', () => {
    const d = saved();
    d.headers.find((h) => h.name === 'X-Team')!.value = ' green ';
    d.headers.find((h) => h.name === 'X-Team')!.clearStored = true;
    const input = buildSaveInput(d);
    expect(input.provider.headers[0]).toEqual({ name: 'X-Team', value: 'green', secret: false });
    expect(input.header_secrets).toEqual({});
  });

  it('a header that is not secret any more sends no secret entry, and its stored value is dropped by the backend', () => {
    const d = saved();
    const h = d.headers.find((x) => x.name === 'X-Key')!;
    h.secret = false;
    h.value = 'plain-now';
    const input = buildSaveInput(d);
    expect(input.header_secrets).toEqual({});
    expect(input.provider.headers.find((x) => x.name === 'X-Key')).toEqual({ name: 'X-Key', value: 'plain-now', secret: false });
  });
});

describe('buildSaveInput: numbers, URLs and blanks', () => {
  it('blank token limits and a blank models URL are sent as null', () => {
    const d = { ...saved(), max_tokens: '  ', models_url: ' ' };
    const provider = buildSaveInput(d).provider;
    expect(provider.max_tokens).toBeNull();
    expect(provider.models_url).toBeNull();
  });

  it('numbers are parsed from text, and the URLs and name are trimmed', () => {
    const d = { ...saved(), max_tokens: '2048', chat_url: ' https://x.test/v1/chat/completions ', name: ' Acme ' };
    const provider = buildSaveInput(d).provider;
    expect(provider.max_tokens).toBe(2048);
    expect(provider.chat_url).toBe('https://x.test/v1/chat/completions');
    expect(provider.name).toBe('Acme');
  });
});

describe('isDirty', () => {
  it('with no baseline (null), a draft counts as unsaved', () => {
    expect(isDirty(draftNew(), null)).toBe(true);
  });

  it('an untouched saved provider is clean', () => {
    expect(isDirty(saved(), saved())).toBe(false);
  });

  it('typing a key, clearing a key, or changing a field is a change', () => {
    expect(isDirty({ ...saved(), apiKey: 'x' }, saved())).toBe(true);
    expect(isDirty({ ...saved(), clearKey: true }, saved())).toBe(true);
    expect(isDirty({ ...saved(), stream: false }, saved())).toBe(true);
    const d = saved();
    d.models.pop();
    expect(isDirty(d, saved())).toBe(true);
  });

  it('opening the key input or changing which secrets are stored does not make it dirty by itself', () => {
    expect(isDirty({ ...saved(), keyEditing: true }, saved())).toBe(false);
  });
});

describe('validateDraft', () => {
  const taken = ['other'];

  it('a complete draft has no problems', () => {
    const p = validateDraft(saved(), []);
    expect(hasProblems(p)).toBe(false);
  });

  it('an id must match the slug rule, and must not be taken by another provider', () => {
    expect(validateDraft(withId(draftNew(), 'Bad Id'), taken).id).toMatch(/Use 1 to 40 characters/);
    expect(validateDraft(withId(draftNew(), '-lead'), taken).id).toMatch(/Use 1 to 40/);
    expect(validateDraft(withId(draftNew(), 'other'), taken).id).toBe('The id "other" is already used by another provider.');
    expect(validateDraft(withId(draftNew(), 'fine_one-2'), taken).id).toBeUndefined();
  });

  it('a name is required, at most 80 characters, and without control characters', () => {
    expect(validateDraft({ ...saved(), name: '   ' }, []).name).toBe('Name is required.');
    expect(validateDraft({ ...saved(), name: 'n'.repeat(81) }, []).name).toBe('Name must be at most 80 characters.');
    expect(validateDraft({ ...saved(), name: 'a\u0007b' }, []).name).toBe('Name must not contain control characters.');
  });

  it('the chat URL must be https, or plain http to a local address', () => {
    expect(validateDraft({ ...saved(), chat_url: 'http://api.acme.test/x' }, []).chat_url).toMatch(/plain http/);
    expect(validateDraft({ ...saved(), chat_url: 'http://localhost:8080/v1/chat/completions' }, []).chat_url).toBeUndefined();
    expect(validateDraft({ ...saved(), chat_url: 'ftp://x.test/y' }, []).chat_url).toMatch(/http or https/);
    expect(validateDraft({ ...saved(), chat_url: 'not a url' }, []).chat_url).toMatch(/spaces or control/);
    expect(validateDraft({ ...saved(), chat_url: 'https://' }, []).chat_url).toMatch(/not a valid URL/);
    expect(validateDraft({ ...saved(), chat_url: '' }, []).chat_url).toBe('Chat URL is required.');
  });

  it('the models URL is optional, and checked when given', () => {
    expect(validateDraft({ ...saved(), models_url: '' }, []).models_url).toBeUndefined();
    expect(validateDraft({ ...saved(), models_url: 'https://u:p@x.test/models' }, []).models_url).toMatch(/user name/);
  });

  it('max output tokens must be blank or a positive whole number', () => {
    expect(validateDraft({ ...saved(), max_tokens: '0' }, []).max_tokens).toMatch(/whole number/);
    expect(validateDraft({ ...saved(), max_tokens: 'lots' }, []).max_tokens).toMatch(/whole number/);
    expect(validateDraft({ ...saved(), max_tokens: '' }, []).max_tokens).toBeUndefined();
  });

  it('header names are required, valid tokens and listed once, ignoring case', () => {
    const d = saved();
    d.headers.push({ key: 'n1', name: '', value: '', secret: false, clearStored: false, savedName: null, secretTouched: false });
    d.headers.push({ key: 'n2', name: 'Bad Name', value: '', secret: false, clearStored: false, savedName: null, secretTouched: false });
    d.headers.push({ key: 'n3', name: 'x-team', value: 'dup', secret: false, clearStored: false, savedName: null, secretTouched: false });
    const p = validateDraft(d, []);
    expect(p.headers.n1).toBe('Header name is required.');
    expect(p.headers.n2).toMatch(/not a valid HTTP header name/);
    expect(p.headers.n3).toBe('Header "x-team" is listed more than once.');
  });

  it('credential header names must be secret headers, and the error names the header', () => {
    const names = ['Authorization', 'proxy-authorization', 'X-Api-Key', 'API-KEY', 'x-goog-api-key', 'X-Auth-Token'];
    for (const name of names) {
      const d = saved();
      d.headers.push({ key: 'cred', name, value: 'v', secret: false, clearStored: false, savedName: null, secretTouched: false });
      const problem = validateDraft(d, []).headers.cred;
      expect(problem).toContain(`"${name}"`);
      expect(problem).toMatch(/must be a secret header/);
      d.headers[d.headers.length - 1].secret = true;
      expect(validateDraft(d, []).headers.cred).toBeUndefined();
    }
    const d = saved();
    d.headers.push({ key: 'plain', name: 'X-Plain', value: 'v', secret: false, clearStored: false, savedName: null, secretTouched: false });
    expect(validateDraft(d, []).headers.plain).toBeUndefined();
  });

  it('a plain header value is limited to 500 characters and no control characters; a secret value has no length rule', () => {
    const d = saved();
    d.headers[0].value = 'v'.repeat(501);
    expect(validateDraft(d, []).headers[d.headers[0].key]).toMatch(/at most 500 characters/);
    d.headers[0].value = 'a\nb';
    expect(validateDraft(d, []).headers[d.headers[0].key]).toMatch(/control characters/);
    const e = saved();
    e.headers[1].value = 'z'.repeat(600);
    expect(validateDraft(e, []).headers[e.headers[1].key]).toBeUndefined();
  });

  it('model ids are listed once, and a context limit must be blank or a positive whole number', () => {
    const d = saved();
    const dup = newModelDraft('mini');
    d.models.push(dup);
    d.models[0].context_limit = '0';
    const p = validateDraft(d, []);
    // Problems are keyed by the model row key, not by id.
    expect(p.models[dup.key]).toBe('Model "mini" is listed more than once.');
    expect(p.models[d.models[0].key]).toMatch(/whole number of at least 1/);
  });

  it('hasProblems reports any entry', () => {
    expect(hasProblems({ headers: {}, models: {}, variants: {} })).toBe(false);
    expect(hasProblems({ headers: {}, models: { m: 'x' }, variants: {} })).toBe(true);
    expect(hasProblems({ headers: { h: 'x' }, models: {}, variants: {} })).toBe(true);
    expect(hasProblems({ headers: {}, models: {}, variants: { v1: 'x' } })).toBe(true);
  });
});

describe('URL helpers', () => {
  it('urlProblem is null for a good https address and a local http one', () => {
    expect(urlProblem('https://api.test/v1', 'Chat URL')).toBeNull();
    expect(urlProblem('http://127.0.0.1:9/v1', 'Chat URL')).toBeNull();
    expect(urlProblem('http://[::1]:9/v1', 'Chat URL')).toBeNull();
  });

  it('urlProblem rejects a fragment', () => {
    expect(urlProblem('https://api.test/v1#x', 'Chat URL')).toMatch(/fragment/);
  });

  it('isLocalHttp is true only for plain http to a local address', () => {
    expect(isLocalHttp('http://localhost:8080/v1/chat/completions')).toBe(true);
    expect(isLocalHttp('https://localhost:8443/v1')).toBe(false);
    expect(isLocalHttp('http://api.test/v1')).toBe(false);
    expect(isLocalHttp('nonsense')).toBe(false);
  });

  it('modelsUrlFor uses the explicit URL, else derives it from a chat completions URL, else null', () => {
    expect(modelsUrlFor({ models_url: ' https://m.test/list ', chat_url: 'https://x.test/v1/chat/completions' })).toBe('https://m.test/list');
    expect(modelsUrlFor({ models_url: '', chat_url: 'https://x.test/v1/chat/completions' })).toBe('https://x.test/v1/models');
    expect(modelsUrlFor({ models_url: '', chat_url: 'https://x.test/generate' })).toBeNull();
  });

  it('chatHost shows the host, and the raw text when the URL does not parse', () => {
    expect(chatHost('https://api.acme.test:8443/v1/chat/completions')).toBe('api.acme.test:8443');
    expect(chatHost('not a url')).toBe('not a url');
  });
});

describe('fetchSummaryText', () => {
  it('says what the fetch changed, in one line', () => {
    expect(fetchSummaryText({ added: 3, updated: 1, removed: 2, removed_models: [], total: 12 })).toBe(
      '+3 new, 1 updated, 2 removed. 12 models in the list.',
    );
  });

  it('names the removed models when the summary carries them, truncated past three', () => {
    expect(
      fetchSummaryText({
        added: 0,
        updated: 4,
        removed: 5,
        removed_models: ['a', 'b', 'c', 'd', 'e'].map((model_id) => ({ provider_id: 'acme', model_id })),
        total: 9,
      }),
    ).toBe('+0 new, 4 updated, 5 removed. 9 models in the list. Removed: acme/a, acme/b, acme/c and 2 more.');
  });
});

describe('model row keys, rename and the carried default', () => {
  it('saved rows get deterministic keys by index, and a rebuilt draft lines up with the baseline', () => {
    const d = saved();
    expect(d.models.map((m) => m.key)).toEqual(['model-0', 'model-1']);
    expect(saved().models.map((m) => m.key)).toEqual(d.models.map((m) => m.key));
  });

  it('a new custom row gets a fresh key that no saved row has, and keys never reach the save input', () => {
    const added = newModelDraft('gpt');
    expect(added.key).not.toBe('model-0');
    expect(added.key).not.toBe('model-1');
    expect(newModelDraft('other').key).not.toBe(added.key);
    const input = buildSaveInput({ ...saved(), models: [added] });
    expect(input.provider.models[0]).not.toHaveProperty('key');
    expect(JSON.stringify(input)).not.toContain(added.key);
  });

  it('editing a fetched model id flips it to custom; once custom it stays custom', () => {
    const key = saved().models[0].key;
    const renamed = withModelId(saved(), key, 'big/two');
    expect(renamed.models[0]).toMatchObject({ id: 'big/two', source: 'custom' });
    // Typing the original id back does not flip it back to fetched.
    expect(withModelId(renamed, key, 'big/one').models[0].source).toBe('custom');
    // A custom model's id edit changes only the id.
    const customKey = saved().models[1].key;
    expect(withModelId(saved(), customKey, 'mini-2').models[1]).toMatchObject({ id: 'mini-2', source: 'custom' });
    // Trimming only is not a rename.
    expect(withModelId(saved(), key, '  big/one  ').models[0].source).toBe('fetched');
  });

  it('carriedDefault follows a renamed default model, and only then', () => {
    const baseline = saved();
    const current = { provider_id: 'acme', model_id: 'big/one', variant: 'fast' };
    const renamed = withModelId(baseline, baseline.models[0].key, 'big/two');
    expect(carriedDefault(baseline, renamed, 'acme', current)).toEqual({ provider_id: 'acme', model_id: 'big/two', variant: 'fast' });
    expect(carriedDefault(baseline, baseline, 'acme', current)).toBeUndefined();
    expect(carriedDefault(baseline, renamed, 'acme', { provider_id: 'other', model_id: 'big/one' })).toBeUndefined();
    expect(carriedDefault(baseline, renamed, 'acme', null)).toBeUndefined();
    // Renaming a non-default model carries nothing.
    const other = withModelId(baseline, baseline.models[1].key, 'mini-2');
    expect(carriedDefault(baseline, other, 'acme', current)).toBeUndefined();
    // A removed default row carries nothing.
    const removed = { ...baseline, models: baseline.models.slice(1) };
    expect(carriedDefault(baseline, removed, 'acme', current)).toBeUndefined();
  });

  it('defaultModelKey finds the baseline row of the settings default, by key', () => {
    const baseline = saved();
    expect(defaultModelKey(baseline, 'acme', { provider_id: 'acme', model_id: 'mini' })).toBe(baseline.models[1].key);
    expect(defaultModelKey(baseline, 'acme', { provider_id: 'other', model_id: 'mini' })).toBeNull();
    expect(defaultModelKey(baseline, 'other', { provider_id: 'acme', model_id: 'mini' })).toBeNull();
    expect(defaultModelKey(baseline, 'acme', null)).toBeNull();
    expect(defaultModelKey(null, 'acme', { provider_id: 'acme', model_id: 'mini' })).toBeNull();
    expect(defaultModelKey(baseline, 'acme', { provider_id: 'acme', model_id: 'gone' })).toBeNull();
  });

  it('the source labels are Fetched and Custom', () => {
    expect(modelSourceLabel('fetched')).toBe('Fetched');
    expect(modelSourceLabel('custom')).toBe('Custom');
  });
});

describe('modelOptions and modelRefKey', () => {
  const settings: Settings = {
    version: 1,
    providers: [
      { ...SAVED },
      { ...SAVED, id: 'local', name: 'Local box', models: [{ id: 'llama', context_limit: null, provider_context: null, source: 'custom' }] },
      { ...SAVED, id: 'empty', name: 'Empty', models: [] },
    ],
    default_model: null,
    global_context_limit: null,
    approval: { mode: 'manual', allow: [], deny: [], nested: 'ask' },
    integration: { agent_requests: 'ask' },
    agent: { on_denied: 'continue', auto_compact: true },
    limits: { max_model_calls: 50, model_calls_unlimited: false, max_poll_calls: 60, max_commands_per_turn: 30, max_wait_minutes: 30 },
    mcp: { servers: [] },
  };

  it('lists every model of every provider in order, labelled "Provider · model"', () => {
    const options = modelOptions(settings);
    expect(options.map((o) => o.label)).toEqual(['Acme · big/one', 'Acme · mini', 'Local box · llama']);
  });

  it('keys are unique even when a model id contains a slash', () => {
    const keys = modelOptions(settings).map((o) => o.key);
    expect(new Set(keys).size).toBe(keys.length);
    expect(modelRefKey({ provider_id: 'acme', model_id: 'big/one' })).not.toBe(modelRefKey({ provider_id: 'acme/big', model_id: 'one' }));
  });

  it('the key stays base-only: a variant never changes it', () => {
    expect(modelRefKey({ provider_id: 'acme', model_id: 'big/one', variant: 'high' })).toBe(
      modelRefKey({ provider_id: 'acme', model_id: 'big/one' }),
    );
    expect(modelRefKey({ provider_id: 'acme', model_id: 'big/one', variant: null })).toBe(
      modelRefKey({ provider_id: 'acme', model_id: 'big/one' }),
    );
  });
});

describe('effectiveVariants and variantOptions', () => {
  const model: Model = {
    id: 'big/one',
    context_limit: null,
    provider_context: null,
    source: 'fetched',
    variants: [
      { id: 'high', label: 'High effort', body: { reasoning: { effort: 'high' } }, source: 'manual' },
      { id: 'high', label: 'High', body: { reasoning: { effort: 'high' } }, source: 'auto' },
      { id: 'low', label: 'Low', body: { reasoning: { effort: 'low' } }, source: 'auto' },
    ],
  };

  it('manual wins over an auto variant with the same id', () => {
    expect(effectiveVariants(model).map((v) => [v.id, v.label, v.source])).toEqual([
      ['high', 'High effort', 'manual'],
      ['low', 'Low', 'auto'],
    ]);
  });

  it('duplicates within one source keep the first, and a model without variants has none', () => {
    const dupes: Model = {
      ...model,
      variants: [
        { id: 'low', label: 'Low', body: { a: 1 }, source: 'auto' },
        { id: 'low', label: 'Low again', body: { a: 2 }, source: 'auto' },
      ],
    };
    expect(effectiveVariants(dupes).map((v) => v.label)).toEqual(['Low']);
    expect(effectiveVariants({ ...model, variants: undefined })).toEqual([]);
    expect(effectiveVariants({ ...model, variants: [] })).toEqual([]);
  });

  it('variantOptions tags the manual labels, and is empty with no default or a missing model', () => {
    const settings: Settings = {
      version: 1,
      providers: [{ ...SAVED, models: [model] }],
      default_model: null,
      global_context_limit: null,
      approval: { mode: 'manual', allow: [], deny: [], nested: 'ask' },
      integration: { agent_requests: 'ask' },
      agent: { on_denied: 'continue', auto_compact: true },
      limits: { max_model_calls: 50, model_calls_unlimited: false, max_poll_calls: 60, max_commands_per_turn: 30, max_wait_minutes: 30 },
      mcp: { servers: [] },
    };
    const ref = { provider_id: 'acme', model_id: 'big/one' };
    expect(variantOptions(settings, ref)).toEqual([
      { id: 'high', label: 'High effort (manual)' },
      { id: 'low', label: 'Low' },
    ]);
    expect(variantOptions(settings, null)).toEqual([]);
    expect(variantOptions(settings, { provider_id: 'acme', model_id: 'gone' })).toEqual([]);
    expect(variantOptions(settings, { provider_id: 'gone', model_id: 'big/one' })).toEqual([]);
  });
});

describe('isCredentialName', () => {
  it('matches the credential words, in any case and anywhere in the name', () => {
    for (const name of ['X-Api-Key', 'Authorization', 'X-Auth-Token', 'client_secret', 'Password', 'Cookie', 'x-session-key']) {
      expect(isCredentialName(name)).toBe(true);
    }
  });

  it('leaves ordinary header names alone', () => {
    for (const name of ['X-Team', 'Content-Type', 'X-Session', 'Accept', '']) {
      expect(isCredentialName(name)).toBe(false);
    }
  });
});

describe('renameHeader and toggleSecret: the Secret toggle', () => {
  it('ticks an untouched row whose name becomes a credential name, as it is typed', () => {
    const row = { ...newHeaderDraft(), name: 'X-Team' };
    expect(renameHeader(row, 'X-Api-Key')).toMatchObject({ name: 'X-Api-Key', secret: true });
    expect(renameHeader(row, 'X-Api')).toMatchObject({ name: 'X-Api', secret: false });
  });

  it('never unticks: a ticked row whose name stops matching stays ticked', () => {
    const ticked = renameHeader({ ...newHeaderDraft(), name: 'X-Api-Key' }, 'X-Api-Key');
    expect(renameHeader(ticked, 'X-Team')).toMatchObject({ name: 'X-Team', secret: true });
  });

  it('a row whose toggle the user set by hand is not ticked by its name', () => {
    const untouched = toggleSecret({ ...newHeaderDraft(), name: 'X-Team' }, false);
    expect(untouched.secretTouched).toBe(true);
    expect(renameHeader(untouched, 'X-Api-Key').secret).toBe(false);
  });

  it('a manual untick sticks, and a manual tick sets the touched flag too', () => {
    const row = renameHeader({ ...newHeaderDraft(), name: '' }, 'X-Api-Key');
    const unticked = toggleSecret(row, false);
    expect(unticked).toMatchObject({ secret: false, secretTouched: true });
    expect(toggleSecret({ ...newHeaderDraft(), name: 'Accept' }, true)).toMatchObject({ secret: true, secretTouched: true });
  });

  it('the note shows only while the row is ticked, credential-named and untouched', () => {
    const typed = renameHeader({ ...newHeaderDraft() }, 'X-Api-Key');
    expect(isAutoTicked(typed)).toBe(true);
    expect(isAutoTicked(toggleSecret(typed, true))).toBe(false);
    expect(isAutoTicked({ ...newHeaderDraft(), name: 'X-Team' })).toBe(false);
  });
});

describe('draftFromPreset and draftFromProvider: the Secret toggle at the start', () => {
  const preset: ProviderPreset = {
    key: 'x',
    label: 'X',
    provider: { ...SAVED, id: 'x', name: 'X', headers: [{ name: 'X-Api-Key', value: '', secret: false }, { name: 'X-Team', value: 'b', secret: false }] },
    needs_key: true,
    note: '',
  };

  it('a preset row with a credential name starts ticked and untouched, and the note shows', () => {
    const [keyRow, teamRow] = draftFromPreset(preset, []).headers;
    expect(keyRow).toMatchObject({ name: 'X-Api-Key', secret: true, secretTouched: false });
    expect(isAutoTicked(keyRow)).toBe(true);
    expect(teamRow).toMatchObject({ secret: false, secretTouched: false });
  });

  it('a saved row starts touched, so it is never auto-ticked and never shows the note', () => {
    const [team, key] = saved().headers;
    expect(team).toMatchObject({ secret: false, secretTouched: true });
    expect(key).toMatchObject({ secret: true, secretTouched: true, savedName: 'X-Key' });
    expect(isAutoTicked(key)).toBe(false);
  });

  it('a saved plain header has no saved name, so a later secret toggle renames nothing', () => {
    expect(saved().headers[0].savedName).toBeNull();
  });
});

describe('buildSaveInput: previous_name and the UI-only flag', () => {
  it('a saved secret header renamed with no new value carries previous_name', () => {
    const d = saved();
    d.headers = d.headers.map((h) => (h.secret ? { ...h, name: 'X-Other-Key' } : h));
    const input = buildSaveInput(d);
    expect(input.provider.headers.find((h) => h.secret)).toEqual({ name: 'X-Other-Key', value: '', secret: true, previous_name: 'X-Key' });
    expect(input.header_secrets).toEqual({});
  });

  it('a case-only rename does not carry previous_name (the backend treats it as the same header)', () => {
    const d = saved();
    d.headers = d.headers.map((h) => (h.secret ? { ...h, name: 'x-key' } : h));
    expect(buildSaveInput(d).provider.headers.find((h) => h.secret)).not.toHaveProperty('previous_name');
  });

  it('a typed value wins: the new name gets it and no previous_name is sent', () => {
    const d = saved();
    d.headers = d.headers.map((h) => (h.secret ? { ...h, name: 'X-Other-Key', value: ' fresh ' } : h));
    const input = buildSaveInput(d);
    expect(input.provider.headers.find((h) => h.secret)).not.toHaveProperty('previous_name');
    expect(input.header_secrets).toEqual({ 'X-Other-Key': 'fresh' });
  });

  it('a removal asked for does not carry previous_name', () => {
    const d = saved();
    d.headers = d.headers.map((h) => (h.secret ? { ...h, name: 'X-Other-Key', clearStored: true } : h));
    expect(buildSaveInput(d).provider.headers.find((h) => h.secret)).not.toHaveProperty('previous_name');
  });

  it('an unchanged name, a plain header and a new row carry no previous_name', () => {
    expect(buildSaveInput(saved()).provider.headers.some((h) => 'previous_name' in h)).toBe(false);
    const d = saved();
    d.headers = d.headers.map((h) => (h.secret ? h : { ...h, name: 'X-Renamed' }));
    expect(buildSaveInput(d).provider.headers.some((h) => 'previous_name' in h)).toBe(false);
    const fresh = { ...saved(), headers: [{ ...newHeaderDraft(), name: 'X-New', secret: true }] };
    expect(buildSaveInput(fresh).provider.headers[0]).not.toHaveProperty('previous_name');
  });

  it('the UI-only flags never reach the save input, and do not make a draft dirty', () => {
    const d = saved();
    const touchedOnly = { ...d, headers: d.headers.map((h) => ({ ...h, secretTouched: false, savedName: null })) };
    expect(JSON.stringify(buildSaveInput(touchedOnly))).not.toMatch(/secretTouched|savedName/);
    expect(isDirty(touchedOnly, d)).toBe(false);
  });
});

describe('parseVariantBody', () => {
  it('parses a JSON object, nested values kept', () => {
    expect(parseVariantBody('{"reasoning":{"effort":"high"},"temperature":0.5}')).toEqual({
      reasoning: { effort: 'high' },
      temperature: 0.5,
    });
  });

  it('invalid JSON is {}, so the save is blocked and validation reports it', () => {
    expect(parseVariantBody('{"reasoning":')).toEqual({});
    expect(parseVariantBody('')).toEqual({});
    expect(parseVariantBody('not json')).toEqual({});
  });

  it('JSON that is not an object is {}', () => {
    for (const text of ['[1,2]', '"x"', '42', 'true', 'null']) {
      expect(parseVariantBody(text), text).toEqual({});
    }
  });
});

describe('newVariantDraft', () => {
  it('starts blank with the given source and a fresh key each time', () => {
    const a = newVariantDraft('manual');
    const b = newVariantDraft('manual');
    expect(a).toMatchObject({ id: '', label: '', body: '', source: 'manual' });
    expect(a.key).not.toBe(b.key);
    expect(newVariantDraft('auto').source).toBe('auto');
  });
});

/** A variant row with a fixed key, for validation tests. */
function variant(over: Partial<VariantDraft> & { key: string }): VariantDraft {
  return { id: 'high', label: 'High', body: '{"reasoning":{"effort":"high"}}', source: 'manual', ...over };
}

/** A saved draft whose first model carries the given variant rows. */
function withVariants(rows: VariantDraft[]): ProviderDraft {
  const d = saved();
  d.models[0].variants = rows;
  return d;
}

describe('draftFromProvider and buildSaveInput: variants', () => {
  it('a saved variant becomes a row with a 2-space-indented body', () => {
    const d = draftFromProvider({
      ...SAVED,
      models: [
        {
          ...SAVED.models[0],
          variants: [{ id: 'high', label: 'High', body: { reasoning: { effort: 'high' } }, source: 'manual' }],
        },
        SAVED.models[1],
      ],
    });
    expect(d.models[0].variants).toHaveLength(1);
    expect(d.models[0].variants[0]).toMatchObject({ id: 'high', label: 'High', source: 'manual' });
    expect(d.models[0].variants[0].body).toBe(JSON.stringify({ reasoning: { effort: 'high' } }, null, 2));
    expect(d.models[1].variants).toEqual([]);
  });

  it('variants round-trip: trimmed ids and labels, parsed bodies, sources kept', () => {
    const d = withVariants([
      variant({ key: 'v1', id: '  high ', label: ' High effort ', body: '{"reasoning":{"effort":"high"}}', source: 'manual' }),
      variant({ key: 'v2', id: 'low', label: 'Low', body: '{"reasoning":{"effort":"low"}}', source: 'auto' }),
    ]);
    expect(buildSaveInput(d).provider.models[0].variants).toEqual([
      { id: 'high', label: 'High effort', body: { reasoning: { effort: 'high' } }, source: 'manual' },
      { id: 'low', label: 'Low', body: { reasoning: { effort: 'low' } }, source: 'auto' },
    ]);
  });

  it('models without variants save without the key, so old files round-trip byte-identical', () => {
    const models = buildSaveInput(saved()).provider.models;
    for (const m of models) {
      expect(m).not.toHaveProperty('variants');
    }
    expect(JSON.stringify(buildSaveInput(saved()).provider)).toBe(JSON.stringify(SAVED));
  });

  it('a variant edit makes the draft dirty, but row keys alone never do', () => {
    const d = withVariants([variant({ key: 'v1' })]);
    const base = withVariants([variant({ key: 'v1' })]);
    expect(isDirty(d, base)).toBe(false);
    expect(isDirty(withVariants([variant({ key: 'other' })]), base)).toBe(false);
    const edited = withVariants([variant({ key: 'v1', label: 'Higher' })]);
    expect(isDirty(edited, base)).toBe(true);
    const added = withVariants([variant({ key: 'v1' }), variant({ key: 'v2', id: 'low' })]);
    expect(isDirty(added, base)).toBe(true);
  });
});

describe('validateDraft: variants', () => {
  it('a clean manual variant has no problems', () => {
    expect(hasProblems(validateDraft(withVariants([variant({ key: 'v1' })]), []))).toBe(false);
  });

  it('a variant id matches the backend slug: lower-case start, 1 to 32 of a-z 0-9 - _', () => {
    for (const id of ['', '  ', 'High', '-low', 'has space', 'a'.repeat(33), 'UPPER', 'dot.name']) {
      const p = validateDraft(withVariants([variant({ key: 'v1', id })]), []);
      expect(p.variants.v1, id).toMatch(/Variant id must be 1 to 32 characters/);
    }
    expect(validateDraft(withVariants([variant({ key: 'v1', id: 'a'.repeat(32) })]), []).variants).toEqual({});
    expect(validateDraft(withVariants([variant({ key: 'v1', id: ' x-high_2 ' })]), []).variants).toEqual({});
  });

  it('a label is required, at most 80 characters, without control characters', () => {
    expect(validateDraft(withVariants([variant({ key: 'v1', label: '  ' })]), []).variants.v1).toBe('Variant label is required.');
    expect(validateDraft(withVariants([variant({ key: 'v1', label: 'l'.repeat(81) })]), []).variants.v1).toBe(
      'Variant label must be at most 80 characters.',
    );
    expect(validateDraft(withVariants([variant({ key: 'v1', label: 'a\u0007b' })]), []).variants.v1).toBe(
      'Variant label must not contain control characters.',
    );
  });

  it('a body must parse to a non-empty JSON object', () => {
    expect(validateDraft(withVariants([variant({ key: 'v1', body: '{"a":' })]), []).variants.v1).toBe(
      'Variant body must be a JSON object.',
    );
    expect(validateDraft(withVariants([variant({ key: 'v1', body: '[1]' })]), []).variants.v1).toBe(
      'Variant body must be a JSON object.',
    );
    expect(validateDraft(withVariants([variant({ key: 'v1', body: '{}' })]), []).variants.v1).toBe(
      'Variant body must be a non-empty JSON object.',
    );
    expect(validateDraft(withVariants([variant({ key: 'v1', body: '  {"a":1}  ' })]), []).variants).toEqual({});
  });

  it('a body must not set a protected key', () => {
    for (const key of ['model', 'messages', 'stream', 'tools', 'stream_options', 'max_tokens', 'max_completion_tokens', 'models']) {
      const p = validateDraft(withVariants([variant({ key: 'v1', body: JSON.stringify({ [key]: 1, reasoning: { effort: 'x' } }) })]), []);
      expect(p.variants.v1, key).toBe(`Variant body must not set "${key}".`);
    }
    expect(validateDraft(withVariants([variant({ key: 'v1' })]), []).variants).toEqual({});
  });

  it('a body must serialize to at most 4096 bytes', () => {
    const big = JSON.stringify({ pad: 'x'.repeat(4100) });
    expect(validateDraft(withVariants([variant({ key: 'v1', body: big })]), []).variants.v1).toBe(
      'Variant body must serialize to at most 4096 bytes.',
    );
    const small = JSON.stringify({ pad: 'x'.repeat(100) });
    expect(validateDraft(withVariants([variant({ key: 'v1', body: small })]), []).variants).toEqual({});
  });

  it('a body must nest at most 8 levels deep, matching the backend count', () => {
    const nest = (n: number) => {
      let body: unknown = 1;
      for (let i = 0; i < n; i += 1) {
        body = { n: body };
      }
      return JSON.stringify(body);
    };
    expect(validateDraft(withVariants([variant({ key: 'v1', body: nest(8) })]), []).variants).toEqual({});
    expect(validateDraft(withVariants([variant({ key: 'v1', body: nest(9) })]), []).variants.v1).toBe(
      'Variant body must nest at most 8 levels deep.',
    );
  });

  it('duplicate ids are an error only among manual variants; a manual may shadow an auto', () => {
    const dupes = withVariants([
      variant({ key: 'v1', id: 'high', source: 'manual' }),
      variant({ key: 'v2', id: 'high', source: 'manual' }),
    ]);
    const p = validateDraft(dupes, []);
    expect(p.variants.v1).toBeUndefined();
    expect(p.variants.v2).toBe('Variant "high" is listed more than once.');
    expect(hasProblems(p)).toBe(true);

    const shadow = withVariants([
      variant({ key: 'v1', id: 'high', source: 'manual' }),
      variant({ key: 'v2', id: 'high', label: 'High', body: '{"a":1}', source: 'auto' }),
    ]);
    expect(validateDraft(shadow, []).variants).toEqual({});

    const autoDupes = withVariants([
      variant({ key: 'v1', id: 'high', body: '{"a":1}', source: 'auto' }),
      variant({ key: 'v2', id: 'high', label: 'High again', body: '{"b":2}', source: 'auto' }),
    ]);
    expect(validateDraft(autoDupes, []).variants).toEqual({});
  });

  it('more than 16 variants on one model is the model row problem', () => {
    const rows = Array.from({ length: 17 }, (_, i) => variant({ key: `v${i}`, id: `e${i}` }));
    const draft = withVariants(rows);
    const p = validateDraft(draft, []);
    expect(p.models[draft.models[0].key]).toBe(
      `Model "${SAVED.models[0].id}" has 17 variants, at most 16 are allowed.`,
    );
    expect(hasProblems(p)).toBe(true);
    const sixteen = withVariants(rows.slice(0, 16));
    expect(validateDraft(sixteen, []).models).toEqual({});
  });

  it('problems are keyed by variant row key, so each row shows its own', () => {
    const p = validateDraft(
      withVariants([variant({ key: 'v1', body: 'nope' }), variant({ key: 'v2' })]),
      [],
    );
    expect(p.variants.v1).toBe('Variant body must be a JSON object.');
    expect(p.variants.v2).toBeUndefined();
  });
});

describe('hostOf', () => {
  it('returns the host with its port, and null for anything without one', () => {
    expect(hostOf('https://api.acme.test/v1/chat/completions')).toBe('api.acme.test');
    expect(hostOf('http://localhost:8080/v1')).toBe('localhost:8080');
    expect(hostOf('  https://API.Acme.test/x  ')).toBe('api.acme.test');
    expect(hostOf('')).toBeNull();
    expect(hostOf('   ')).toBeNull();
    expect(hostOf(null)).toBeNull();
    expect(hostOf('not a url')).toBeNull();
    expect(hostOf('mailto:someone')).toBeNull();
  });
});

describe('hostChangeNotice', () => {
  const MSG = (host: string) =>
    `The saved API key and secret headers will be sent to ${host}. Re-enter them if that host is not the one you trust.`;

  it('names the new host when the chat URL changes host, for a saved provider with a stored key', () => {
    const d = saved();
    d.chat_url = 'https://evil.test/v1/chat/completions';
    expect(hostChangeNotice(saved(), d, true)).toBe(MSG('evil.test'));
  });

  it('a path-only edit does not warn', () => {
    const d = saved();
    d.chat_url = 'https://api.acme.test/v2/chat/completions';
    expect(hostChangeNotice(saved(), d, true)).toBeNull();
  });

  it('a port change is a host change', () => {
    const d = saved();
    d.chat_url = 'https://api.acme.test:8443/v1/chat/completions';
    expect(hostChangeNotice(saved(), d, true)).toBe(MSG('api.acme.test:8443'));
  });

  it('a model list URL on another host warns, and a changed chat URL is not repeated', () => {
    const d = saved();
    d.models_url = 'https://models.other.test/v1/models';
    expect(hostChangeNotice(saved(), d, true)).toBe(MSG('models.other.test'));
    const both = { ...saved(), chat_url: 'https://evil.test/c', models_url: 'https://evil.test/m' };
    expect(hostChangeNotice(saved(), both, true)).toBe(MSG('evil.test'));
  });

  it('a chat URL change moves the derived model list host too, without a second name', () => {
    const d = { ...saved(), models_url: '', chat_url: 'https://evil.test/v1/chat/completions' };
    const base = { ...saved(), models_url: '' };
    expect(hostChangeNotice(base, d, true)).toBe(MSG('evil.test'));
  });

  it('no notice without a stored key or secret header, for a new provider, or with no saved baseline', () => {
    const d = saved();
    d.chat_url = 'https://evil.test/v1/chat/completions';
    expect(hostChangeNotice(saved(), d, false)).toBeNull();
    expect(hostChangeNotice(null, d, true)).toBeNull();
    expect(hostChangeNotice(saved(), { ...d, isNew: true }, true)).toBeNull();
  });

  it('an invalid edited URL gives no notice (validation shows it instead)', () => {
    const d = saved();
    d.chat_url = 'not a url';
    expect(hostChangeNotice(saved(), d, true)).toBeNull();
  });
});

describe('sampling parameters', () => {
  /** The saved provider's draft with the first model's sampling inputs set to the given text. */
  function draftWithSampling(sampling: Partial<SamplingDraft>): ProviderDraft {
    const d = saved();
    return { ...d, models: [{ ...d.models[0], sampling: { ...emptySampling(), ...sampling } }, d.models[1]] };
  }

  it('a model without parameters is read as blank inputs and writes no sampling key', () => {
    const d = saved();
    expect(d.models[0].sampling).toEqual(emptySampling());
    const input = buildSaveInput(d);
    expect(input.provider.models[0]).not.toHaveProperty('sampling');
    expect(JSON.stringify(input)).not.toContain('sampling');
  });

  it('saved parameters are read as text, and the unset ones stay blank', () => {
    const provider: Provider = {
      ...SAVED,
      models: [{ ...SAVED.models[0], sampling: { temperature: 0.7, top_k: 40 } }, SAVED.models[1]],
    };
    const d = draftFromProvider(provider, PRESENT);
    expect(d.models[0].sampling).toEqual({ ...emptySampling(), temperature: '0.7', top_k: '40' });
  });

  it('a saved parameter survives a load and a save unchanged', () => {
    const sampling = { temperature: 0.7, top_p: 0.9, top_k: 0, frequency_penalty: -0.5, presence_penalty: 2, seed: 9007199254740991 };
    const provider: Provider = { ...SAVED, models: [{ ...SAVED.models[0], sampling }, SAVED.models[1]] };
    expect(buildSaveInput(draftFromProvider(provider, PRESENT)).provider.models[0].sampling).toEqual(sampling);
  });

  it('a save sends only the set parameters, as numbers, and zero counts as set', () => {
    const input = buildSaveInput(draftWithSampling({ temperature: ' 0.7 ', seed: '42', top_k: '0' }));
    expect(input.provider.models[0].sampling).toEqual({ temperature: 0.7, top_k: 0, seed: 42 });
    expect(input.provider.models[1]).not.toHaveProperty('sampling');
  });

  it('a parameter typed into a model makes the provider dirty', () => {
    expect(isDirty(draftWithSampling({ temperature: '0.5' }), saved())).toBe(true);
  });

  it('the range edges are valid', () => {
    const edges = draftWithSampling({
      temperature: '0',
      top_p: '1',
      top_k: '0',
      frequency_penalty: '-2',
      presence_penalty: '2',
      seed: '9007199254740991',
    });
    expect(validateDraft(edges, []).models).toEqual({});
    expect(validateDraft(draftWithSampling({ temperature: '2', top_p: '0', seed: '-9007199254740991' }), []).models).toEqual({});
  });

  it('a value out of range or not a number is refused, and the message names the parameter', () => {
    const cases: [Partial<SamplingDraft>, string][] = [
      [{ temperature: '2.5' }, 'Temperature must be a number from 0 to 2.'],
      [{ temperature: 'hot' }, 'Temperature must be a number.'],
      [{ temperature: '1e3' }, 'Temperature must be a number.'],
      [{ temperature: 'Infinity' }, 'Temperature must be a number.'],
      [{ top_p: '1.01' }, 'Top P must be a number from 0 to 1.'],
      [{ frequency_penalty: '-3' }, 'Frequency penalty must be a number from -2 to 2.'],
      [{ presence_penalty: '2.1' }, 'Presence penalty must be a number from -2 to 2.'],
      [{ top_k: '1.5' }, 'Top K must be a whole number.'],
      [{ top_k: '-1' }, 'Top K must be a whole number from 0 to 9007199254740991.'],
      [{ seed: '9007199254740993' }, 'Seed must be a whole number from -9007199254740991 to 9007199254740991.'],
    ];
    for (const [sampling, message] of cases) {
      const draft = draftWithSampling(sampling);
      const problems = validateDraft(draft, []);
      expect(problems.models[draft.models[0].key], JSON.stringify(sampling)).toBe(message);
      expect(hasProblems(problems), JSON.stringify(sampling)).toBe(true);
    }
  });
});
