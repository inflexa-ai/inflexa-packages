import copy
import datetime
import decimal
import http.server
import io
import json
import os
import re
import sys
import tempfile
import threading
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
# python3 -I leaves the directory of the script out of sys.path.
sys.path.insert(0, HERE)

import r2_cost_guard as guard  # noqa: E402

FIXTURES = os.path.join(HERE, "fixtures")
WORKFLOW = os.path.join(HERE, "..", "..", ".github", "workflows", "r2-cost-guard.yml")
NOW = datetime.datetime(2026, 12, 14, 12, 17, 5, tzinfo=datetime.timezone.utc)
TOKEN = "tok-SECRET-0123456789"
ACCOUNT = "0123456789abcdef0123456789abcdef"
BUCKET = "secret-bucket-name"
LIVE_ENV = {
    "CLOUDFLARE_API_TOKEN": TOKEN,
    "R2_ACCOUNT_ID": ACCOUNT,
    "R2_BUCKET": BUCKET,
    "R2_MONTHLY_LIMIT_USD": "15",
}


def op(action, requests, storage_class="Standard", *, response_bytes=0, object_size=0):
    return {
        "sum": {"requests": requests, "responseBytes": response_bytes, "responseObjectSize": object_size},
        "dimensions": {"actionType": action, "storageClass": storage_class},
    }


def day(date, payload, metadata=0, storage_class="Standard"):
    return {
        "max": {"payloadSize": payload, "metadataSize": metadata},
        "dimensions": {"date": date, "storageClass": storage_class},
    }


def usage(operations=(), storage=()):
    return {"data": {"viewer": {"accounts": [{"operations": list(operations), "storage": list(storage)}]}}, "errors": None}


def domain(enabled):
    return {"success": True, "errors": [], "messages": [], "result": {"domain": guard.DOMAIN, "enabled": enabled}}


class FakeCloudflare:
    """The Cloudflare API at the request function: one usage answer and one domain state."""

    def __init__(self, usage_answer, enabled=True, put_answer=None, put_applies=True):
        self.usage_answer = usage_answer
        self.enabled = enabled
        self.put_answer = put_answer
        self.put_applies = put_applies
        self.calls = []

    def __call__(self, method, path, body=None):
        self.calls.append((method, path, copy.deepcopy(body)))
        if method == "POST" and path == "/graphql":
            return self.usage_answer
        if path == guard.domain_path(ACCOUNT, BUCKET):
            if method == "GET":
                return domain(self.enabled)
            if method == "PUT":
                if self.put_applies:
                    self.enabled = body["enabled"]
                return domain(self.enabled) if self.put_answer is None else self.put_answer
        raise AssertionError(f"unexpected request {method} {path}")

    def writes(self):
        return [call for call in self.calls if call[0] != "GET" and call[1] != "/graphql"]


def run(argv=(), env=None, request=None, now=NOW):
    out, err = io.StringIO(), io.StringIO()
    with tempfile.TemporaryDirectory() as tmp:
        output = os.path.join(tmp, "output")
        environment = dict(LIVE_ENV if env is None else env, GITHUB_OUTPUT=output)
        code = guard.main(list(argv), environment, request, now, out, err)
        outputs = {}
        if os.path.exists(output):
            with open(output, encoding="utf-8") as f:
                outputs = dict(line.split("=", 1) for line in f.read().splitlines())
    return code, out.getvalue(), err.getvalue(), outputs


ABOVE_LIMIT = usage([op("PutObject", 5_000_000)])  # 4 billed million × $4.50 = $18.00
BELOW_LIMIT = usage([op("PutObject", 3_000_000)])  # 2 billed million × $4.50 = $9.00


