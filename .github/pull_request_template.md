Fill every section with concrete facts. Use `None` only when it is true. Update this description after every review round so it matches the final diff; `main` accepts only PRs with required CI green and all review threads resolved. No placeholders, assumptions, or unverified claims.

## What it brings

<!-- Outcome, problem solved, why now. Link the issue if any: Fixes #… / Refs #… or None. -->

## What it changes

<!-- Group by area: user-visible changes, architecture, settings/tools/context, migrations. Name the files/mechanisms that changed. -->
-

## Out of scope / deliberately not changed

<!-- Adjacent work intentionally left out, and where it could go later. None only if truly nothing adjacent was considered. -->

-

## Verification

### Automated retests

<!-- Exact commands run locally and their real results (pass/fail, counts). Then the CI summary once it has run; never claim a check passed without seeing it. -->

-
- CI: <!-- e.g. frontend/backend × macOS/Windows/Ubuntu, linux-docker — pending / green / failed (name the check) -->

### Manual checks

<!-- What was manually checked in the running app, vs what still needs a reviewer/user manual check. Call out platform UI, WebKit/WKWebView vs Chromium, window sizes, hooks/focus/scroll/layout that vitest cannot cover. -->

Done:
-

Still needs reviewer/user manual check:
-

### Not verified / skipped

<!-- Explicit list, or None. Say why each was skipped. -->

-

## CI and required checks

<!-- CI impact on workflows, checks, and the `main` ruleset (`Protect main: PR + CI`) only — not the Verification summary above. Required contexts are the exact workflow/job `name:` values. Release-only jobs (`version`/`build`/`release`) skip on PRs and must not be added as required PR checks. Renaming/removing a required check without updating the ruleset can block merges or weaken the gate. -->

- [ ] No workflow/check changes — why workflows, triggers, job names and gating logic are unaffected:
- [ ] New workflow added — file/name; what it does and when it runs (PR / push to `main` / schedule / manual); PR-gating check? If yes: exact check name(s), and who updates/verifies the `main` ruleset. If no: why no ruleset change is needed (e.g. release-only/scheduled/informational):
- [ ] Existing workflow changed — which file and what changed; check names added/renamed/removed (old → new) and why; `main` ruleset update needed? If yes: exact old → new contexts, and who applies/verifies. If no: why not:
- Release jobs (`version` / `build` / `release`) affected: how, or why not:
- Ruleset/check-name verification performed (API/GitHub settings) after any required change:

## Watt built-in skills

Any change to UI labels, settings, shortcuts, tabs/chats behaviour, tools, approval/context behaviour, limitations, or agent-visible state may need `src-tauri/src/core/skills/builtin/*.md` and the `state.rs` allowlist updated; `src/lib/builtinSkill.test.ts` guards curly-quoted labels against `src/`. If not needed, state why the change is irrelevant to the agent's cheatsheet/state.

- [ ] Built-in skill updated (`builtin/*.md` and/or `state.rs` allowlist) — files:
- [ ] Not needed — why:

Notes/verification:

## Docs and release assets

- [ ] `README.md` updated (behaviour, setup, or usage changed) — what:
- [ ] Not needed — why:
- [ ] `assets/screenshot.png` refreshed (main UI changed)
- [ ] Screenshot not refreshed — why:

Notes:

## Versioning

Pick one; justify it. Versions currently stay 0.x (no v1 yet), so pick patch/minor unless intentionally leaving 0.x. `package.json` is the source; `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, and README's `Current version` must match it. Merging a bump to `main` triggers the CI release; an existing `v<version>` tag skips it.

- [ ] None — carried by release ... because:
- [ ] Patch (`0.1.x`) — justification:
- [ ] Minor (`0.x.0`) — justification:
- [ ] Major (`1.0.0`) — justification:

If bumping, what else ships (unreleased commits since the last tag):

- [ ] Version files and README `Current version` match

## Code consistency

<!-- Name the nearest existing examples you followed. -->

- [ ] Follows surrounding patterns/helpers and `AGENTS.md` invariants — nearest examples:
- [ ] Tests next to changed logic (pure logic in `src/lib/` with colocated `*.test.ts`; components thin)
- [ ] Cross-platform impact considered (macOS/Windows, WebKit/Chromium, Linux CI):
- [ ] Existing assertions changed only for intended behaviour — which/why, or None:
- [ ] No new dependency, and no check loosened to get green (or why, if either happened):
- [ ] Deliberate deviations from surrounding patterns — list them and why, or None:

## Caveats and follow-ups

<!-- Known limitations, migration/rollback, security/privacy (secrets, permissions, file scope), deferred work. -->

- Caveats/limitations:
- Follow-ups:
- Assumptions/open questions (write `None` if none):

## Reviewer checklist

- [ ] Description matches the final diff: no stale claims, placeholders, or unresolved assumptions
- [ ] Built-in skill, docs/screenshot, and version decisions justified above
- [ ] Test evidence is real; manual and unverified/skipped items are explicit
- [ ] Required CI checks green and all review threads resolved
