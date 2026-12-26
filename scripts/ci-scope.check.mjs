import assert from 'node:assert/strict';
import { test } from 'node:test';
import { maySkip, needsChecks, parsePolicy, splitDiff } from './ci-scope.mjs';

const base = 'a'.repeat(40);
const head = 'b'.repeat(40);
const policy = '.github/pull_request_template.md\nREADME.md\ndocs/\n';

function fixture({ event = 'pull_request', paths = ['README.md'], parent = base, tag = true, failDiff = false } = {}) {
  const calls = [];
  const env = { GITHUB_EVENT_NAME: event, CI_BASE_SHA: base, CI_BEFORE_SHA: base, GITHUB_SHA: head };
  const runGit = (...args) => {
    calls.push(args);
    if (args[0] === 'rev-parse') return `${parent}\n`;
    if (args[0] === 'diff') {
      if (failDiff) throw new Error('git failed');
      return paths.map((path) => `${path}\0`).join('');
    }
    if (args[0] === 'ls-remote' && tag) return 'tag';
    throw new Error('git failed');
  };
  const readFile = (path) => path === 'package.json' ? '{"version":"0.1.4"}' : policy;
  return { env, io: { runGit, readFile }, calls };
}

test('only explicitly listed files and directories can skip', () => {
  const list = parsePolicy(`# comments\n${policy}`);
  assert.equal(maySkip(['README.md', 'docs/a.md'], list), true);
  assert.equal(maySkip(['README.md', 'src/main.tsx'], list), false);
  assert.equal(maySkip(['docs-other/a.md'], list), false);
  assert.equal(maySkip([], list), false);
  assert.equal(maySkip(['README.md'], []), false);
});

test('policy, selector, tests and workflows always run checks even if listed', () => {
  const list = ['ci/', 'scripts/', '.github/'];
  for (const path of ['ci/ci-skip-paths.txt', 'scripts/ci-scope.mjs', 'scripts/ci-scope.check.mjs', '.github/workflows/ci.yml']) {
    assert.equal(maySkip([path], list), false, path);
  }
});

test('invalid policy and malformed or unusual diff output fail safely', () => {
  for (const value of ['../README.md', '/README.md', 'docs/*', 'docs//file', 'docs\\file']) {
    assert.throws(() => parsePolicy(value));
  }
  assert.throws(() => splitDiff('README.md'));
  assert.deepEqual(splitDiff('README.md\0file\nname.md\0'), ['README.md', 'file\nname.md']);
  assert.equal(maySkip(['docs/\ufffd.md'], ['docs/']), false);
});

test('PRs compare the base to the merge commit and disable rename detection', () => {
  const f = fixture();
  assert.equal(needsChecks(f.env, f.io), false);
  assert.deepEqual(f.calls[1], ['diff', '--no-renames', '--name-only', '-z', base, head, '--']);
  const mixed = fixture({ paths: ['README.md', 'src/main.tsx'] });
  assert.equal(needsChecks(mixed.env, mixed.io), true);
});

test('pushes skip only when the current version has an existing tag', () => {
  const tagged = fixture({ event: 'push' });
  assert.equal(needsChecks(tagged.env, tagged.io), false);
  assert.deepEqual(tagged.calls.at(-1), ['ls-remote', '--exit-code', '--tags', 'origin', 'refs/tags/v0.1.4']);
  const untagged = fixture({ event: 'push', tag: false });
  assert.equal(needsChecks(untagged.env, untagged.io), true);
});

test('missing or mismatched inputs and errors run full checks', () => {
  for (const f of [fixture({ parent: 'c'.repeat(40) }), fixture({ failDiff: true }), fixture({ event: 'other' })]) {
    assert.equal(needsChecks(f.env, f.io), true);
  }
  const missing = fixture();
  delete missing.env.GITHUB_SHA;
  assert.equal(needsChecks(missing.env, missing.io), true);
});
