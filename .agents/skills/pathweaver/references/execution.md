# Execution handoff and feedback

Planning is offline. The scripts do not drive a browser, desktop, terminal or MCP server. Use an authorized driver or existing execution evidence. Preserve the batch, model and evidence together. Do not infer a pass from the simulated state.

## Driver contract

1. Confirm the application build, fixture ownership, permissions and isolation. Map primitive IDs to driver operations and separate observers. Verify the full initial state and active invariants before any action. If setup is needed, establish the fixture separately and check again.
2. Use one-based `steps`. On entry to each composite, check its guard from outermost to innermost. Compare the observed state with the step's `before` and verify its preconditions. Stop on a mismatch.
3. Dispatch the primitive once. Record dispatch success separately from the application outcome. For a negative action, require the specific rejection, preservation of protected state, and absence of forbidden side effects.
4. Poll independent signals until the expected condition holds or an explicit deadline expires. Choose the deadline from the feature's timing contract. Do not reissue mutations during polling. Record transient states, elapsed time, and UI/backend disagreement. Enforce safety invariants throughout. Model a legitimate intermediate state if needed.
5. Compare `after` to observations, including keys predicted unchanged. Verify postconditions, `observe`, relevant effects, and applicable invariants. At each composite exit verify its own assertions, innermost first. Check final stability and restoration separately. A dispatch receipt alone is insufficient.
6. On divergence, stop and retain redacted evidence. Classify the first failure. Reconcile the actual state before considering cleanup. Use `cleanup_hints` only for owned fixtures whose guards and permissions still hold. Skip already satisfied recovery and avoid duplicates. Report recovery independently even if the test passed. Block reuse of a dirty fixture until reset is verified.

## Record one execution

Supply one JSON object. Illustrative failed-run format follows. Replace placeholders with actual IDs and evidence. Keep screenshots, logs and observations in a separate redacted evidence file. Feedback fields are persisted as supplied.

```json
{
  "run_id": "build-17-run-03",
  "path_id": "copy the actual path_id from the batch",
  "status": "failed",
  "failed_step": 3,
  "failure": "timeout",
  "expected": "One fixture response",
  "actual": "No response by the deadline",
  "evidence": "artifacts/run-03/observations.json",
  "cleanup": "passed"
}
```

- Required strings are unique `run_id`, matching `path_id`, `evidence`, `status` and `cleanup`. Status is `passed`, `failed` or `blocked`. Cleanup is `passed`, `failed`, `not_needed` or `not_run`. Include separate `cleanup_error` details when appropriate.
- Failed or blocked runs require `failure` from `execution`, `precondition`, `postcondition`, `unexpected_transition`, `invariant`, `timeout`, `crash`, `model_mismatch`, `ui` or `backend`. Optional `failed_step` is a one-based primitive index. Omit it for fixture failures. Omit both failure fields for a pass. A reported `failed_step` records the exact modeled action/parent/pre-state prefix for optional avoidance; omit it when the failing step is unknown.
- A pass attests that every required check succeeded, including the modeled endpoint. If evidence is missing, record a blocked run. A failure of **additional** teardown can coexist with passed assertions. Failure of a cleanup step **inside** the planned path fails the test.

Use `$pw` from [planning.md](planning.md). Write a fresh snapshot each time. Feed the latest snapshot to subsequent commands. Omit `--ledger` only when beginning a history.

```powershell
python -B $pw record model.json batch.json run-01.json --out ledger-01.json
python -B $pw record model.json batch.json run-02.json --ledger ledger-01.json --out ledger-02.json
python -B $pw coverage model.json --ledger ledger-02.json
python -B $pw generate model.json --ledger ledger-02.json --config options.json --out batch-02.json
```

`record` replays the submitted path against the model to recompute coverage. It trusts the executor's attestation and cannot verify external evidence. Only complete passed paths add coverage. Failed and blocked runs retain their reports without partial credit. `coverage` separately reports unresolved `attempted_failed_actions` and `known_failed_prefixes`; neither changes `covered`. Only new records with `failed_step` provide avoidable prefixes. With `avoid_known_failures: true`, generation skips an exact recorded prefix; a later complete passing path containing it resolves the avoidance. The default is false, so retries remain possible. `covered` includes all credited tokens. `uncovered` lists missing action, invariant and named behavior tokens. It does not enumerate every possible transition or interaction. Keep one writer per snapshot chain. A model change requires a fresh ledger. Retain earlier snapshots for replay.
