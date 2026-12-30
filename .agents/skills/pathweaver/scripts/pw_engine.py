"""Pure planning and replay. A rejected branch cannot mutate its parent."""
from collections import Counter
from dataclasses import dataclass, field
import hashlib
import json
import random

from pw_model import matches, check_invariants, guard_matches, guard_keys


DEFAULTS = dict(seed=42069, path_count=5, min_depth=1, max_depth=10, scope=[],
                strategy="coverage_weighted_random", allow_composite_actions=True,
                allow_nested_composites=True, avoid_redundancy=True,
                require_stable_end_state=True, restore_initial_state=False, include_negative_testing=False,
                allow_low_confidence=False, max_risk="medium", attempts_per_path=40)
STRATEGIES = ("random", "weighted_random", "coverage_weighted_random",
              "interaction_focused", "boundary_focused", "hybrid")
RISKS = ("low", "medium", "high")


def canonical(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), allow_nan=False)


def digest(obj):
    return hashlib.sha256(canonical(obj).encode()).hexdigest()


def settings(options):
    optional = {"avoid_known_failures"}
    if not isinstance(options, dict) or options.keys() - DEFAULTS.keys() - optional:
        raise ValueError(f"expected options from {sorted(DEFAULTS.keys() | optional)}")
    cfg = DEFAULTS | options
    if "avoid_known_failures" in cfg and type(cfg["avoid_known_failures"]) is not bool:
        raise ValueError("wrong type for avoid_known_failures")
    for key, default in DEFAULTS.items():
        if type(cfg[key]) is not type(default):
            raise ValueError(f"wrong type for {key}")
    if not 1 <= cfg["min_depth"] <= cfg["max_depth"] <= 100:
        raise ValueError("require 1 <= min_depth <= max_depth <= 100")
    if not 1 <= cfg["path_count"] <= 200 or not 1 <= cfg["attempts_per_path"] <= 500:
        raise ValueError("path_count must be 1..200 and attempts_per_path 1..500")
    if cfg["strategy"] not in STRATEGIES or cfg["max_risk"] not in RISKS:
        raise ValueError("unknown strategy or max_risk")
    if not all(isinstance(x, str) and x.strip() for x in cfg["scope"]):
        raise ValueError("scope must contain nonempty strings")
    return cfg


def scoped(scope, root):
    return scope == root or scope.startswith(root + ".")


def stable(model, state):
    return any(matches(state, pattern) for pattern in model["stable_states"])


class Blocked(ValueError):
    """An ineligible action or a failed prediction."""


@dataclass
class Trace:
    state: dict
    actions: list = field(default_factory=list)
    steps: list = field(default_factory=list)
    boundaries: list = field(default_factory=list)
    counts: Counter = field(default_factory=Counter)
    last: dict = field(default_factory=dict)
    writers: dict = field(default_factory=dict)
    coverage: set = field(default_factory=set)
    state_links: list = field(default_factory=list)

    def branch(self):
        # States and trace entries are replaced, never edited in place.
        return Trace(self.state, self.actions.copy(), self.steps.copy(), self.boundaries.copy(),
                     self.counts.copy(), self.last.copy(), self.writers.copy(), self.coverage.copy(),
                     self.state_links.copy())


def invariant_tokens(model, state):
    violations = check_invariants(model, state)
    if violations:
        raise Blocked(f"invariant violation: {violations}")
    return {"invariant:" + name for name, rule in model.get("invariants", {}).items()
            if matches(state, rule.get("when", {}))}


def start(model, cfg):
    state = model["initial_state"]
    if not stable(model, state):
        raise ValueError("initial_state must match a stable_states entry")
    if not cfg["allow_low_confidence"]:
        for item in [model, *model.get("invariants", {}).values()]:
            if item.get("confidence") in ("assumed", "unverified"):
                raise ValueError("low-confidence fixture or invariant requires allow_low_confidence")
    return Trace(state, coverage=invariant_tokens(model, state))


def allowed(action, name, t, cfg, nested):
    def require(ok, reason):
        if not ok:
            raise Blocked(f"{name}: {reason}")

    require(matches(t.state, action["preconditions"]), "preconditions")
    require("guard" not in action or guard_matches(t.state, action["guard"]), "guard")
    require(not cfg["scope"] or any(scoped(action["scope"], s) for s in cfg["scope"]), "scope")
    require(cfg["allow_low_confidence"] or action["confidence"] in ("observed", "inferred"),
            "confidence")
    risk = "high" if action["effects"].get("irreversible") else action.get("risk", "medium")
    require(RISKS.index(risk) <= RISKS.index(cfg["max_risk"]), "risk")
    require(not action.get("negative") or cfg["include_negative_testing"], "negative disabled")
    if action["type"] == "composite":
        require(cfg["allow_composite_actions"], "composites disabled")
        require(not nested or cfg["allow_nested_composites"], "nested composites disabled")
    if t.counts[name]:
        policy = action["repeat_policy"]
        require(policy != "never", "repeat forbidden")
        if policy == "limited":
            require(t.counts[name] < action["limit"], "repeat limit")
        if policy == "only_if_state_changes":
            keys = action.get("repeat_keys") or t.state
            require(any(not matches(t.state, {k: t.last[name][k]}) for k in keys), "unchanged")
        if policy == "boundary_testing":
            require(cfg["strategy"] in ("boundary_focused", "hybrid"), "boundary repeat disabled")