class CostTest(unittest.TestCase):
    def cost_of(self, operations, storage=()):
        code, _, err, outputs = run(["--dry-run"], request=FakeCloudflare(usage(operations, storage)))
        self.assertEqual(code, 0, err)
        return decimal.Decimal(outputs["cost"])

    def test_usage_inside_the_free_quota_costs_nothing(self):
        gb = guard.BYTES_PER_GB
        total = self.cost_of(
            [op("PutObject", 900_000), op("GetObject", 9_000_000)],
            [day("2026-12-01", 150 * gb), day("2026-12-02", 149 * gb)],
        )
        self.assertEqual(total, 0)

    def test_usage_above_the_free_quota_is_rounded_up_to_the_next_billing_unit(self):
        gb = guard.BYTES_PER_GB
        total = self.cost_of(
            [op("PutObject", 1_000_001), op("GetObject", 12_000_000), op("HeadObject", 500_000)],
            [day("2026-12-01", 168 * gb), day("2026-12-02", 168 * gb)],
        )
        self.assertEqual(total, decimal.Decimal("5.617"))

    def test_each_quota_boundary(self):
        cases = [
            ([op("ListObjects", 1_000_000)], 0),
            ([op("ListObjects", 1_000_001)], decimal.Decimal("4.50")),
            ([op("ListObjects", 2_000_000)], decimal.Decimal("4.50")),
            ([op("ListObjects", 2_000_001)], decimal.Decimal("9.00")),
            ([op("HeadBucket", 10_000_000)], 0),
            ([op("HeadBucket", 10_000_001)], decimal.Decimal("0.36")),
            ([op("DeleteObject", 10**9)], 0),
            ([op("DeleteObjects", 10**9)], 0),
            ([op("DeleteObjectsByPrefix", 10**9)], 0),
            ([op("GetBucketNotificationConfiguration", 10_000_000)], 0),
            ([op("GetBucketNotificationConfiguration", 10_000_001)], decimal.Decimal("0.36")),
            ([op("GetBucketSippyConfiguration", 10_000_000)], 0),
            ([op("GetBucketSippyConfiguration", 10_000_001)], decimal.Decimal("0.36")),
        ]
        for operations, expected in cases:
            with self.subTest(operations=operations):
                self.assertEqual(self.cost_of(operations), expected)

    def test_storage_boundary_at_ten_gb_month(self):
        gb = guard.BYTES_PER_GB
        # 300 GB on one day is 300 / 30 = 10 GB-month, one more byte is billed as a full GB-month.
        self.assertEqual(self.cost_of([], [day("2026-12-01", 300 * gb)]), 0)
        self.assertEqual(self.cost_of([], [day("2026-12-01", 300 * gb, 1)]), decimal.Decimal("0.0185"))

    def test_infrequent_access_is_priced_with_its_own_table_and_no_free_quota(self):
        gb = guard.BYTES_PER_GB
        total = self.cost_of(
            [
                op("PutObject", 900_000),
                op("GetObject", 9_000_000),
                op("PutObject", 1, "InfrequentAccess"),
                op("GetObject", 1, "InfrequentAccess", response_bytes=15 * gb // 10),
            ],
            [
                day("2026-12-01", 150 * gb),
                day("2026-12-01", 30 * gb, 0, "InfrequentAccess"),
                day("2026-12-02", 0, 0, "InfrequentAccess"),
            ],
        )
        # $9.00 Class A + $0.90 Class B + 1 GB-month × $0.01 + 2 GB retrieval × $0.01
        self.assertEqual(total, decimal.Decimal("9.93"))

    def test_a_zero_byte_infrequent_access_row_costs_nothing(self):
        self.assertEqual(self.cost_of([], [day("2026-12-01", 0, 0, "InfrequentAccess")]), 0)

    def test_infrequent_access_has_no_free_storage(self):
        self.assertEqual(self.cost_of([], [day("2026-12-01", 1, 0, "InfrequentAccess")]), decimal.Decimal("0.01"))

    def test_infrequent_access_class_a_and_class_b_have_their_own_prices(self):
        self.assertEqual(self.cost_of([op("PutObject", 1, "InfrequentAccess")]), decimal.Decimal("9.00"))
        self.assertEqual(self.cost_of([op("GetObject", 1, "InfrequentAccess")]), decimal.Decimal("0.90"))

    def test_retrieval_of_a_read_is_the_bytes_of_the_answer(self):
        gb = guard.BYTES_PER_GB
        cases = [
            ([op("GetObject", 0, "InfrequentAccess", response_bytes=gb)], decimal.Decimal("0.01")),
            ([op("GetObject", 0, "InfrequentAccess", response_bytes=gb + 1)], decimal.Decimal("0.02")),
            ([op("GetObject", 0, "InfrequentAccess", response_bytes=1000, object_size=1000 * gb)], decimal.Decimal("0.01")),
            ([op("HeadObject", 0, "InfrequentAccess", response_bytes=gb, object_size=gb)], 0),
            ([op("GetObject", 0, "Standard", response_bytes=10**6 * gb, object_size=10**6 * gb)], 0),
            (
                [
                    op("GetObject", 0, "InfrequentAccess", response_bytes=4 * gb // 10),
                    op("GetObject", 0, "InfrequentAccess", response_bytes=4 * gb // 10),
                ],
                decimal.Decimal("0.01"),
            ),
        ]
        for rows, expected in cases:
            with self.subTest(rows=rows):
                self.assertEqual(self.cost_of(rows), expected)

    def test_a_copy_is_priced_as_an_infrequent_access_retrieval(self):
        gb = guard.BYTES_PER_GB
        cases = [
            ([op("CopyObject", 0, "Standard", response_bytes=100, object_size=gb)], decimal.Decimal("0.01")),
            ([op("UploadPartCopy", 0, "Standard", response_bytes=100, object_size=gb + 1)], decimal.Decimal("0.02")),
            ([op("CopyObject", 0, "InfrequentAccess", response_bytes=100, object_size=gb + 1)], decimal.Decimal("0.02")),
            (
                [
                    op("CopyObject", 0, "Standard", object_size=6 * gb // 10),
                    op("UploadPartCopy", 0, "InfrequentAccess", object_size=6 * gb // 10),
                ],
                decimal.Decimal("0.02"),
            ),
        ]
        for rows, expected in cases:
            with self.subTest(rows=rows):
                self.assertEqual(self.cost_of(rows), expected)
        code, out, err, _ = run(["--dry-run"], request=FakeCloudflare(usage([op("CopyObject", 0, "Standard", object_size=gb)])))
        self.assertEqual(code, 0, err)
        self.assertIn("Standard: class A requests 0, class B requests 0, free requests 0, storage GB-month 0.000000, retrieval GB 0.000000\n", out)
        self.assertIn("InfrequentAccess: class A requests 0, class B requests 0, free requests 0, storage GB-month 0.000000, retrieval GB 1.000000\n", out)

    def test_the_query_groups_the_operations_by_storage_class_and_reads_the_retrieved_bytes_and_the_object_size(self):
        operations = guard.QUERY.partition("operations:")[2].partition("storage:")[0]
        self.assertRegex(operations, r"sum \{ requests responseBytes responseObjectSize \}")
        self.assertRegex(operations, r"dimensions \{ actionType storageClass \}")

    def test_empty_nodes_are_zero_usage(self):
        self.assertEqual(self.cost_of([], []), 0)

    def test_the_query_covers_the_calendar_month_in_utc_for_the_bucket(self):
        fake = FakeCloudflare(usage())
        run(["--dry-run"], request=fake)
        variables = fake.calls[0][2]["variables"]
        self.assertEqual(
            variables,
            {
                "accountTag": ACCOUNT,
                "bucket": BUCKET,
                "start": "2026-12-01T00:00:00Z",
                "end": "2026-12-14T12:17:05Z",
                "startDate": "2026-12-01",
                "endDate": "2026-12-14",
            },
        )


class DecisionTest(unittest.TestCase):
    def test_a_cost_above_the_limit_turns_off_public_access(self):
        fake = FakeCloudflare(ABOVE_LIMIT, enabled=True)
        code, out, err, outputs = run(request=fake)
        self.assertEqual(code, 0, err)
        self.assertEqual(fake.writes(), [("PUT", guard.domain_path(ACCOUNT, BUCKET), {"enabled": False})])
        self.assertFalse(fake.enabled)
        self.assertEqual(outputs, {"decision": "disable", "cost": "18.0000", "limit": "15", "time": "2026-12-14T12:17:05Z"})
        self.assertIn("decision: disable", out)

    def test_a_cost_below_the_limit_changes_nothing(self):
        fake = FakeCloudflare(BELOW_LIMIT, enabled=True)
        code, out, err, outputs = run(request=fake)
        self.assertEqual(code, 0, err)
        self.assertEqual(fake.writes(), [])
        self.assertTrue(fake.enabled)
        self.assertEqual(outputs["decision"], "keep")

    def test_a_cost_equal_to_the_limit_changes_nothing(self):
        fake = FakeCloudflare(BELOW_LIMIT)
        code, _, err, outputs = run(env=dict(LIVE_ENV, R2_MONTHLY_LIMIT_USD="9.00"), request=fake)
        self.assertEqual(code, 0, err)
        self.assertEqual(fake.writes(), [])
        self.assertEqual(outputs["decision"], "keep")

    def test_access_that_is_already_off_is_not_changed_again(self):
        fake = FakeCloudflare(ABOVE_LIMIT, enabled=False)
        code, _, err, outputs = run(request=fake)
        self.assertEqual(code, 0, err)
        self.assertEqual(fake.writes(), [])
        self.assertEqual(outputs["decision"], "already-off")

    def test_a_change_that_leaves_access_on_fails_the_run(self):
        fake = FakeCloudflare(ABOVE_LIMIT, put_applies=False)
        code, _, err, outputs = run(request=fake)
        self.assertEqual(code, 1)
        self.assertIn("PUT custom domain: public access is still on", err)
        self.assertEqual(outputs, {})

    def test_a_change_answer_without_enabled_is_checked_with_a_new_read(self):
        fake = FakeCloudflare(ABOVE_LIMIT, put_answer={"success": True, "errors": [], "result": {"domain": guard.DOMAIN}})
        code, _, err, outputs = run(request=fake)
        self.assertEqual(code, 0, err)
        self.assertFalse(fake.enabled)
        self.assertEqual(outputs["decision"], "disable")
        self.assertEqual([c[0] for c in fake.calls], ["POST", "GET", "PUT", "GET"])

    def test_a_failed_change_fails_the_run(self):
        fake = FakeCloudflare(ABOVE_LIMIT, put_answer={"success": False, "errors": [{"code": 10000}], "result": None}, put_applies=False)
        code, _, err, outputs = run(request=fake)
        self.assertEqual(code, 1)
        self.assertIn("PUT custom domain: answer has no success", err)
        self.assertEqual(outputs, {})


class DryRunTest(unittest.TestCase):
    def test_a_dry_run_above_the_limit_changes_nothing(self):
        fake = FakeCloudflare(ABOVE_LIMIT, enabled=True)
        code, out, err, outputs = run(["--dry-run"], request=fake)
        self.assertEqual(code, 0, err)
        self.assertEqual(fake.writes(), [])
        self.assertEqual(outputs["decision"], "would-disable")
        self.assertIn("cost USD: 18.0000", out)
        self.assertIn("decision: would-disable", out)

    def test_pull_request_ci_runs_the_dry_run_without_a_token(self):
        code, out, err, outputs = run(["--fixtures", FIXTURES], env={"R2_MONTHLY_LIMIT_USD": "15"})
        self.assertEqual(code, 0, err)
        self.assertIn("cost USD: 5.6170", out)
        self.assertIn(
            "Standard: class A requests 1000001, class B requests 12500000, free requests 42, "
            "storage GB-month 11.200067, retrieval GB 0.000000\n",
            out,
        )
        self.assertIn(
            "InfrequentAccess: class A requests 0, class B requests 0, free requests 0, "
            "storage GB-month 0.000000, retrieval GB 0.000000\n",
            out,
        )
        self.assertIn("dry run: yes", out)
        self.assertEqual(outputs["decision"], "keep")

    def test_an_empty_fixture_directory_does_not_fall_back_to_a_live_run(self):
        fake = FakeCloudflare(ABOVE_LIMIT)
        code, _, err, outputs = run(["--fixtures", ""], request=fake)
        self.assertEqual(code, 1)
        self.assertIn("--fixtures must name a directory", err)
        self.assertEqual(fake.calls, [])
        self.assertEqual(outputs, {})

    def test_the_fixture_request_refuses_a_write(self):
        request = guard.fixture_request(FIXTURES)
        with self.assertRaisesRegex(guard.GuardError, "PUT custom domain: no fixture"):
            request("PUT", guard.domain_path("0" * 32, "fixture"), {"enabled": False})

    def test_the_fixture_dry_run_above_the_limit_would_disable(self):
        code, out, err, outputs = run(["--fixtures", FIXTURES], env={"R2_MONTHLY_LIMIT_USD": "5"})
        self.assertEqual(code, 0, err)
        self.assertEqual(outputs["decision"], "would-disable")


class FailClosedTest(unittest.TestCase):
    def assert_fails(self, answer, message, enabled=True):
        fake = FakeCloudflare(answer, enabled=enabled)
        code, out, err, outputs = run(request=fake)
        self.assertEqual(code, 1)
        self.assertIn(message, err)
        self.assertEqual(fake.writes(), [])
        self.assertEqual(outputs, {})
        self.assertNotIn("decision:", out)

    def test_a_failed_usage_read_does_not_turn_off_access(self):
        answer = {"data": None, "errors": [{"message": "unable to execute query, please try again later"}]}
        self.assert_fails(answer, "graphql: answer holds error(s) with code(s): no code")

    def test_errors_that_are_not_a_list_fail_the_run(self):
        for errors in (True, 1, "x", {}):
            with self.subTest(errors=errors):
                self.assert_fails(dict(BELOW_LIMIT, errors=errors), "graphql: errors is not a list")

    def test_errors_next_to_data_fail_the_run(self):
        answer = dict(ABOVE_LIMIT, errors=[{"message": "does not have access to the path"}])
        self.assert_fails(answer, "graphql: answer holds error(s)")

    def test_error_codes_are_shown_only_as_plain_names(self):
        answer = {"data": None, "errors": [{"extensions": {"code": "GRAPHQL_VALIDATION_FAILED"}}, {"extensions": {"code": f"x {ACCOUNT}"}}]}
        self.assert_fails(answer, "code(s): 'GRAPHQL_VALIDATION_FAILED', (a malformed value)")

    def test_an_unknown_operation_type_fails_the_run(self):
        self.assert_fails(usage([op("PutObject", 5_000_000), op("RenameObject", 1)]), "operation type 'RenameObject' has no price class")

    def test_one_error_names_all_unknown_operation_types(self):
        answer = usage([op("RenameObject", 1), op("PutObject", 1), op("MoveObject", 1), op("RenameObject", 2), op("A b", 1), op(7, 1)])
        self.assert_fails(answer, "operation types 'MoveObject', 'RenameObject', (a malformed value) have no price class")

    def test_a_bad_request_count_on_a_known_type_fails_at_once(self):
        self.assert_fails(usage([op("RenameObject", 1), op("PutObject", -1)]), "a row of operations has no valid sum.requests")

    def test_a_malformed_operation_type_is_not_echoed(self):
        for action in (f"Get{ACCOUNT}", "Get Object", "Get_Object", None, 7, "A" * 65, {}, []):
            with self.subTest(action=action):
                self.assert_fails(usage([op(action, 1)]), "operation type (a malformed value) has no price class")

    def test_a_malformed_storage_class_is_not_echoed(self):
        for storage_class in (f"x{TOKEN}", "Infrequent Access", None, 7, {}, []):
            with self.subTest(storage_class=storage_class):
                self.assert_fails(usage([], [day("2026-12-01", 1, 0, storage_class)]), "storage class (a malformed value) has no price")
                self.assert_fails(usage([op("GetObject", 1, storage_class)]), "storage class (a malformed value) has no price")

    def test_an_unknown_storage_class_fails_the_run(self):
        self.assert_fails(usage([], [day("2026-12-01", 1, 0, "Glacier")]), "graphql: storage class 'Glacier' has no price")
        self.assert_fails(usage([op("GetObject", 1, "Glacier")]), "graphql: storage class 'Glacier' has no price")
        self.assert_fails(usage([op("GetBucketSippyConfiguration", 1, "")]), "graphql: storage class '' has no price")

    def test_one_error_names_all_unknown_storage_classes_and_operation_types(self):
        answer = usage(
            [op("RenameObject", 1, "Cold"), op("PutObject", 1, "InfrequentAccess")],
            [day("2026-12-01", 1, 0, "Archive"), day("2026-12-01", 1, 0, ""), day("2026-12-02", 1, 0, "Archive")],
        )
        self.assert_fails(
            answer,
            "graphql: operation type 'RenameObject' has no price class, and storage classes '', 'Archive', 'Cold' have no price",
        )

    def test_a_missing_account_or_node_fails_the_run(self):
        cases = [
            ({"data": None, "errors": None}, "exactly one account"),
            ({"data": {"viewer": {"accounts": []}}, "errors": None}, "exactly one account"),
            ({"data": {"viewer": {"accounts": [{}, {}]}}, "errors": None}, "exactly one account"),
            ({"data": {"viewer": {"accounts": [{"storage": []}]}}, "errors": None}, "node operations is missing"),
            ({"data": {"viewer": {"accounts": [{"operations": []}]}}, "errors": None}, "node storage is missing"),
            ([], "answer is not an object"),
        ]
        for answer, message in cases:
            with self.subTest(message=message):
                self.assert_fails(answer, message)

    def test_a_node_at_the_row_limit_can_be_truncated(self):
        below = usage([op("GetObject", 1)] * (guard.ROW_LIMIT - 1))
        code, _, err, _ = run(request=FakeCloudflare(below))
        self.assertEqual(code, 0, err)
        self.assert_fails(usage([op("GetObject", 1)] * guard.ROW_LIMIT), "node operations returned 10000 rows")

    def test_a_malformed_row_fails_the_run(self):
        cases = [
            (usage([{"sum": {}, "dimensions": {"actionType": "GetObject", "storageClass": "Standard"}}]), "sum.requests"),
            (usage([op("GetObject", 1, "Standard", response_bytes=-1)]), "sum.responseBytes"),
            (usage([op("CopyObject", 1, "Standard", object_size=-1)]), "sum.responseObjectSize"),
            (usage([op("GetObject", -1)]), "sum.requests"),
            (usage([op("GetObject", "12")]), "sum.requests"),
            (usage([op("GetObject", True)]), "sum.requests"),
            (usage([op("GetObject", 1.5)]), "sum.requests"),
            (usage([], [{"max": {"payloadSize": 1}, "dimensions": {"date": "2026-12-01", "storageClass": "Standard"}}]), "max.metadataSize"),
        ]
        for answer, field in cases:
            with self.subTest(answer=answer):
                self.assert_fails(answer, f"has no valid {field}")

    def test_a_malformed_domain_answer_fails_the_run(self):
        for answer in [{"success": False, "result": None}, {"success": True, "result": {"enabled": "true"}}, {"success": True}]:
            with self.subTest(answer=answer):
                fake = FakeCloudflare(ABOVE_LIMIT)
                fake_get = fake.__call__

                def request(method, path, body=None, answer=answer, fake_get=fake_get):
                    return answer if method == "GET" else fake_get(method, path, body)

                code, _, err, outputs = run(request=request)
                self.assertEqual(code, 1)
                self.assertIn("GET custom domain: answer has no success", err)
                self.assertEqual(fake.writes(), [])
                self.assertEqual(outputs, {})

    def test_a_missing_or_malformed_input_fails_the_run(self):
        cases = [
            ({"R2_MONTHLY_LIMIT_USD": None}, "R2_MONTHLY_LIMIT_USD"),
            ({"R2_MONTHLY_LIMIT_USD": "0"}, "R2_MONTHLY_LIMIT_USD"),
            ({"R2_MONTHLY_LIMIT_USD": "-1"}, "R2_MONTHLY_LIMIT_USD"),
            ({"R2_MONTHLY_LIMIT_USD": "1e3"}, "R2_MONTHLY_LIMIT_USD"),
            ({"R2_MONTHLY_LIMIT_USD": "NaN"}, "R2_MONTHLY_LIMIT_USD"),
            ({"CLOUDFLARE_API_TOKEN": None}, "CLOUDFLARE_API_TOKEN"),
            ({"CLOUDFLARE_API_TOKEN": "tok en"}, "CLOUDFLARE_API_TOKEN"),
            ({"R2_ACCOUNT_ID": None}, "R2_ACCOUNT_ID"),
            ({"R2_ACCOUNT_ID": ACCOUNT.upper()}, "R2_ACCOUNT_ID"),
            ({"R2_BUCKET": None}, "R2_BUCKET"),
            ({"R2_BUCKET": "../x"}, "R2_BUCKET"),
            ({"R2_BUCKET": "-abc"}, "R2_BUCKET"),
            ({"R2_BUCKET": "abc-"}, "R2_BUCKET"),
        ]
        for change, name in cases:
            with self.subTest(change=change):
                env = {k: v for k, v in dict(LIVE_ENV, **change).items() if v is not None}
                fake = FakeCloudflare(ABOVE_LIMIT)
                code, _, err, _ = run(env=env, request=fake)
                self.assertEqual(code, 1)
                self.assertIn(name, err)
                self.assertEqual(fake.calls, [])


class Server:
    """A local HTTP server that answers each request with one fixed status and body."""

    def __init__(self, status, body, delay=None, headers=()):
        state = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_any(self):
                length = int(self.headers.get("Content-Length") or 0)
                self.rfile.read(length)
                state.seen.append((self.command, self.path, self.headers.get("Authorization")))
                if delay:
                    delay.wait(5)
                self.send_response(status)
                for name, value in headers:
                    self.send_header(name, value)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                try:
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    pass  # The client of the timeout test closes before the answer.

            do_GET = do_POST = do_PUT = do_any

            def log_message(self, *args):
                pass

        self.seen = []
        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.base = f"http://127.0.0.1:{self.httpd.server_address[1]}/client/v4"
        threading.Thread(target=self.httpd.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True).start()

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


class LiveRequestTest(unittest.TestCase):
    """The urllib request function against a local server. Each answer echoes the secrets."""

    ECHO = json.dumps({"success": False, "errors": [{"message": f"{TOKEN} {ACCOUNT} {BUCKET}"}]}).encode()

    def call(self, status, body, timeout=5, delay=None, headers=()):
        server = Server(status, body, delay, headers)
        self.addCleanup(server.close)
        request = guard.live_request(TOKEN, base=server.base, timeout=timeout)
        code, out, err, outputs = run(request=request)
        return server, code, out, err, outputs

    def assert_no_secret(self, *texts):
        for text in texts:
            for secret in (TOKEN, ACCOUNT, BUCKET):
                self.assertNotIn(secret, text)

    def test_the_request_sends_the_token_to_the_graphql_path(self):
        server, code, out, err, _ = self.call(200, json.dumps(usage()).encode())
        self.assertEqual(server.seen[0], ("POST", "/client/v4/graphql", "Bearer " + TOKEN))
        # The GraphQL answer passes, and the server answers the domain read with the same body.
        self.assertEqual(code, 1)
        self.assertIn("GET custom domain: answer has no success", err)
        self.assert_no_secret(out, err)

    def test_an_http_error_fails_the_run_and_leaks_no_secret(self):
        for status in (400, 401, 403, 429, 500, 503):
            with self.subTest(status=status):
                server, code, out, err, outputs = self.call(status, self.ECHO)
                self.assertEqual(code, 1)
                self.assertIn(f"POST graphql: HTTP {status}", err)
                self.assertEqual(len(server.seen), 1)
                self.assertEqual(outputs, {})
                self.assert_no_secret(out, err)

    def test_a_redirect_fails_the_run_and_does_not_send_the_token(self):
        other = Server(200, json.dumps(usage()).encode())
        self.addCleanup(other.close)
        server, code, out, err, _ = self.call(302, b"", headers=[("Location", other.base + "/graphql")])
        self.assertEqual(code, 1)
        self.assertIn("POST graphql: HTTP 302", err)
        self.assertEqual(other.seen, [])
        self.assert_no_secret(out, err)

    def test_a_status_other_than_200_fails_the_run(self):
        _, code, _, err, _ = self.call(204, b"")
        self.assertEqual(code, 1)
        self.assertIn("POST graphql: HTTP 204", err)

    def test_a_deeply_nested_body_fails_the_run(self):
        # Python 3.13 and earlier raise RecursionError in json.loads; 3.14 parses the list.
        _, code, _, err, _ = self.call(200, b"[" * 100000 + b"]" * 100000)
        self.assertEqual(code, 1)
        self.assertRegex(err, r"^r2-cost-guard: error: (POST graphql: answer is not JSON|graphql: answer is not an object)\n$")

    def test_a_body_that_is_not_json_fails_the_run(self):
        _, code, out, err, _ = self.call(200, f"<html>{TOKEN} {ACCOUNT}</html>".encode())
        self.assertEqual(code, 1)
        self.assertIn("POST graphql: answer is not JSON", err)
        self.assert_no_secret(out, err)

    def test_an_answer_above_the_size_limit_fails_the_run(self):
        _, code, _, err, _ = self.call(200, b" " * (guard.MAX_ANSWER_BYTES + 1))
        self.assertEqual(code, 1)
        self.assertIn("answer is larger than", err)

    def test_a_timeout_fails_the_run(self):
        release = threading.Event()
        self.addCleanup(release.set)
        _, code, _, err, outputs = self.call(200, b"{}", timeout=0.2, delay=release)
        self.assertEqual(code, 1)
        self.assertIn("POST graphql: request failed (TimeoutError)", err)
        self.assertEqual(outputs, {})

    def test_a_refused_connection_fails_the_run(self):
        server = Server(200, b"{}")
        base = server.base
        server.close()
        code, out, err, _ = run(request=guard.live_request(TOKEN, base=base, timeout=2))
        self.assertEqual(code, 1)
        self.assertIn("POST graphql: request failed (URLError)", err)
        self.assert_no_secret(out, err)


class SecretTest(unittest.TestCase):
    def test_no_secret_value_reaches_the_log(self):
        for answer, enabled in [(ABOVE_LIMIT, True), (BELOW_LIMIT, True), (ABOVE_LIMIT, False), (usage([op("X", 1)]), True)]:
            with self.subTest(enabled=enabled):
                code, out, err, _ = run(request=FakeCloudflare(answer, enabled=enabled))
                for secret in (TOKEN, ACCOUNT, BUCKET):
                    self.assertNotIn(secret, out + err)


def workflow_jobs():
    with open(WORKFLOW, encoding="utf-8") as f:
        text = f.read()
    head, _, body = text.partition("\njobs:\n")
    jobs = {}
    for block in re.split(r"\n(?=  [a-z][a-z-]*:\n)", body):
        name, _, rest = block.partition(":\n")
        jobs[name.strip()] = rest
    return head, jobs


class WorkflowTest(unittest.TestCase):
    def test_the_guard_runs_each_hour_on_main_only_with_least_permission(self):
        head, jobs = workflow_jobs()
        self.assertEqual(sorted(jobs), ["guard", "test"])
        self.assertIn('    - cron: "17 * * * *"', head)
        triggers = re.findall(r"^  ([a-z_]+):", head.partition("\non:\n")[2].partition("\npermissions:")[0], re.M)
        self.assertEqual(triggers, ["schedule", "workflow_dispatch", "pull_request", "push"])
        self.assertIn("\npermissions:\n  contents: read\n", head)
        guard_job = jobs["guard"]
        self.assertIn(
            "    if: github.ref == 'refs/heads/main' && "
            "(github.event_name == 'schedule' || github.event_name == 'workflow_dispatch')\n",
            guard_job,
        )
        self.assertIn("    environment:\n      name: r2-guard\n      deployment: false\n", guard_job)
        self.assertIn("    permissions:\n      contents: read\n      issues: write\n", guard_job)
        runs = re.findall(r"python3 -I -B scripts/r2-cost-guard/r2_cost_guard\.py", guard_job)
        bounded = re.findall(r"timeout 120 python3 -I -B scripts/r2-cost-guard/r2_cost_guard\.py", guard_job)
        self.assertEqual(len(runs), 2)
        self.assertEqual(len(bounded), len(runs))

    def test_the_issue_step_reads_the_outputs_of_a_shutdown(self):
        _, jobs = workflow_jobs()
        self.assertIn("        id: guard\n", jobs["guard"])
        self.assertIn("        if: steps.guard.outputs.decision == 'disable'\n", jobs["guard"])
        names = set(re.findall(r"steps\.guard\.outputs\.([a-z]+)", jobs["guard"]))
        code, _, err, outputs = run(request=FakeCloudflare(ABOVE_LIMIT))
        self.assertEqual(code, 0, err)
        self.assertEqual(names, set(outputs))

    def test_no_job_that_runs_on_a_pull_request_reads_a_secret(self):
        _, jobs = workflow_jobs()
        self.assertIn("    if: github.event_name == 'pull_request' || github.event_name == 'push'\n", jobs["test"])
        self.assertNotIn("secrets.", jobs["test"])
        self.assertNotIn("environment:", jobs["test"])
        self.assertNotIn("issues:", jobs["test"])

    def test_each_action_is_pinned_by_sha(self):
        with open(WORKFLOW, encoding="utf-8") as f:
            uses = re.findall(r"uses:\s*(\S+)", f.read())
        self.assertTrue(uses)
        for ref in uses:
            self.assertRegex(ref, r"^[\w.-]+/[\w.-]+@[0-9a-f]{40}$")


if __name__ == "__main__":
    unittest.main()
