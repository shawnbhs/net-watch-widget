#!/usr/bin/env python3
"""Offline regression: aiproviders.fetch_subscription date semantics.

    python3 tests/subscription_dates_regression.py

Network is denied at urlopen and socket layers; aiproviders._request is
replaced by a recorder, so every test also proves how many requests went out.
Credentials are dummy placeholders only.
"""
import math
import json
import os
import socket
import sys
import unittest
import urllib.parse
import urllib.request

sys.path.insert(0, os.environ.get("NW_AIPROVIDERS_DIR") or
                os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _deny(*_a, **_k):
    raise AssertionError("real network attempted")


urllib.request.urlopen = _deny
socket.socket.connect = _deny
socket.create_connection = _deny

import aiproviders  # noqa: E402

KEYS = {"status", "event", "at", "source", "note"}
FLAGS = {"day", "offline", "transport_denied", "rate_limited", "retry_after", "geo_blocked",
         "blocked_html"}
ACCT = "acct-FAKE-DO-NOT-USE"
CODEX = {"tokens": {"access_token": "FAKE-ACCESS-DO-NOT-USE",
                    "account_id": ACCT}}
CLINE = {"cline": {"token": "FAKE-CLINE-DO-NOT-USE"}}
T = 1798761600  # 2027-01-01T00:00:00Z


class Fake:
    def __init__(self, *replies):
        self.replies = list(replies)
        self.calls = []

    def __call__(self, url, headers, data=None):
        self.calls.append((url, dict(headers), data))
        return self.replies.pop(0)


class Base(unittest.TestCase):
    def setUp(self):
        self._orig = aiproviders._request

    def tearDown(self):
        aiproviders._request = self._orig

    def run_with(self, pid, cred, *replies):
        fake = Fake(*replies)
        aiproviders._request = fake
        out = aiproviders.fetch_subscription(pid, cred)
        self.assertTrue(set(out) >= KEYS, out)
        self.assertFalse(set(out) - KEYS - FLAGS, out)
        if out["status"] == "unknown":
            self.assertIsNone(out["at"])
            self.assertIsNone(out["event"])
        else:
            self.assertIsInstance(out["at"], int)
            self.assertIn(out["event"], ("ends", "renews", "period_end"))
        self.assertIsInstance(out["source"], str)
        self.assertNotIn("FAKE", repr(out))
        return out, fake.calls


def ok(body):
    return 200, body, "", {}


class Codex(Base):
    def test_will_renew_true_is_renewal(self):
        out, calls = self.run_with("codex", CODEX, ok(
            {"active_until": "2027-01-01T00:00:00Z", "will_renew": True,
             "plan_type": "plus"}))
        self.assertEqual((out["status"], out["event"], out["at"]),
                         ("known", "renews", T))
        self.assertEqual(len(calls), 1)

    def test_will_renew_false_is_end_of_access(self):
        out, _ = self.run_with("codex", CODEX, ok(
            {"active_until": "2027-01-01T00:00:00+00:00",
             "will_renew": False}))
        self.assertEqual((out["event"], out["at"]), ("ends", T))

    def test_non_bool_will_renew_is_only_period_end(self):
        for v in ("true", 1, None, "false"):
            out, _ = self.run_with("codex", CODEX, ok(
                {"active_until": "2027-01-01T00:00:00Z", "will_renew": v}))
            self.assertEqual(out["event"], "period_end", v)
        out, _ = self.run_with("codex", CODEX, ok(
            {"active_until": "2027-01-01T00:00:00Z"}))
        self.assertEqual(out["event"], "period_end")

    def test_request_targets_the_credentials_own_account(self):
        _, calls = self.run_with("codex", CODEX, ok({}))
        url, headers, data = calls[0]
        q = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)
        self.assertEqual(q, {"account_id": [ACCT]})
        self.assertTrue(url.startswith(
            "https://chatgpt.com/backend-api/subscriptions?"))
        self.assertEqual(headers["chatgpt-account-id"], ACCT)
        self.assertEqual(headers["Authorization"],
                         "Bearer FAKE-ACCESS-DO-NOT-USE")
        self.assertIsNone(data)

    def test_account_id_is_url_encoded(self):
        cred = {"tokens": {"access_token": "FAKE-A", "account_id": "a&b=c"}}
        _, calls = self.run_with("codex", cred, ok({}))
        q = urllib.parse.parse_qs(urllib.parse.urlsplit(calls[0][0]).query)
        self.assertEqual(q, {"account_id": ["a&b=c"]})

    def test_missing_account_id_sends_nothing(self):
        for cred in ({"tokens": {"access_token": "FAKE-A"}},
                     {"tokens": {"access_token": "FAKE-A", "account_id": 7}},
                     {"tokens": {"account_id": ACCT}}, None, 5, []):
            out, calls = self.run_with("codex", cred)
            self.assertEqual(out["status"], "unknown")
            self.assertEqual(calls, [])

    def test_cross_account_record_rejected(self):
        out, _ = self.run_with("codex", CODEX, ok(
            {"account_id": "someone-else", "will_renew": True,
             "active_until": "2027-01-01T00:00:00Z"}))
        self.assertEqual(out["status"], "unknown")
        out, _ = self.run_with("codex", CODEX, ok(
            {"account_id": ACCT, "will_renew": True,
             "active_until": "2027-01-01T00:00:00Z"}))
        self.assertEqual(out["status"], "known")

    def test_multiple_records_are_never_picked_from(self):
        rec = {"active_until": "2027-01-01T00:00:00Z", "will_renew": True}
        for body in ([rec, rec], [rec], {"subscriptions": [rec]},
                     {"items": [rec, dict(rec, account_id=ACCT)]}):
            out, _ = self.run_with("codex", CODEX, ok(body))
            self.assertEqual(out["status"], "unknown", body)

    def test_null_active_until_is_unknown(self):
        out, _ = self.run_with("codex", CODEX, ok(
            {"active_until": None, "will_renew": False}))
        self.assertEqual(out["status"], "unknown")

    def test_429_keeps_scheduler_flags_and_one_call(self):
        out, calls = self.run_with("codex", CODEX,
                                   (429, None, "", {"Retry-After": "120"}))
        self.assertEqual(out["status"], "unknown")
        self.assertTrue(out["rate_limited"])
        self.assertEqual(out["retry_after"], 120)
        self.assertEqual(len(calls), 1)

    def test_403_cloudflare_and_geo_flags(self):
        out, calls = self.run_with("codex", CODEX,
                                   (403, None, "<html>cloudflare</html>", {}))
        self.assertTrue(out["blocked_html"])
        self.assertEqual(len(calls), 1)
        out, _ = self.run_with("codex", CODEX, (403, {"error": {
            "code": "unsupported_country"}}, '{"code":"unsupported_country"}',
            {}))
        self.assertTrue(out["geo_blocked"])

    def test_offline_flag_and_no_retry(self):
        out, calls = self.run_with("codex", CODEX, (0, None, "URLError", {}))
        self.assertTrue(out["offline"])
        self.assertEqual(out["note"], "offline")
        self.assertEqual(len(calls), 1)


