"""PathWeaver file CLI. No UI driver, network calls or implicit state."""
import argparse
import json
from pathlib import Path
import sys

from pw_engine import generate, replay, settings, digest, step_signature, known_failure_prefixes
from pw_model import validate_model


FAILURES = {"execution", "precondition", "postcondition", "unexpected_transition",
            "invariant", "timeout", "crash", "model_mismatch", "ui", "backend"}


def unique(pairs):
    result = {}
    for k, v in pairs:
        if k in result:
            raise ValueError(f"duplicate JSON key: {k}")
        result[k] = v
    return result


def read(path):
    with Path(path).open(encoding="utf-8-sig") as stream:
        obj = json.load(stream, object_pairs_hook=unique)
    digest(obj)  # Reject non-finite JSON numbers.
    return obj


def emit(data, output):
    if "shortfall" in data:
        print(f"PathWeaver WARNING: {data['shortfall']}", file=sys.stderr)
    payload = json.dumps(data, indent=2, sort_keys=True, allow_nan=False) + "\n"
    if output:
        with Path(output).open("x", encoding="utf-8") as stream:
            stream.write(payload)
    else:
        sys.stdout.write(payload)


def history(path, identity):
    if not path:
        return dict(model_sha256=identity, covered=[], runs=[])
    ledger = read(path)
    if not isinstance(ledger, dict) or ledger.get("model_sha256") != identity:
        raise ValueError("ledger model mismatch; use a matching snapshot or start a new ledger")
    if (not isinstance(ledger.get("covered"), list)
            or not all(isinstance(x, str) for x in ledger["covered"])
            or not isinstance(ledger.get("runs"), list)
            or not all(isinstance(r, dict) and "run_id" in r for r in ledger["runs"])):
        raise ValueError("malformed ledger")
    return ledger


def record(model, ledger, batch, result):
    identity = digest(model)
    if not isinstance(batch, dict) or batch.get("model_sha256") != identity:
        raise ValueError("batch model mismatch")
    if not isinstance(result, dict):
        raise ValueError("expected feedback object")
    for key in ("path_id", "run_id", "evidence"):
        if not isinstance(result.get(key), str) or not result[key].strip():
            raise ValueError(f"feedback needs nonempty {key}")
    if any(r["run_id"] == result["run_id"] for r in ledger["runs"]):
        raise ValueError("run_id already recorded")
    status, cleanup = result.get("status"), result.get("cleanup")
    if status not in ("passed", "failed", "blocked") or cleanup not in (
            "passed", "failed", "not_needed", "not_run"):
        raise ValueError("invalid status or cleanup")
    if status != "passed" and result.get("failure") not in sorted(FAILURES):
        raise ValueError(f"failure required; choose from {sorted(FAILURES)}")
    if status == "passed" and "failure" in result:
        raise ValueError("passed execution cannot have a test failure")
    if not isinstance(batch.get("paths"), list) or "parameters" not in batch:
        raise ValueError("malformed batch")
    paths = [p for p in batch["paths"] if isinstance(p, dict) and p.get("path_id") == result["path_id"]]
    if len(paths) != 1:
        raise ValueError("expected one matching path in batch")
    cfg = settings(batch["parameters"])
    plan = replay(model, cfg, paths[0].get("actions"))
    submitted = paths[0]
    if "state_links" not in submitted:
        # Older batches also credited guard-only and scope-only matches. Never import those
        # extra tokens, but keep checking the entire execution trace and all current coverage.
        tokens = submitted.get("predicted_coverage")
        if not isinstance(tokens, list) or not all(isinstance(x, str) for x in tokens):
            raise ValueError("malformed legacy coverage")
        extras = set(tokens) - set(plan["predicted_coverage"])
        submitted = submitted | dict(state_links=plan["state_links"], predicted_coverage=[
            token for token in tokens if not (token in extras and token.startswith("interaction:"))])
    if any(plan[k] != submitted.get(k) for k in plan):
        raise ValueError("path does not match model replay")
    if "failed_step" in result:
        step = result["failed_step"]
        if status == "passed" or type(step) is not int or not 1 <= step <= len(plan["steps"]):
            raise ValueError("invalid failed_step")
    run = dict(result, actions=plan["actions"], seed=cfg["seed"])
    # These fields are derived from replay, never accepted from feedback.
    run.pop("failed_prefix", None)
    run.pop("resolved_failures", None)
    if status == "passed":
        ledger["covered"] = sorted(set(ledger["covered"]) | set(plan["predicted_coverage"]))
        signature = step_signature(plan["steps"])
        run["resolved_failures"] = [digest(prefix) for prefix in known_failure_prefixes(ledger)
                                    if signature[:len(prefix)] == prefix]
    elif "failed_step" in result:
        run["failed_prefix"] = step_signature(plan["steps"][:result["failed_step"]])
    ledger["runs"].append(run)
    return ledger


