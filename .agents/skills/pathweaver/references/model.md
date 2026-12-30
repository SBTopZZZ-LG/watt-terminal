# Modeling contract

Use UTF-8 JSON. Refer to [example.model.json](example.model.json) for a complete fictional fixture. Choose identifiers like `chat.send` or `enable_server`. Each dot-separated segment starts with an ASCII letter or underscore, followed by letters, digits or underscores. Duplicate keys, unknown fields and unsupported expressions are rejected. Strings are literal values; guards use only the declarative operators below, never executable code.

## Define the fixture

| Field | Meaning |
| --- | --- |
| `name`, `version` | Nonempty strings. Change version when behavior changes. |
| `initial_state` | Complete, nonempty, flat map from state identifiers to strings, integers, booleans or null. Dots are part of keys. |
| `stable_states` | Nonempty array of nonempty partial maps. Any one must match the initial fixture and, by default, the final state. |
| `actions` | Nonempty object keyed by unique action ID. |
| `invariants` | Optional object keyed by ID. Each value has a nonempty `require` map and optional `when` map. |
| `description`, `confidence`, `evidence` | Optional metadata for the model and each invariant. Use concrete provenance such as a source path, a test name or a dated observation. |

Partial state maps use exact, type-sensitive equality on **every** listed key. An empty precondition map matches any state. Omitted keys stay unchanged. `null` is a value, not a wildcard. An optional action `guard` adds a condition to its `preconditions`; both must match. Use distinct actions for outcomes with different inputs or effects. Model each observable pending phase explicitly if another action can interrupt it.

A `guard` is a JSON expression with exactly one operator: `all` / `any` take nonempty arrays of expressions; `not` takes one expression; `eq` / `contains` take exactly two operands. An operand is `{"key": "state.key"}` or `{"value": <scalar>}`. `eq` is type-sensitive, including boolean versus integer. `contains` tests whether the left string contains the right string, case-sensitively (empty string matches); non-string state values do not match. All referenced keys must exist in `initial_state`. Evaluated guard keys contribute ordering links; all declared guard keys enter transition context. Boolean operators short-circuit, and only explicit `effects.reads` earn dependency credit. Guards apply equally to primitives and composites.

For a visible pending row with a title matching the search, for example:

```json
{
  "all": [
    {"eq": [{"key": "row.exists"}, {"value": true}]},
    {"any": [
      {"eq": [{"key": "ui.filter"}, {"value": "All"}]},
      {"all": [
        {"eq": [{"key": "ui.filter"}, {"value": "Pending"}]},
        {"eq": [{"key": "row.done"}, {"value": false}]}
      ]}
    ]},
    {"contains": [{"key": "row.title"}, {"key": "ui.search"}]},
    {"not": {"eq": [{"key": "ui.dialog"}, {"value": "open"}]}}
  ]
}
```

Place this object under the action's `guard`. Add a Completed branch if that view is supported. Use shared fixture conventions for modal availability and include only genuine blockers. After deletion, explicitly choose whether leftover fields retain their last values or change to a modeled sentinel; assertions must match actual observable behavior rather than inventing a reset.

```json
{
  "remote_requires_connection": {
    "when": {"shell.integration": "remote"},
    "require": {"ssh.connected": true},
    "confidence": "inferred",
    "evidence": "Illustrative contract for a hypothetical terminal"
  }
}
```

Choose state keys whose values change eligibility or assertions. Include a test-resource identity or ownership flag where cleanup matters. Represent absence explicitly. Require a known fixture or a separate approved setup before step one. Include e.g. `pending: false` in **every** stable alternative where pending work would invalidate completion. Use `restore_initial_state` for exact restoration of modeled values.

## Define each action

