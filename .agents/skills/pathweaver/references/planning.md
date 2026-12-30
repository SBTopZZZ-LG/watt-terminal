# Planning and replay

Use Python 3.10+ with the standard library. Run from the project artifact directory. Resolve the installed PathWeaver skill directory using your environment; in PowerShell, set `$pw` to its `scripts/pathweaver.py` (the placeholder below is not a literal path).

```powershell
$pw = "<installed-pathweaver-skill>/scripts/pathweaver.py"
python -B $pw init "Tool registry" --out model.json
# Fill in the empty fixture and actions using model.md before validation.
python -B $pw validate model.json
python -B $pw generate model.json --config options.json --seed 42069 --out batch.json
python -B $pw check model.json actions.json --config options.json --out checked.json
```

`init` creates an intentionally incomplete template. Skip it for an existing model. Inputs and outputs are separate. Omit `--out` for stdout. Output paths must be new files in existing directories. Validation errors produce a nonzero exit. Inspect warnings even when the command succeeds.

`actions.json` contains an array of top-level IDs in order, for example `["provision", "invoke", "disable", "remove"]` for the fictional model. `check` validates one exact sequence without sampling or requiring novelty. Keep its output as a one-path batch. To replay, retain the original model, engine files, Python version, parameters, and input ledger snapshot. A seed alone cannot reproduce a batch after coverage changes.

## Options

Supply any subset in a JSON object. This example targets the fictional model. It opts into assumed actions and deliberate rejections. Omit those opt-ins for ordinary planning.

```json
{
  "scope": ["registry", "chat"],
  "seed": 42069,
  "path_count": 4,
  "min_depth": 3,
  "max_depth": 8,
  "strategy": "interaction_focused",
  "allow_low_confidence": true,
  "include_negative_testing": true,
  "restore_initial_state": true
}
```

| Option | Default | Meaning |
| --- | --- | --- |
| `seed` | 42069 | Integer. CLI `--seed` overrides JSON. |
| `scope` | `[]` | All scopes. Otherwise exact names and dotted descendants. Include setup and teardown scopes as well as the tested feature. |
| `path_count` | 5 | Upper bound, 1–200. |
| `min_depth`, `max_depth` | 1, 10 | Inclusive expanded primitive count, 1–100. Never split a composite. |
| `attempts_per_path` | 40 | Sample 1–500 walks per requested path. |
| `strategy` | `coverage_weighted_random` | See scoring below. |
| `allow_composite_actions`, `allow_nested_composites` | true, true | Disable all flows or disallow flows inside flows. |
| `avoid_redundancy` | true | Require at least one new coverage token. Exact top-level duplicates within a batch are always excluded. |
| `avoid_known_failures` | false | When true, skip exact failed/blocked prefixes recorded with a `failed_step`; does not mark them covered. A later complete pass of that prefix clears the avoidance. |
| `require_stable_end_state` | true | If disabled, treat `stable: false` as an unfinished exploration requiring recovery. |
| `restore_initial_state` | false | Require equality with the complete fixture at exit. External effects may remain. |
| `include_negative_testing` | false | Permit declared negative actions. |
| `allow_low_confidence` | false | Allow assumed or unverified contracts, including model and invariant metadata. |
| `max_risk` | `medium` | `low`, `medium`, or `high`. Applies to planning only. |

## How paths are selected

At each choice, the planner simulates each candidate on its own branch. It discards blocked branches, including any invalid nested step. It polls no UI. The starting state must be stable. Modeled invariants always apply. Stable prefixes within depth bounds can compete with longer candidates.

- `random` samples eligible actions uniformly. `weighted_random` uses top-level action weights. Both choose among qualifying sampled prefixes at random.
- `coverage_weighted_random` rewards new behaviors, reduces repeated choices, and discounts inferred top-level actions. `interaction_focused` boosts cross-scope dependencies. `boundary_focused` boosts marked edges and repetitions. `hybrid` boosts both.
- Coverage strategies rank candidates by weighted new coverage divided by `1 + 0.15 × primitive depth`, minus the fraction of already covered tokens. This is a heuristic. It can miss a rare route. Use `check` for mandatory flows.

Transition identity includes the primitive ID and pre-state of its preconditions, compound guard keys, declared state reads and assignments. Each path's `state_links` traces cross-scope matches to the latest effective writer. Each entry gives `source`, `target`, one-based `source_step` and `target_step`, `key`, `value`, `kind` and `basis`. A composite source uses its exit step and exports only net changes.

- **Ordering** — `close_help → create_chat` via `surface = "main"` only satisfies a precondition. Such links carry no interaction credit or novelty bonus. A compound guard-only link has `basis: "guard"`.
- **Dependency** — `enable → invoke` via `tool.enabled = true` consumes an explicit `effects.reads` key. A read takes precedence over a guard on the same key. Each distinct source/target pair earns one `interaction:` token even when several keys match. Verify the predicted dependency independently.

Broad `influences` scopes remain hints. They cannot identify which state key was consumed. Older batches with no `state_links` used more permissive scoring. Use `check` to review those sequences under the current rules. Historical ledger snapshots retain their original credits.

## Read the batch

- `model_sha256` pins the complete model. `ledger_sha256` identifies the input history for generation. `parameters` holds effective settings.
- Each `path_id` identifies the model, settings and top-level `actions`. `steps` carries expanded primitives, nesting, and predicted before/after states. Look up each ID in the matching model for its contract.
- `composites` lists completed boundaries in exit order, with one-based inclusive step ranges and net state changes. `cleanup_hints` maps actions to possible recovery steps.
- `predicted_coverage` is the full prediction. `new_coverage` and `redundancy` compare it to successful history **and earlier selections in this batch**. Planning never writes a ledger. With `avoid_known_failures`, exact primitive/action-parent/state prefixes from recorded failures are excluded; different contexts remain eligible. This is opt-in and may prevent exploring paths beyond the known failure. Older ledgers without recorded prefixes are not inferred.
- If `generated < requested`, the CLI prints a warning to stderr even with `--out`. The same diagnostic appears in `shortfall` and first in `warnings`. Partial batches remain valid JSON and exit successfully. Rejection counts and `frequent_blocks` describe the final unsuccessful search only. Multiple prefixes can come from one attempt. A sampling shortfall cannot prove exhaustion. Review scope, recovery depth and novelty requirements or increase the sampling budget.