class Cline(Base):
    def test_current_period_end_is_period_end_not_end(self):
        out, calls = self.run_with("cline", CLINE, ok(
            {"success": True, "data": {
                "currentPeriodEnd": "2027-01-01T00:00:00.000Z"}}))
        self.assertEqual((out["status"], out["event"], out["at"]),
                         ("known", "period_end", T))
        self.assertEqual(calls[0][0],
                         "https://api.cline.bot/api/v1/users/me/plan")

    def test_scheduled_cancel_is_end_not_cancellation_request_time(self):
        out, _ = self.run_with("cline", CLINE, ok(
            {"success": True, "data": {"cancelAt": "2027-01-01T00:00:00Z",
                                       "canceledAt": "2026-01-01T00:00:00Z"}}))
        self.assertEqual((out["event"], out["at"]), ("ends", T))

    def test_envelope_failures_are_unknown(self):
        for body in ({"success": False, "data": {
                "currentPeriodEnd": "2027-01-01T00:00:00Z"}},
                {"data": None}, {"data": []}, {}, {"currentPeriodEnd":
                                                   "2027-01-01T00:00:00Z"}):
            out, _ = self.run_with("cline", CLINE, ok(body))
            self.assertEqual(out["status"], "unknown", body)

    def test_usage_reset_never_used(self):
        out, _ = self.run_with("cline", CLINE, ok(
            {"success": True, "data": {"limits": [
                {"type": "monthly", "resetsAt": "2027-01-01T00:00:00Z"}]}}))
        self.assertEqual(out["status"], "unknown")

    def test_no_token_sends_nothing(self):
        out, calls = self.run_with("cline", {"cline": {}})
        self.assertEqual((out["status"], calls), ("unknown", []))


class Dates(Base):
    def codex_at(self, value):
        out, _ = self.run_with("codex", CODEX, ok(
            {"active_until": value, "will_renew": True}))
        return out["at"]

    def test_strict_dates_rejected(self):
        bad = [True, False, math.nan, math.inf, -math.inf, "nan", "inf",
               "2027-01-01", "2027-01-01T00:00:00", "not a date", "",
               "1798761600", 0, -5, 1798761600000, 1e30, [], {},
               "2027-13-01T00:00:00Z"]
        for v in bad:
            self.assertIsNone(self.codex_at(v), repr(v))

    def test_reasonable_seconds_and_offsets_accepted(self):
        self.assertEqual(self.codex_at(T), T)
        self.assertEqual(self.codex_at(float(T)), T)
        self.assertEqual(self.codex_at("2027-01-01T03:30:00+03:30"), T)