| Required field | Rule |
| --- | --- |
| `type` | `primitive` uses `set`, a partial state map. `composite` uses `steps`, an ordered nonempty array of action IDs. |
| `scope`, `description` | Feature identifier and a semantic operation a driver can implement. |
| `preconditions` | Partial state required at entry. Guard genuine UI availability, including for deliberately invalid inputs. |
| `postconditions` | Partial expected state on exit. If empty, provide `observe` assertions or `expected_error`. Assertions never change state. |
| `effects` | Object of string arrays, described below. Use `{}` for no declared effects. |
| `repeat_policy` | See repetition rules below. |
| `confidence` | `observed` for direct observations, `inferred` for indirect evidence, `assumed` for an explicit premise, `unverified` for unresolved behavior. |

Optional fields

- `guard` optionally adds the declarative expression above to the entry preconditions.
- `evidence` is a nonempty provenance string. Use the least certain confidence for a mixed contract or split it. Inferred behavior needs confirmation before reporting a product bug.
- `observe` lists independent checks in plain language, such as “status badge agrees with read-only registry.” The planner cannot evaluate these. `parameters` holds JSON input for the driver. Use fixture aliases instead of secrets or real account data.
- `risk` is `low`, `medium` (default), or `high`. `weight` is an integer from 1 to 10000, default 1. `coverage` lists behavior tags. `boundary: true` marks boundary coverage.
- `negative: true` and a nonempty `expected_error` go together. Model the rejected input with legal guards. Use `set: {}` for a rejection without modeled changes. Explicitly verify the rejected operation had no forbidden effect.
- `cleanup` lists recovery action IDs in suggested order. Include ordinary cleanup in the main path when needed for stability. Recovery hints require a fresh state and ownership check.

## Effects and composition

`writes` must equal the keys of `set` for a primitive or the union of direct children's writes for a composite, including temporary changes. Other effect lists are optional.

| List | Model it as |
| --- | --- |
| `reads` | State values the primitive consumes or checks as part of the behavior, plus optional resource labels. Only exact state keys earn dependency credit. Keep generic readiness gates in `preconditions` alone. |
| `creates`, `deletes` | Resource labels. Also model existence changes in `set`. |
| `influences` | Scopes potentially affected by a changed value. Scope hints alone earn no interaction credit. Declare the consumer's relevant `reads` and add an independent observation. |
| `emits` | Observable signals such as a registry refresh. |
| `irreversible` | Effects that cannot reliably be undone. These force high-risk filtering. |

A composite enters with its own guard. Children run in order against the updated state. Each child's risk, scope, confidence, repetition and outcome rules apply. The parent gets its own exit contract and coverage. A parent tag should name the behavior established by the combination. Require a specific entry state to assert restoration of that state.

In the example, `lifecycle` restores both keys. Its trace retains activity and child coverage. `provision` leaves effective writes for `invoke` to consume. `revoke_access` checks the integration before and after disablement, then removes the fixture. An emitted signal may outlive a flow even if all state keys return to their initial values. Represent any durable consequence as state if it should enable later actions.

## Repetition and validation

Counts include nested occurrences, within one path only.

- `never` permits one occurrence. `always` permits any count within the depth budget.
- `limited` requires a positive integer `limit`.
- `only_if_state_changes` compares the next entry with the previous **exit** of this ID. Set `repeat_keys` to relevant state keys so unrelated activity cannot re-enable repetition. Empty or omitted means all keys.
- `boundary_testing` permits the first occurrence normally and repeats only with `boundary_focused` or `hybrid`.

Validation rejects malformed contracts, unknown IDs and state keys, mismatched writes, primitive contradictions, invalid initial invariants, cycles, and composites longer than 100 primitive steps. Reachability diagnostics explore up to 256 states by default, ignoring selection filters and repeat limits. Pass `--reachability-limit N` (1–100000) to any model command to change the bound; larger values cost time and memory. Review warnings about impossible flows, inconsistent invariants, unstable starts, unreachable states and missing recovery. A capped search cannot establish exhaustiveness. Generation checks the actual constraints again at every step.
