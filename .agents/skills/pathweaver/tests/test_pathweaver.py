import copy
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from pw_model import validate_model
from pw_engine import Blocked, replay, settings, digest, generate, known_failure_prefixes
from pathweaver import record


def model():
    action = dict(type="primitive", scope="tasks", description="open row",
                  preconditions={"row.exists": True}, postconditions={"ui.open": True},
                  effects={"writes": ["ui.open"]}, set={"ui.open": True},
                  repeat_policy="never", confidence="observed")
    action["guard"] = {"all": [
        {"any": [
            {"eq": [{"key": "ui.filter"}, {"value": "All"}]},
            {"all": [{"eq": [{"key": "ui.filter"}, {"value": "Pending"}]},
                     {"eq": [{"key": "row.done"}, {"value": False}]}]},
            {"all": [{"eq": [{"key": "ui.filter"}, {"value": "Completed"}]},
                     {"eq": [{"key": "row.done"}, {"value": True}]}]}]},
        {"contains": [{"key": "row.title"}, {"key": "ui.search"}]}]}
    return dict(name="guard", version="1", initial_state={"row.exists": True,
        "row.done": False, "row.title": "buy milk", "ui.filter": "All",
        "ui.search": "", "ui.open": False}, stable_states=[{"ui.open": False}, {"ui.open": True}],
        actions={"open": action})


class GuardTests(unittest.TestCase):
    def test_visible_row_guards(self):
        for filt, done, search, expected in [("All", False, "", True),
             ("Pending", False, "milk", True), ("Pending", True, "", False),
             ("Completed", False, "", False), ("Completed", True, "milk", True),
             ("All", False, "report", False)]:
            m = model(); m["initial_state"].update({"ui.filter": filt, "row.done": done, "ui.search": search})
            validate_model(m)
            with self.subTest(filt=filt, done=done, search=search):
                if expected:
                    replay(m, settings({}), ["open"])
                else:
                    with self.assertRaises(Blocked): replay(m, settings({}), ["open"])

    def test_not_type_equality_and_invalid_expressions(self):
        m = model(); m["actions"]["open"]["guard"] = {"not": {"eq": [{"key": "row.done"}, {"value": 0}]}}
        validate_model(m); replay(m, settings({}), ["open"])
        for bad in ({"eq": [{"key": "missing"}, {"value": 1}]},
                    {"contains": [{"key": "row.title"}, {"value": 1}]},
                    {"any": []}, {"python": "unsafe"}):
            m["actions"]["open"]["guard"] = bad
            with self.subTest(bad=bad), self.assertRaises(ValueError): validate_model(m)

    def test_guard_inputs_appear_in_transition_identity(self):
        m = model(); validate_model(m)
        path = replay(m, settings({}), ["open"])
        token = next(x for x in path["predicted_coverage"] if x.startswith("transition:open:"))
        context = json.loads(token.split(":", 2)[2])
        self.assertEqual(context["ui.search"], "")
        self.assertEqual(context["row.title"], "buy milk")

    def test_guard_provenance_is_ordering_not_interaction(self):
        m = model()
        m["actions"]["set_search"] = dict(type="primitive", scope="search", description="search",
            preconditions={}, postconditions={"ui.search": "milk"}, set={"ui.search": "milk"},
            effects={"writes": ["ui.search"]}, repeat_policy="never", confidence="observed")
        validate_model(m)
        path = replay(m, settings({}), ["set_search", "open"])
        link = next(link for link in path["state_links"] if link["key"] == "ui.search")
        self.assertEqual((link["kind"], link["basis"]), ("ordering", "guard"))
        self.assertNotIn("interaction:set_search>open", path["predicted_coverage"])

    def test_legacy_model_still_replays(self):
        m = model(); del m["actions"]["open"]["guard"]
        validate_model(m); self.assertEqual(replay(m, settings({}), ["open"])["actions"], ["open"])


class FeedbackAndReachabilityTests(unittest.TestCase):
    def test_failed_prefix_is_optional_and_never_credited(self):
        m = model(); validate_model(m)
        cfg = settings({"path_count": 1, "max_depth": 1})
        path = replay(m, cfg, ["open"])
        batch = {"model_sha256": digest(m), "parameters": cfg, "paths": [path]}
        ledger = {"model_sha256": digest(m), "covered": [], "runs": []}
        failure = {"path_id": path["path_id"], "run_id": "one", "evidence": "test",
                   "status": "failed", "failure": "ui", "failed_step": 1, "cleanup": "not_needed"}
        record(m, ledger, batch, failure)
        self.assertEqual(ledger["covered"], [])
        self.assertEqual(len(known_failure_prefixes(ledger)), 1)
        self.assertEqual(generate(m, cfg, ledger)["generated"], 1)
        self.assertEqual(generate(m, settings({"path_count": 1, "max_depth": 1,
                                              "avoid_known_failures": True}), ledger)["generated"], 0)
        success = {"path_id": path["path_id"], "run_id": "two", "evidence": "test",
                   "status": "passed", "cleanup": "not_needed"}
        record(m, ledger, batch, success)
        self.assertEqual(known_failure_prefixes(ledger), [])
        self.assertIn("primitive:open", ledger["covered"])

    def test_missing_step_does_not_invent_failure_prefix(self):
        m = model(); cfg = settings({"max_depth": 1})
        path = replay(m, cfg, ["open"])
        batch = {"model_sha256": digest(m), "parameters": cfg, "paths": [path]}
        ledger = {"model_sha256": digest(m), "covered": [], "runs": []}
        record(m, ledger, batch, {"path_id": path["path_id"], "run_id": "one", "evidence": "test",
                                "status": "blocked", "failure": "execution", "cleanup": "not_run"})
        self.assertEqual(known_failure_prefixes(ledger), [])
        self.assertEqual(ledger["covered"], [])

    def test_reachability_limit_and_validation(self):
        m = model()
        self.assertTrue(any("explored 1 states" in w for w in validate_model(m, 1)))
        self.assertFalse(any("reachability capped" in w for w in validate_model(m, 2)))
        for value in (0, -1, 100001, True):
            with self.subTest(value=value), self.assertRaises(ValueError): validate_model(m, value)

    def test_existing_settings_do_not_gain_new_key(self):
        self.assertNotIn("avoid_known_failures", settings({}))
        with self.assertRaises(ValueError): settings({"avoid_known_failures": "yes"})

if __name__ == "__main__":
    unittest.main()
