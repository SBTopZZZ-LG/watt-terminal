// Choose whether CI may skip the expensive checks. Any uncertainty runs them.
import { execFileSync } from 'node:child_process';
import { appendFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const POLICY = 'ci/ci-skip-paths.txt';
const SHA = /^(?!0+$)[a-f\d]{40,64}$/i;

export function parsePolicy(text) {
  const entries = text.split(/\r?\n/).map((line) => line.trim()).filter((line) => line && !line.startsWith('#'));
  if (entries.some((entry) => entry.startsWith('/') || /[\\*?\[\]]/.test(entry)
      || entry.split('/').some((part, index, parts) => part === '.' || part === '..' || (part === '' && index !== parts.length - 1)))) {
    throw new Error('Invalid CI skip policy entry');
  }
  return entries;
}

export function maySkip(paths, policy) {
  if (paths.length === 0 || policy.length === 0) return false;
  return paths.every((path) => {
    // Changes to the selector or the CI workflow must never exempt themselves.
    if (path.includes('\ufffd') || path === POLICY || path.startsWith('.github/workflows/')
        || /^scripts\/ci-scope(?:\.check)?\.mjs$/.test(path)) return false;
    return policy.some((entry) => entry.endsWith('/') ? path.startsWith(entry) : path === entry);
  });
}

export function splitDiff(output) {
  if (!output) return [];
  if (!output.endsWith('\0')) throw new Error('Invalid git diff output');
  return output.slice(0, -1).split('\0');
}

function git(...args) {
  return execFileSync('git', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
}

export function needsChecks(env, { runGit, readFile }) {
  let runChecks = true;
  try {
    const event = env.GITHUB_EVENT_NAME;
    const base = event === 'pull_request' ? env.CI_BASE_SHA : env.CI_BEFORE_SHA;
    const head = env.GITHUB_SHA;
    if (!['pull_request', 'push'].includes(event) || !SHA.test(base ?? '') || !SHA.test(head ?? '')) {
      throw new Error('Missing or invalid comparison');
    }
    // A PR checkout is GitHub's merge commit. A stale/mismatched base must not skip checks.
    if (event === 'pull_request' && runGit('rev-parse', `${head}^1`).trim() !== base) {
      throw new Error('PR merge base does not match the event');
    }
    const paths = splitDiff(runGit('diff', '--no-renames', '--name-only', '-z', base, head, '--'));
    const policy = parsePolicy(readFile(POLICY));
    if (maySkip(paths, policy)) {
      if (event === 'push') {
        // An untagged version must still pass the full suite before the release job can ship it.
        const version = JSON.parse(readFile('package.json')).version;
        if (typeof version !== 'string' || !/^\d+\.\d+\.\d+$/.test(version)) throw new Error('Invalid version');
        runGit('ls-remote', '--exit-code', '--tags', 'origin', `refs/tags/v${version}`);
      }
      runChecks = false;
    }
  } catch {
    return true;
  }
  return runChecks;
}

function main() {
  const runChecks = needsChecks(process.env, { runGit: git, readFile: (path) => readFileSync(path, 'utf8') });
  console.log(runChecks ? 'Running full CI checks.' : 'Only allowlisted files changed; skipping the test and build steps.');
  appendFileSync(process.env.GITHUB_OUTPUT, `run_checks=${runChecks}\n`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