def transition(t, name, action, before, after, catalogue):
    # A guard can simply mean that the UI is free again. Score explicit consumption only.
    reads = set(action["effects"].get("reads", []))
    guard_inputs = set()
    if "guard" in action:
        guard_matches(before, action["guard"], guard_inputs)
    inputs = reads | action["preconditions"].keys() | guard_inputs
    context_inputs = inputs | (guard_keys(action["guard"]) if "guard" in action else set())
    step = len(t.steps) + 1
    for key in sorted(inputs & t.writers.keys()):
        for source, source_step in t.writers[key]:
            if catalogue[source]["scope"] == action["scope"]:
                continue
            dependency = key in reads
            t.state_links.append(dict(source=source, source_step=source_step, target=name,
                                      target_step=step, key=key, value=before[key],
                                      kind="dependency" if dependency else "ordering",
                                      basis=("effects.reads" if dependency else
                                             "preconditions" if key in action["preconditions"] else "guard")))
            if dependency:
                t.coverage.add(f"interaction:{source}>{name}")
    for key in action["set"]:
        if not matches(before, {key: after[key]}):
            t.writers[key] = ((name, step),)
    keys = (context_inputs | action["set"].keys()) & before.keys()
    context = {k: before[k] for k in keys}
    t.coverage.add(f"transition:{name}:{canonical(context)}")


def apply(model, cfg, t, name, parents=()):
    catalogue = model["actions"]
    if not isinstance(name, str) or name not in catalogue:
        raise Blocked(f"unknown action {name!r}")
    if len(t.steps) >= cfg["max_depth"]:
        raise Blocked(f"{name}: exceeds primitive depth budget")
    action = catalogue[name]
    allowed(action, name, t, cfg, bool(parents))
    before, first = t.state, len(t.steps) + 1
    if action["type"] == "primitive":
        t.state = before | action["set"]
        transition(t, name, action, before, t.state, catalogue)
        t.steps.append(dict(action=name, parents=list(parents), before=before, after=t.state))
    else:
        prior = t.writers.copy()
        for child in action["steps"]:
            apply(model, cfg, t, child, parents + (name,))
        net = {k: v for k, v in t.state.items() if not matches(before, {k: v})}
        # A self-restoring flow retains its internal interactions but exports no new writer.
        t.writers = prior | {k: t.writers[k] + ((name, len(t.steps)),) for k in net}
        t.boundaries.append(dict(action=name, first_step=first, last_step=len(t.steps), net=net))
    if not matches(t.state, action["postconditions"]):
        raise Blocked(f"{name}: postconditions")
    t.coverage.update(invariant_tokens(model, t.state))
    t.coverage.update((action["type"] + ":" + name, "feature:" + action["scope"]))
    t.coverage.update("tag:" + tag for tag in action.get("coverage", []))
    for effect in ("creates", "deletes", "emits", "influences", "irreversible"):
        t.coverage.update(f"{effect}:{x}" for x in action["effects"].get(effect, []))
    if action.get("negative"):
        t.coverage.add("negative:" + name)
    if action.get("boundary") or action["repeat_policy"] == "boundary_testing":
        t.coverage.add("boundary:" + name)
        if t.counts[name]:
            t.coverage.add("boundary-repeat:" + name)
    t.counts[name] += 1
    t.last[name] = t.state
    if not parents:
        t.actions.append(name)


def endpoint(model, cfg, t):
    if cfg["restore_initial_state"] and not matches(t.state, model["initial_state"]):
        return False
    return len(t.steps) >= cfg["min_depth"] and (
        not cfg["require_stable_end_state"] or stable(model, t.state))


def describe(model, cfg, t):
    complete = stable(model, t.state)
    recovery = {name: model["actions"][name]["cleanup"] for name in t.counts
                if model["actions"][name].get("cleanup")}
    return dict(path_id=digest([digest(model), cfg, t.actions])[:24], actions=t.actions,
                steps=t.steps, composites=t.boundaries, final_state=t.state, stable=complete,
                cleanup_hints=recovery, state_links=t.state_links, predicted_coverage=sorted(t.coverage))


def replay(model, cfg, actions):
    if not isinstance(actions, list):
        raise ValueError("expected an array of action IDs")
    t = start(model, cfg)
    for name in actions:
        apply(model, cfg, t, name)
    if not endpoint(model, cfg, t):
        raise Blocked("minimum depth, stability or restoration requirement not satisfied")
    return describe(model, cfg, t)


