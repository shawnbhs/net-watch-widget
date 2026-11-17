#!/usr/bin/env python3
"""Offline freshness regression: execute only selected real AST function bodies.

No application imports, credentials, disk cache, provider calls or network.
Run: python3 tests/ai_interval_freshness_regression.py
"""
import ast
from pathlib import Path
from types import SimpleNamespace
import unittest

ROOT = Path(__file__).resolve().parents[1]


def functions(path, names, namespace):
    tree = ast.parse(path.read_text(encoding="utf-8"))
    selected = [node for node in tree.body
                if isinstance(node, ast.FunctionDef) and node.name in names]
    assert {node.name for node in selected} == names
    exec(compile(ast.Module(body=selected, type_ignores=[]), str(path), "exec"),
         namespace)


class IntervalFreshness(unittest.TestCase):
    def setUp(self):
        self.key = "claude:fixture"
        self.good = {"id": "fixture", "provider": "claude", "status": "ok",
                     "usage": {"session": {"pct": 0}}, "error": None,
                     "needs_login": False}
        self.rows = {self.key: dict(self.good)}
        self.ns = {"_AI_LAST_ROWS": self.rows,
                   "_AI_LAST_GOOD": {self.key: dict(self.good)},
                   "AI_WAITING": "waiting for next poll"}
        functions(ROOT / "core.py",
                  {"_ai_err_text", "_ai_has_reading", "_ai_shown", "_ai_held"},
                  self.ns)
        self.hold = 0
        self.settle = {"core": SimpleNamespace(AI_WAITING=self.ns["AI_WAITING"]),
                       "_ai_cached": lambda: {},
                       "_ai_hold_of": lambda row: self.hold}
        functions(ROOT / "sidecar.py", {"_ai_settle_rows"}, self.settle)

    def held(self, error=None, **extra):
        placeholder = {"id": "fixture", "provider": "claude", "status": "wait",
                       "usage": None, "error": error or self.ns["AI_WAITING"]}
        placeholder.update(extra)
        return self.ns["_ai_held"](self.key, 119.2, placeholder)

    def test_normal_interval_preserves_fresh_reading(self):
        for _ in range(3):
            row = self.held()
            self.assertEqual(row["usage"], self.good["usage"])
            self.assertFalse(row.get("stale"), "ordinary interval invented stale")
            self.assertIsNone(row["error"])
            settled = self.settle["_ai_settle_rows"]([row])[0]
            self.assertNotIn("held", settled)
            self.assertFalse(settled.get("stale"))
            self.assertNotIn("held", self.rows[self.key])

    def test_real_hold_uses_current_reason_and_last_good_usage(self):
        for error in ("rate limited", "blocked", "retrying after error",
                      "LOGIN_EXPIRED:claude"):
            with self.subTest(error=error):
                self.hold = 119.2
                row = self.held(error, status="error",
                                needs_login=error.startswith("LOGIN_EXPIRED"))
                self.assertEqual(row["error"], error)
                self.assertEqual(row["usage"], self.good["usage"])
                self.assertTrue(row["stale"])
                self.assertEqual(row["held"], 120)
                self.assertEqual(row["needs_login"], error.startswith("LOGIN_EXPIRED"))
                self.assertTrue(self.settle["_ai_settle_rows"]([row])[0]["stale"])
                self.assertIsNone(self.rows[self.key]["error"])

    def test_interval_preserves_prior_failure_without_active_hold(self):
        self.rows[self.key] = self.ns["_ai_shown"](
            self.key, {"error": "offline", "usage": None, "status": "error"})
        row = self.held()
        settled = self.settle["_ai_settle_rows"]([row])[0]
        self.assertTrue(settled["stale"])
        self.assertEqual(settled["error"], "offline")
        self.assertEqual(settled["usage"], self.good["usage"])
        self.assertNotIn("held", settled)

    def test_existing_stale_without_error_survives_interval(self):
        self.rows[self.key]["stale"] = True
        self.assertTrue(self.held()["stale"])

    def test_never_read_does_not_invent_usage_or_stale(self):
        self.rows.clear()
        self.ns["_AI_LAST_GOOD"].clear()
        for error in (None, "rate limited"):
            row = self.held(error)
            self.assertIsNone(row["usage"])
            self.assertFalse(row.get("stale"))

    def test_legacy_rows_keep_zero_reading_and_hold_reason(self):
        self.rows[self.key] = {"session_pct": 0}
        self.ns["_AI_LAST_GOOD"][self.key] = {"session_pct": 0}
        self.assertFalse(self.ns["_ai_held"](
            self.key, 60, {"err": self.ns["AI_WAITING"]}).get("stale"))
        row = self.ns["_ai_held"](
            self.key, 60, {"err": "rate limited", "rate_limited": True})
        self.assertEqual(row["session_pct"], 0)
        self.assertEqual(row["err"], "rate limited")
        self.assertTrue(row["rate_limited"])
        self.assertTrue(row["stale"])

    def test_success_after_failure_clears_stale(self):
        row = self.ns["_ai_shown"](self.key, self.good)
        self.assertFalse(row.get("stale"))
        self.assertFalse(row.get("held"))
        self.assertTrue(self.ns["_ai_has_reading"](row))


if __name__ == "__main__":
    unittest.main(verbosity=2)
