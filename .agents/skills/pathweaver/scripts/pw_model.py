"""Validation and finite-state diagnostics for PathWeaver JSON models."""
import json
import re

_KEY = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*")
_CONFIDENCE = {"observed", "inferred", "assumed", "unverified"}
_REPEAT = {"always", "never", "limited", "only_if_state_changes", "boundary_testing"}
_EFFECTS = {"reads", "writes", "creates", "deletes", "influences", "emits", "irreversible"}


def matches(state, conditions):
    """Partial equality, with bool and int kept distinct."""
    return all(k in state and type(state[k]) is type(v) and state[k] == v
               for k, v in conditions.items())



def guard_keys(expr):
    """State keys referenced by a validated guard expression."""
    op, value = next(iter(expr.items()))
    if op in ("all", "any"):
        return set().union(*(guard_keys(child) for child in value))
    if op == "not":
        return guard_keys(value)
    return {operand["key"] for operand in value if "key" in operand}


def guard_matches(state, expr, observed=None):
    """Evaluate a validated guard, optionally collecting keys actually evaluated."""
    op, value = next(iter(expr.items()))
    if op == "all":
        return all(guard_matches(state, child, observed) for child in value)
    if op == "any":
        return any(guard_matches(state, child, observed) for child in value)
    if op == "not":
        return not guard_matches(state, value, observed)
    if observed is not None:
        observed.update(x["key"] for x in value if "key" in x)
    left, right = (state[x["key"]] if "key" in x else x["value"] for x in value)
    if op == "eq":
        return type(left) is type(right) and left == right
    return isinstance(left, str) and isinstance(right, str) and right in left


def _guard(expr, where, known, depth=0):
    _require(depth <= 32, f"{where}: guard exceeds maximum depth of 32")
    _require(isinstance(expr, dict) and len(expr) == 1, f"{where}: expected single guard operator")
    op, value = next(iter(expr.items()))
    _require(op in ("all", "any", "not", "eq", "contains"), f"{where}: unknown guard operator {op!r}")
    if op in ("all", "any"):
        _require(isinstance(value, list) and value, f"{where}.{op}: expected nonempty list")
        for child in value:
            _guard(child, where, known, depth + 1)
    elif op == "not":
        _guard(value, where, known, depth + 1)
    else:
        _require(isinstance(value, list) and len(value) == 2, f"{where}.{op}: expected two operands")
        for operand in value:
            _require(isinstance(operand, dict) and len(operand) == 1 and
                     next(iter(operand)) in ("key", "value"), f"{where}.{op}: invalid operand")
            if "key" in operand:
                _require(isinstance(operand["key"], str) and operand["key"] in known,
                         f"{where}.{op}: unknown state key {operand['key']!r}")
            else:
                _require(type(operand["value"]) in (str, int, bool) or operand["value"] is None,
                         f"{where}.{op}: expected scalar literal")
                if op == "contains":
                    _require(isinstance(operand["value"], str), f"{where}.contains: literal must be string")


def check_invariants(model, state):
    return sorted(i for i, inv in model.get("invariants", {}).items()
                  if matches(state, inv.get("when", {})) and not matches(state, inv["require"]))


def _require(ok, message):
    if not ok:
        raise ValueError(message)


def _fields(obj, required, optional, where):
    _require(isinstance(obj, dict), f"{where}: expected object")
    _require(not (required - obj.keys()), f"{where}: missing fields {sorted(required - obj.keys())}")
    _require(not (obj.keys() - required - optional),
             f"{where}: unknown fields {sorted(obj.keys() - required - optional)}")


def _string(value, where):
    _require(isinstance(value, str) and bool(value.strip()), f"{where}: expected nonempty string")


def _key(value, where):
    _require(isinstance(value, str) and _KEY.fullmatch(value), f"{where}: invalid identifier {value!r}")


def _strings(value, where):
    _require(isinstance(value, list), f"{where}: expected list")
    for item in value:
        _string(item, where)


def _state(value, where, known=None, nonempty=False):
    _require(isinstance(value, dict) and (value or not nonempty), f"{where}: expected state object")
    for key, val in value.items():
        _key(key, where)
        _require(type(val) in (str, int, bool) or val is None, f"{where}.{key}: expected scalar")
        if known is not None:
            _require(key in known, f"{where}: unknown state key {key}")