def parser():
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest="command", required=True)
    for command, help_text in (
            ("init", "write an editable empty model"),
            ("validate", "check model structure and bounded reachability"),
            ("generate", "sample predicted paths only"),
            ("check", "replay a JSON array of top-level IDs against the model"),
            ("record", "merge one execution into a new ledger snapshot"),
            ("coverage", "report confirmed tokens and uncovered actions")):
        p = sub.add_parser(command, help=help_text)
        p.add_argument("--out", help="new JSON file (default stdout, never overwrite)")
        if command == "init":
            p.add_argument("name")
            continue
        p.add_argument("model")
        p.add_argument("--reachability-limit", type=int, default=256,
                       help="maximum distinct states for validation diagnostics (1..100000)")
        if command in ("generate", "check"):
            p.add_argument("--config", help="generation options JSON")
            p.add_argument("--seed", type=int, help="override config seed")
        if command in ("generate", "record", "coverage"):
            p.add_argument("--ledger", help="previous JSON snapshot (default empty)")
        if command == "check":
            p.add_argument("actions", help="JSON file containing an array of action IDs")
        if command == "record":
            p.add_argument("batch")
            p.add_argument("feedback")
    return cli


def run(args):
    cmd = args.command
    if cmd == "init":
        return dict(name=args.name, version="1", initial_state={}, stable_states=[],
                    actions={}, invariants={})
    model = read(args.model)
    warnings = validate_model(model, args.reachability_limit)
    identity = digest(model)
    info = dict(model_sha256=identity, version=model["version"], warnings=warnings)
    if cmd == "validate":
        return info | dict(actions=sorted(model["actions"]), invariants=sorted(model.get("invariants", {})))
    if cmd in ("generate", "record", "coverage"):
        ledger = history(args.ledger, identity)
    if cmd == "record":
        return record(model, ledger, read(args.batch), read(args.feedback))
    if cmd == "coverage":
        catalogue = {a["type"] + ":" + name for name, a in model["actions"].items()}
        catalogue.update("invariant:" + i for i in model.get("invariants", {}))
        catalogue.update("tag:" + tag for a in model["actions"].values() for tag in a.get("coverage", []))
        failures = known_failure_prefixes(ledger)
        return info | dict(runs=len(ledger["runs"]), covered=ledger["covered"],
                           uncovered=sorted(catalogue - set(ledger["covered"])),
                           attempted_failed_actions=sorted({prefix[-1]["action"] for prefix in failures
                                                            if isinstance(prefix[-1], dict) and
                                                            isinstance(prefix[-1].get("action"), str)}),
                           known_failed_prefixes=len(failures))
    cfg = settings(read(args.config) if args.config else {})
    if args.seed is not None:
        cfg["seed"] = args.seed
    info["parameters"] = cfg
    if cmd == "check":
        return info | dict(paths=[replay(model, cfg, read(args.actions))])
    batch = generate(model, cfg, ledger)
    if "shortfall" in batch:
        warnings.insert(0, batch["shortfall"])
    return info | dict(ledger_sha256=digest(ledger)) | batch


if __name__ == "__main__":
    arguments = parser().parse_args()
    try:
        emit(run(arguments), arguments.out)
    except (ValueError, OSError, RecursionError) as error:
        sys.exit(f"pathweaver: {error}")