class Others(Base):
    def test_claude_unknown_without_request(self):
        cred = {"claudeAiOauth": {"accessToken": "FAKE-C",
                                  "expiresAt": T * 1000}}
        out, calls = self.run_with("claude", cred)
        self.assertEqual((out["status"], calls), ("unknown", []))

    def test_every_other_provider_unknown_without_request(self):
        for pid in aiproviders.provider_ids():
            if pid in ("codex", "cline", "glm", "railway", "windsurf", "devin"):
                continue
            out, calls = self.run_with(pid, {"token": "FAKE-T"})
            self.assertEqual((out["status"], calls), ("unknown", []), pid)

    def test_unknown_and_garbage_provider_ids(self):
        for pid in ("nope", None, 3, ["codex"], {"a": 1}):
            out, calls = self.run_with(pid, CODEX)
            self.assertEqual((out["status"], calls), ("unknown", []), pid)

    def test_adapter_exception_is_contained(self):
        def boom(*_a, **_k):
            raise RuntimeError("FAKE-SECRET in message")
        aiproviders._request = boom
        out = aiproviders.fetch_subscription("codex", CODEX)
        self.assertEqual(out["status"], "unknown")
        self.assertNotIn("FAKE", repr(out))



GLM = {"glm": {"apiKey": "FAKE-GLM"}}
RAILWAY = {"railway": {"token": "FAKE-RAILWAY", "workspace_id": "workspace-test"}}
ISO = "2027-01-01T00:00:00Z"