def _metadata(obj, where):
    for field in ("description", "evidence"):
        if field in obj:
            _string(obj[field], f"{where}.{field}")
    if "confidence" in obj:
        _require(isinstance(obj["confidence"], str) and obj["confidence"] in _CONFIDENCE,
                 f"{where}: invalid confidence")


def validate_model(model, reachability_limit=256):
    """Raise ValueError for malformed models. Return bounded diagnostic warnings."""
    _require(type(reachability_limit) is int and 1 <= reachability_limit <= 100000,
             "reachability_limit must be 1..100000")
    _fields(model, {"name", "version", "initial_state", "stable_states", "actions"},
            {"invariants", "description", "confidence", "evidence"}, "model")
    _string(model["name"], "name")
    _string(model["version"], "version")
    _metadata(model, "model")
    initial = model["initial_state"]
    _state(initial, "initial_state", nonempty=True)
    known = set(initial)
    stable = model["stable_states"]
    _require(isinstance(stable, list) and stable, "stable_states: expected nonempty list")
    for state in stable:
        _state(state, "stable_states", known, nonempty=True)
    invariants = model.get("invariants", {})
    _require(isinstance(invariants, dict), "invariants: expected object")
    for name, inv in invariants.items():
        _key(name, "invariant id")
        _fields(inv, {"require"}, {"when", "description", "confidence", "evidence"}, name)
        _metadata(inv, name)
        _state(inv.get("when", {}), f"{name}.when", known)
        _state(inv["require"], f"{name}.require", known, nonempty=True)
    _require(not check_invariants(model, initial), "initial_state violates invariants")
    actions = model["actions"]
    _require(isinstance(actions, dict) and actions, "actions: expected nonempty object")
    required = {"type", "scope", "description", "preconditions", "postconditions",
                "effects", "repeat_policy", "confidence"}
    optional = {"evidence", "coverage", "cleanup", "risk", "weight", "limit", "boundary",
                "negative", "expected_error", "observe", "parameters", "repeat_keys", "guard"}
    for name, action in actions.items():
        _key(name, "action id")
        _require(isinstance(action, dict), f"{name}: expected object")
        kind = action.get("type")
        _require(isinstance(kind, str) and kind in ("primitive", "composite"), f"{name}: invalid type")
        specific = "set" if kind == "primitive" else "steps"
        _fields(action, required | {specific}, optional, name)
        _metadata(action, name)
        _key(action["scope"], f"{name}.scope")
        for field in ("preconditions", "postconditions"):
            _state(action[field], f"{name}.{field}", known)
        if "guard" in action:
            _guard(action["guard"], f"{name}.guard", known)
        if kind == "primitive":
            _state(action["set"], f"{name}.set", known)
        else:
            _strings(action["steps"], f"{name}.steps")
            _require(action["steps"], f"{name}: empty steps")
        effects = action["effects"]
        _fields(effects, set(), _EFFECTS, f"{name}.effects")
        for field, values in effects.items():
            _strings(values, f"{name}.effects.{field}")
        _require(set(effects.get("writes", [])) <= known, f"{name}: unknown written keys")
        policy = action["repeat_policy"]
        _require(isinstance(policy, str) and policy in _REPEAT, f"{name}: invalid repeat_policy")
        if policy == "limited":
            _require(type(action.get("limit")) is int and action["limit"] > 0, f"{name}: invalid limit")
        else:
            _require("limit" not in action, f"{name}: limit only valid for limited policy")
        if "risk" in action:
            _require(isinstance(action["risk"], str) and action["risk"] in ("low", "medium", "high"),
                     f"{name}: invalid risk")
        if "weight" in action:
            _require(type(action["weight"]) is int and 0 < action["weight"] <= 10000,
                     f"{name}: invalid weight")
        for field in ("boundary", "negative"):
            if field in action:
                _require(type(action[field]) is bool, f"{name}.{field}: expected boolean")
        for field in ("coverage", "cleanup", "observe", "repeat_keys"):
            if field in action:
                _strings(action[field], f"{name}.{field}")
        if "expected_error" in action:
            _string(action["expected_error"], f"{name}.expected_error")
        _require(not action.get("negative") or action.get("expected_error"),
                 f"{name}: negative action needs expected_error")
        _require("expected_error" not in action or action.get("negative"),
                 f"{name}: expected_error requires negative=true")
        _require(action["postconditions"] or action.get("observe") or action.get("expected_error"),
                 f"{name}: missing observable outcome")
        _require(set(action.get("repeat_keys", [])) <= known, f"{name}: unknown repeat_keys")
        if "parameters" in action:
            _require(isinstance(action["parameters"], dict), f"{name}: parameters must be object")
            try:
                json.dumps(action["parameters"], allow_nan=False)
            except (TypeError, ValueError) as exc:
                raise ValueError(f"{name}: parameters must be JSON") from exc
    for name, action in actions.items():
        for ref in action.get("steps", []) + action.get("cleanup", []):
            _require(ref in actions, f"{name}: unknown action {ref}")
        writes = set(action["effects"].get("writes", []))
        expected = (set(action["set"]) if action["type"] == "primitive" else
                    set().union(*(set(actions[ref]["effects"].get("writes", [])) for ref in action["steps"])))
        _require(writes == expected, f"{name}: writes must equal set keys or child writes")
        if action["type"] == "primitive":
            combined = dict(action["preconditions"])
            combined.update(action["set"])
            for key, val in action["postconditions"].items():
                if key in combined:
                    _require(matches(combined, {key: val}), f"{name}: contradictory postcondition {key}")
    visiting, sizes = set(), {}

    def visit(name):
        _require(name not in visiting, f"composite cycle at {name}")
        if name in sizes:
            return sizes[name]
        visiting.add(name)
        children = actions[name].get("steps", [])
        sizes[name] = sum(visit(ref) for ref in children) if children else 1
        _require(sizes[name] <= 100, f"{name}: exceeds maximum expanded depth of 100")
        visiting.remove(name)
        return sizes[name]

    for name in actions:
        visit(name)
    warnings = []
    if not any(matches(initial, s) for s in stable):
        warnings.append("initial_state is not stable")
    for name, action in actions.items():
        effects = action["effects"]
        if set(effects.get("creates", [])) - set(effects.get("deletes", [])) and not action.get("cleanup"):
            warnings.append(f"{name}: creates resources without cleanup")
    # Explore up to the configured state limit. Ignore repetition policies for reachability.
    faults = set()

    def apply(name, state):
        action = actions[name]
        if not matches(state, action["preconditions"]) or ("guard" in action and not guard_matches(state, action["guard"])):
            return None
        result = dict(state)
        if action["type"] == "primitive":
            result.update(action["set"])
            if check_invariants(model, result):
                faults.add(f"{name}: transition violates invariant")
                return None
        else:
            for child in action["steps"]:
                result = apply(child, result)
                if result is None:
                    faults.add(f"{name}: child {child} cannot execute in a reachable context")
                    return None
        if not matches(result, action["postconditions"]):
            faults.add(f"{name}: postconditions conflict with reachable transition")
            return None
        return result

    queue = [dict(initial)]
    seen = {json.dumps(initial, sort_keys=True)}
    reached = set()
    explored = 0
    for state in queue:
        explored += 1
        for name in sorted(actions):
            result = apply(name, state)
            if result is None:
                continue
            reached.add(name)
            key = json.dumps(result, sort_keys=True)
            if key not in seen:
                if len(seen) >= reachability_limit:
                    warnings.append(f"reachability capped: explored {explored} states, discovered {len(seen)} (limit {reachability_limit}); unreachable diagnostics are incomplete")
                    return warnings + sorted(faults)
                seen.add(key)
                queue.append(result)
    warnings.extend(f"{name}: no reachable successful execution found" for name in sorted(actions.keys() - reached))
    for index, pattern in enumerate(stable):
        if not any(matches(state, pattern) for state in queue):
            warnings.append(f"stable_states[{index}]: unreachable from initial_state")
    return warnings + sorted(faults)