def gain(tokens, strategy):
    weights = {"composite": 4, "interaction": 5, "transition": 2, "boundary": 2,
               "boundary-repeat": 2, "invariant": 3, "negative": 3}
    if strategy in ("interaction_focused", "hybrid"):
        weights["interaction"] = 16
    if strategy in ("boundary_focused", "hybrid"):
        weights["boundary"] = weights["boundary-repeat"] = 16
    return sum(weights.get(k.split(":", 1)[0], 1) for k in tokens)


def step_signature(steps):
    return [{"action": step["action"], "parents": step["parents"], "before": step["before"]}
            for step in steps]


def known_failure_prefixes(ledger):
    active = {}
    for run in ledger["runs"]:
        resolved = run.get("resolved_failures", [])
        if not isinstance(resolved, list) or not all(isinstance(item, str) for item in resolved):
            raise ValueError("malformed resolved failure list")
        for identity in resolved:
            active.pop(identity, None)
        prefix = run.get("failed_prefix")
        if prefix is not None:
            if (not isinstance(prefix, list) or not prefix or
                any(not isinstance(step, dict) or set(step) != {"action", "parents", "before"} or
                    not isinstance(step["action"], str) or not isinstance(step["parents"], list) or
                    not all(isinstance(parent, str) for parent in step["parents"]) or
                    not isinstance(step["before"], dict) for step in prefix)):
                raise ValueError("malformed failed prefix")
            active[digest(prefix)] = prefix
    return list(active.values())


def walk(model, cfg, rng, covered, blocked, failures):
    t = start(model, cfg)
    strategy = cfg["strategy"]
    target = rng.randint(cfg["min_depth"], cfg["max_depth"])
    while len(t.steps) < cfg["max_depth"]:
        choices, weights = [], []
        for name, action in sorted(model["actions"].items()):
            candidate = t.branch()
            try:
                apply(model, cfg, candidate, name)
            except Blocked as exc:
                blocked[str(exc)] += 1
                continue
            signature = step_signature(candidate.steps)
            if any(len(signature) >= len(prefix) and signature[:len(prefix)] == prefix for prefix in failures):
                blocked[f"{name}: known failed prefix"] += 1
                continue
            weight = 1 if strategy == "random" else action.get("weight", 1)
            if strategy not in ("random", "weighted_random"):
                fresh = candidate.coverage - t.coverage - covered
                weight *= (1 + gain(fresh, strategy)) / (1 + t.counts[name])
                if action["confidence"] == "inferred":
                    weight *= 0.8
            choices.append(candidate)
            weights.append(weight)
        if not choices:
            return
        t = rng.choices(choices, weights=weights)[0]
        if endpoint(model, cfg, t):
            yield t
            if len(t.steps) >= target:
                return


def generate(model, cfg, ledger):
    start(model, cfg)
    rng = random.Random(cfg["seed"])
    covered = set(ledger["covered"])
    chosen, seen = [], set()
    strategy = cfg["strategy"]
    failures = known_failure_prefixes(ledger) if cfg.get("avoid_known_failures", False) else []
    # Within-batch reservations only. Never add predictions to the persisted ledger.
    for _ in range(cfg["path_count"]):
        best, best_score = None, -1
        blocked = Counter()
        duplicates = redundant = 0
        for _ in range(cfg["attempts_per_path"]):
            for t in walk(model, cfg, rng, covered, blocked, failures):
                fresh = t.coverage - covered
                if tuple(t.actions) in seen:
                    duplicates += 1
                    continue
                if cfg["avoid_redundancy"] and not fresh:
                    redundant += 1
                    continue
                redundancy = 1 - len(fresh) / len(t.coverage)
                score = gain(fresh, strategy) / (1 + 0.15 * len(t.steps)) - redundancy
                if strategy in ("random", "weighted_random"):
                    score = rng.random()
                if best is None or score > best_score:
                    best, best_score = t, score
            if best and strategy in ("random", "weighted_random"):
                break
        if best is None:
            break
        path = describe(model, cfg, best)
        path["new_coverage"] = sorted(best.coverage - covered)
        path["redundancy"] = round(1 - len(path["new_coverage"]) / len(best.coverage), 4)
        chosen.append(path)
        seen.add(tuple(best.actions))
        covered.update(best.coverage)
    result = dict(paths=chosen, requested=cfg["path_count"], generated=len(chosen))
    if len(chosen) < cfg["path_count"]:
        result["shortfall"] = shortfall_message(len(chosen), cfg, duplicates, redundant)
        result["frequent_blocks"] = dict(blocked.most_common(10))
    return result


def shortfall_message(count, cfg, duplicates, redundant):
    reason = (f"rejected {duplicates} duplicate and {redundant} no-new-coverage candidates"
              if duplicates or redundant else "no candidate met depth and endpoint requirements")
    return (f"Path shortfall: generated {count} of {cfg['path_count']} requested paths. "
            f"Last {cfg['attempts_per_path']} sampling attempts: {reason}. "
            "Review frequent_blocks and constraints or increase attempts_per_path.")