class Researched(Base):
    def test_cognition_period_and_exact_key_binding(self):
        for pid in ("windsurf", "devin"):
            cred = {pid: {"apiKey": "FAKE-IDE"}}
            out, calls = self.run_with(pid, cred, ok({"userStatus": {
                "planStatus": {"planEnd": ISO}}}))
            self.assertEqual((out["event"], out["at"]), ("period_end", T))
            self.assertEqual(len(calls), 1)
            self.assertEqual(calls[0][0], aiproviders.COGNITION_STATUS)
            metadata = json.loads(calls[0][2])["metadata"]
            self.assertEqual(metadata["apiKey"], "FAKE-IDE")
            self.assertEqual(metadata["ideName"], pid)
            self.assertEqual(metadata["extensionName"], pid)
            self.assertNotIn("Authorization", calls[0][1])

    def test_cognition_never_uses_quota_or_other_account(self):
        for body in ({"userStatus": {"planStatus": {"dailyQuotaResetAtUnix": T}}},
                     {"userStatus": {"planStatus": {"planEnd": "2027-01-01"}}},
                     {"planStatus": {"planEnd": ISO}},
                     {"userStatus": []}, {}):
            out, _ = self.run_with("windsurf", {"windsurf": {
                "apiKey": "FAKE-IDE"}}, ok(body))
            self.assertEqual(out["status"], "unknown")

    def glm(self, **rec):
        base = {"status": "VALID", "inCurrentPeriod": True,
                "nextRenewTime": "2027-01-01"}
        base.update(rec)
        return {"code": 200, "success": True, "data": [base]}

    def test_glm_date_only_is_day_precision_not_an_instant(self):
        for renew, event in ((1, "renews"), (0, "ends"), (None, "period_end")):
            out, calls = self.run_with("glm", GLM, ok(self.glm(autoRenew=renew)))
            self.assertEqual(out["status"], "unknown")
            self.assertEqual(out["day"], {"date": "2027-01-01", "event": event})
            self.assertEqual(out["note"], "date only")
            self.assertEqual(calls[0][0],
                             "https://api.z.ai/api/biz/subscription/list")
            self.assertEqual(calls[0][1]["Authorization"], "Bearer FAKE-GLM")
            self.assertIsNone(calls[0][2])

    def test_glm_zoned_instant_is_known(self):
        out, _ = self.run_with("glm", GLM, ok(self.glm(nextRenewTime=ISO,
                                                       autoRenew=1)))
        self.assertEqual((out["status"], out["event"], out["at"]),
                         ("known", "renews", T))

    def test_glm_pending_payment_not_claimed_renewal(self):
        out, _ = self.run_with("glm", GLM, ok(self.glm(
            autoRenew=1, paymentType="WAIT_PAY")))
        self.assertEqual(out["day"]["event"], "period_end")

    def test_glm_fail_closed_cases(self):
        cred = {"glm": {"apiKey": "FAKE-GLM", "customerId": "self"}}
        one = self.glm()
        for body in (dict(one, success=False), {"data": one["data"] * 2},
                     self.glm(nextRenewTime="2027-02-30"),
                     self.glm(nextRenewTime="2027-01-01 12:30:00"),
                     self.glm(status="EXPIRED"), self.glm(inCurrentPeriod=None),
                     self.glm(customerId="other"),
                     self.glm(nextRenewTime=None, nextResetTime=T),
                     self.glm(nextRenewTime=20270101), {"data": {}}, {}):
            out, _ = self.run_with("glm", cred, ok(body))
            self.assertEqual(out["status"], "unknown", body)
            self.assertNotIn("day", out, body)

    def test_glm_region_is_explicit_allowlist(self):
        _, calls = self.run_with("glm", {"glm": {"apiKey": "FAKE-GLM",
                                                 "region": "cn"}}, ok({}))
        self.assertEqual(calls[0][0],
                         "https://open.bigmodel.cn/api/biz/subscription/list")
        for cred in ({"glm": {"apiKey": "FAKE-GLM", "region": "evil"}},
                     {"glm": {}}, None):
            out, calls = self.run_with("glm", cred)
            self.assertEqual((out["status"], calls), ("unknown", []))

    def railway(self, customer, workspace="workspace-test", **extra):
        return {"data":{"workspace":{"id":workspace,"customer":customer}}, **extra}

    def test_railway_workspace_query_is_bound(self):
        customer={"billingPeriod":{"end":ISO},"subscriptions":[]}
        out,calls=self.run_with("railway",RAILWAY,ok(self.railway(customer)))
        self.assertEqual((out["event"],out["at"]),("period_end",T))
        self.assertEqual(calls[0][0],"https://backboard.railway.com/graphql/v2")
        body=json.loads(calls[0][2])
        self.assertEqual(body["variables"],{"workspaceId":"workspace-test"})
        self.assertIn("workspace(workspaceId: $workspaceId)",body["query"])
        self.assertNotIn("mutation",body["query"])

    def test_railway_cancel_vs_invoice(self):
        for sub,event in (({"cancelAt":ISO},"ends"),
                          ({"cancelAtPeriodEnd":True},"ends"),
                          ({"nextInvoiceDate":ISO},"period_end")):
            out,_=self.run_with("railway",RAILWAY,ok(self.railway({
                "billingPeriod":{"end":ISO},"subscriptions":[sub]})))
            self.assertEqual((out["event"],out["at"]),(event,T))

    def test_railway_errors_ambiguity_precision_and_workspace_mismatch(self):
        good={"billingPeriod":{"end":ISO},"subscriptions":[]}
        for body in (self.railway(good,workspace="other"),
                     self.railway(good,errors=[{"message":"bad"}]),
                     self.railway({"subscriptions":[{},{}]}),
                     self.railway({"subscriptions":[{"nextInvoiceDate":"2027-01-01"}]}),
                     self.railway({"billingPeriod":{"end":"2027-01-01T00:00:00"}}),
                     self.railway(dict(good,state="PAST_DUE")), {"data":{"workspace":None}}):
            out,_=self.run_with("railway",RAILWAY,ok(body))
            self.assertEqual(out["status"],"unknown")
        out,calls=self.run_with("railway",{"railway":{"token":"FAKE-RAILWAY"}})
        self.assertEqual((out["status"],calls),("unknown",[]))

    def test_all_new_adapters_propagate_holds_without_retry(self):
        pairs=[("glm",GLM),("railway",RAILWAY),("windsurf",{"apiKey":"FAKE-IDE"}),
               ("devin",{"apiKey":"FAKE-IDE"})]
        for pid,cred in pairs:
            for response,flag in (((429,None,"",{"Retry-After":"120"}),"rate_limited"),
                                  ((403,None,"unsupported_country",{}),"geo_blocked"),
                                  ((0,None,"network blocked",{}),"offline"),
                                  ((0,None,"geo_blocked",{}),"transport_denied")):
                out,calls=self.run_with(pid,cred,response)
                self.assertTrue(out[flag],pid)
                self.assertEqual(len(calls),1)

    def test_cline_cancelled_at_alone_not_an_end(self):
        out,_=self.run_with("cline",CLINE,ok({"data":{"canceledAt":ISO}}))
        self.assertEqual(out["status"],"unknown")

    def test_kimi_cli_token_never_used_as_web_session(self):
        out,calls=self.run_with("kimi",{"kimiAuth":{"credentials":{"access_token":"FAKE-KIMI"}}})
        self.assertEqual((out["status"],calls),("unknown",[]))


if __name__ == "__main__":
    unittest.main()
