Fill each field with concrete, verified facts. Use `None` only when true, and `Not assessed` when something was not checked. Replace empty table rows with findings or `None` as directed. Update after every review round so the description matches the final diff. `main` accepts only PRs with required CI green and all review threads resolved.

## Summary

- **Outcome and why:**
- **Issue:** Fixes / Refs / None
- **Changes:** <!-- Group user-visible changes, architecture, settings/tools/context and migrations. Name the files or mechanisms. -->
- **Out of scope:** <!-- Adjacent work deliberately left out, and where it could go later. -->

## Dependencies

<!-- List additions, removals, upgrades and downgrades, including relevant transitive or lockfile-only changes. If none, replace the table with `None`. -->

| Dependency | Change (old → new version) | Why |
| --- | --- | --- |
| | | |

## Dependency vulnerabilities

<!-- Record reported critical, high and medium dependency vulnerabilities, even when a fix is outside this PR. Use an advisory link or ID. Do not claim `None` if vulnerabilities were not assessed. -->

- **Assessment:** <!-- Sources/tools checked, date, and scope; or `Not assessed` with why. -->
- **Findings:** <!-- If assessed and no matching findings, replace the table with `None`. If not assessed, replace it with `Not assessed`. -->

| Severity | Dependency and affected version | Advisory | Status | Next action |
| --- | --- | --- | --- | --- |
| | | | | |

## Verification

- **Automated:** <!-- List each exact local command with its real result, including counts where useful. -->
- **CI:** <!-- frontend/backend × macOS/Windows/Ubuntu, linux-docker: pending / green / failed (name the check). -->
- **Manual checks done:**
- **Manual checks still needed:** <!-- Call out platform UI, WebKit/WKWebView vs Chromium, window sizes, hooks/focus/scroll/layout that vitest cannot cover. -->
- **Not verified / skipped and why:**

## CI and required checks

<!-- This section covers workflow and ruleset impact, not the test summary above. Required contexts are exact workflow/job `name:` values. Release-only jobs (`version`/`build`/`release`) skip PRs and must not be required PR checks. -->

- [ ] **No workflow/check changes:** <!-- Explain why triggers, job names and gating are unaffected. -->
- [ ] **New workflow:** <!-- File/name, purpose, when it runs (PR / push to `main` / schedule / manual), and whether it gates PRs. If it gates PRs, give exact check names and who updates/verifies the `main` ruleset; otherwise explain why no ruleset change is needed. -->
- [ ] **Existing workflow changed:** <!-- File, changes and check names added/renamed/removed (old → new), with reasons. Does the `main` ruleset need updating? If so, give exact old → new contexts and who applies/verifies; otherwise explain why not. -->
- **Release jobs affected:** <!-- How, or why not. -->
- **Ruleset/check-name verification:** <!-- API/GitHub settings verification after any required change, or why not needed. -->

### CI skip allowlist

<!-- `ci/ci-skip-paths.txt` lists exact paths or directory prefixes ending in `/`. New/unlisted paths run full CI. Policy, selector and workflow changes always run full CI. -->

- **Allowlist change:** <!-- Added/removed paths, or None. -->
- **Why safe:** <!-- Why each added path cannot affect the app, builds, tests, CI or releases; or Not applicable. -->
- **Expected CI scope and verification:** <!-- Documentation-only and mixed changes; test commands/results, or Not applicable. -->

## Product, docs and release assets

- **Built-in skill:** <!-- Update `src-tauri/src/core/skills/builtin/*.md` and/or the `state.rs` allowlist for relevant UI labels, settings, shortcuts, tabs/chats, tools, approval/context behavior, limitations or agent-visible state. Name files, or explain why not needed. `src/lib/builtinSkill.test.ts` guards curly-quoted labels. -->
- **README:** <!-- What changed, or why no update is needed. -->
- **Screenshot:** <!-- Refresh `assets/screenshot.png` when the main UI changes; otherwise explain why not. -->
- **Mock mode:** <!-- Required for any new feature or fix that touches the UI at all: update scripts/mock (scenarios, provider, README catalog, tests) and say what changed. If there are no mock updates, give a strong justification why the UI change cannot be exercised by mock mode or needs no scripted coverage. -->
- **Notes / verification:**

## Versioning

Pick one and justify it. Versions stay 0.x unless intentionally leaving 0.x. `package.json` is the source; `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, and README's `Current version` must match. A bump merged to `main` triggers CI release; an existing `v<version>` tag skips it.

- [ ] **None:** carried by release ... because:
- [ ] **Patch** (`0.1.x`):
- [ ] **Minor** (`0.x.0`):
- [ ] **Major** (`1.0.0`):

- **If bumping, what else ships:** <!-- Unreleased commits since the last tag. -->
- [ ] Version files and README `Current version` match

## Code consistency and risks

- **Existing patterns/helpers followed:** <!-- Name the nearest examples and relevant `AGENTS.md` invariants. -->
- **Tests:** <!-- Tests next to changed logic; pure logic in `src/lib/` with colocated `*.test.ts`; components thin. Explain if not applicable. -->
- **Cross-platform impact:** <!-- macOS/Windows, WebKit/Chromium, Linux CI. -->
- **Existing assertions changed:** <!-- Which and why, or None. -->
- **Checks loosened to get green:** <!-- Which and why, or None. -->
- **Deliberate deviations:** <!-- From surrounding patterns, and why; or None. -->
- **Caveats / limitations:** <!-- Include migration/rollback and security/privacy: secrets, permissions and file scope when relevant. -->
- **Follow-ups:**
- **Assumptions / open questions:** <!-- Write None if none. -->

## Reviewer checklist

- [ ] Description matches the final diff: no stale claims, placeholders or unresolved assumptions
- [ ] Dependency changes and reported vulnerabilities documented, with next actions
- [ ] Built-in skill, docs/screenshot and version decisions justified
- [ ] Mock mode updated for UI-affecting changes (or a strong justification given)
- [ ] Test evidence is real; manual and unverified/skipped items are explicit
- [ ] Required CI checks green and all review threads resolved
