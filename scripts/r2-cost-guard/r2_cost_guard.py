"""Turn off public access at the channel domain when the R2 cost of the month passes a limit.

The prices, the operation classes, and the fail-closed rules come from
openspec/specs/r2-cost-guard/spec.md, which cites the R2 pricing page. Each
message names an input, never its value, because Cloudflare answers can echo
the account id.
"""

import argparse
import datetime
import decimal
import http.client
import json
import os
import re
import sys
import urllib.error
import urllib.request

API_BASE = "https://api.cloudflare.com/client/v4"
DOMAIN = "packages.inflexa.dev"
TIMEOUT_SECONDS = 30
MAX_ANSWER_BYTES = 8 * 1024 * 1024
ROW_LIMIT = 10000

CLASS_A = frozenset(
    {
        "ListBuckets",
        "PutBucket",
        "ListObjects",
        "PutObject",
        "CopyObject",
        "CompleteMultipartUpload",
        "CreateMultipartUpload",
        "LifecycleStorageTierTransition",
        "ListMultipartUploads",
        "UploadPart",
        "UploadPartCopy",
        "ListParts",
        "PutBucketEncryption",
        "PutBucketCors",
        "PutBucketLifecycleConfiguration",
    }
)
CLASS_B = frozenset(
    {
        "HeadBucket",
        "HeadObject",
        "GetObject",
        "UsageSummary",
        "GetBucketEncryption",
        "GetBucketLocation",
        "GetBucketCors",
        "GetBucketLifecycleConfiguration",
        "GetBucketNotificationConfiguration",
        "GetBucketSippyConfiguration",
    }
)
FREE = frozenset({"DeleteObject", "DeleteBucket", "AbortMultipartUpload"})

D = decimal.Decimal
CLASS_A_PRICE = D("4.50")
CLASS_A_FREE = 1_000_000
CLASS_B_PRICE = D("0.36")
CLASS_B_FREE = 10_000_000
OPERATION_UNIT = 1_000_000
STORAGE_PRICE = D("0.0185")
STORAGE_FREE_GB_MONTHS = D(10)
BYTES_PER_GB = 10**9
DAYS_PER_BILLING_MONTH = 30

QUERY = """
query R2MonthToDate($accountTag: string!, $bucket: string!, $start: Time!, $end: Time!, $startDate: Date!, $endDate: Date!) {
  viewer {
    accounts(filter: {accountTag: $accountTag}) {
      operations: r2OperationsAdaptiveGroups(
        limit: %(limit)d
        filter: {bucketName: $bucket, datetime_geq: $start, datetime_lt: $end}
      ) {
        sum { requests }
        dimensions { actionType }
      }
      storage: r2StorageAdaptiveGroups(
        limit: %(limit)d
        filter: {bucketName: $bucket, date_geq: $startDate, date_leq: $endDate}
      ) {
        max { payloadSize metadataSize }
        dimensions { date storageClass }
      }
    }
  }
}
""" % {"limit": ROW_LIMIT}


class GuardError(Exception):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    # The Cloudflare API never redirects. urllib sends the token to the new host of a redirect.
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


OPENER = urllib.request.build_opener(NoRedirect)


def live_request(token, base=API_BASE, timeout=TIMEOUT_SECONDS):
    def request(method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(base + path, data=data, method=method)
        req.add_header("Authorization", "Bearer " + token)
        req.add_header("Content-Type", "application/json")
        what = method + " " + path_kind(path)
        try:
            with OPENER.open(req, timeout=timeout) as resp:
                if resp.status != 200:
                    raise GuardError(f"{what}: HTTP {resp.status}")
                raw = resp.read(MAX_ANSWER_BYTES + 1)
        except urllib.error.HTTPError as exc:
            exc.close()
            raise GuardError(f"{what}: HTTP {exc.code}") from None
        except (urllib.error.URLError, OSError, http.client.HTTPException) as exc:
            raise GuardError(f"{what}: request failed ({type(exc).__name__})") from None
        if len(raw) > MAX_ANSWER_BYTES:
            raise GuardError(f"{what}: answer is larger than {MAX_ANSWER_BYTES} bytes")
        try:
            return json.loads(raw)
        except (ValueError, RecursionError):
            raise GuardError(f"{what}: answer is not JSON") from None

    return request


def fixture_request(directory):
    def request(method, path, body=None):
        if method == "POST" and path == "/graphql":
            name = "graphql.json"
        elif method == "GET" and path_kind(path) == "custom domain":
            name = "domain.json"
        else:
            raise GuardError(f"{method} {path_kind(path)}: no fixture")
        with open(os.path.join(directory, name), encoding="utf-8") as f:
            return json.load(f)

    return request


def path_kind(path):
    return "graphql" if path == "/graphql" else "custom domain"


def domain_path(account, bucket):
    return f"/accounts/{account}/r2/buckets/{bucket}/domains/custom/{DOMAIN}"


def month_window(now):
    start = now.replace(day=1, hour=0, minute=0, second=0, microsecond=0)
    return start, now


def iso(moment):
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def read_usage(request, account, bucket, now):
    start, end = month_window(now)
    answer = request(
        "POST",
        "/graphql",
        {
            "query": QUERY,
            "variables": {
                "accountTag": account,
                "bucket": bucket,
                "start": iso(start),
                "end": iso(end),
                "startDate": start.date().isoformat(),
                "endDate": end.date().isoformat(),
            },
        },
    )
    if not isinstance(answer, dict):
        raise GuardError("graphql: answer is not an object")
    errors = answer.get("errors")
    if errors is not None and not isinstance(errors, list):
        raise GuardError("graphql: errors is not a list")
    if errors:
        raise GuardError(f"graphql: answer holds error(s) with code(s): {', '.join(map(error_code, errors))}")
    accounts = dig(answer, "data", "viewer", "accounts")
    if not isinstance(accounts, list) or len(accounts) != 1:
        raise GuardError("graphql: answer does not hold exactly one account")
    nodes = accounts[0]
    if not isinstance(nodes, dict):
        raise GuardError("graphql: account is not an object")
    return count_operations(rows(nodes, "operations")), storage_bytes(rows(nodes, "storage"))


def dig(value, *keys):
    for key in keys:
        if not isinstance(value, dict):
            return None
        value = value.get(key)
    return value


def rows(nodes, name):
    value = nodes.get(name)
    if not isinstance(value, list):
        raise GuardError(f"graphql: node {name} is missing")
    if len(value) >= ROW_LIMIT:
        raise GuardError(f"graphql: node {name} returned {len(value)} rows, the result can be truncated")
    return value


def count(row, group, field, node):
    value = dig(row, group, field)
    if type(value) is not int or value < 0:
        raise GuardError(f"graphql: a row of {node} has no valid {group}.{field}")
    return value


def shown_name(value, pattern=r"[A-Za-z]{1,64}"):
    if isinstance(value, str) and re.fullmatch(pattern, value):
        return repr(value)
    return "(a malformed value)"


def error_code(error):
    code = dig(error, "extensions", "code")
    return "no code" if code is None else shown_name(code, r"[A-Za-z_]{1,64}")


def standard(row, node):
    storage_class = dig(row, "dimensions", "storageClass")
    if storage_class != "Standard":
        raise GuardError(f"graphql: {node} holds storage class {shown_name(storage_class)}, only Standard has a price")


def count_operations(op_rows):
    totals = {"A": 0, "B": 0, "free": 0}
    unknown = set()
    for row in op_rows:
        action = dig(row, "dimensions", "actionType")
        if not isinstance(action, str):
            unknown.add(shown_name(action))
            continue
        if action in CLASS_A:
            key = "A"
        elif action in CLASS_B:
            key = "B"
        elif action in FREE:
            key = "free"
        else:
            unknown.add(shown_name(action))
            continue
        totals[key] += count(row, "sum", "requests", "operations")
    if unknown:
        names = ", ".join(sorted(unknown))
        if len(unknown) == 1:
            raise GuardError(f"graphql: operation type {names} has no price class")
        raise GuardError(f"graphql: operation types {names} have no price class")
    return totals


def storage_bytes(storage_rows):
    total = 0
    for row in storage_rows:
        standard(row, "storage")
        total += count(row, "max", "payloadSize", "storage") + count(row, "max", "metadataSize", "storage")
    return total


def billed_units(excess, unit):
    return max(D(0), D(excess) / D(unit)).to_integral_value(rounding=decimal.ROUND_CEILING)


def cost(operations, total_bytes):
    gb_months = D(total_bytes) / BYTES_PER_GB / DAYS_PER_BILLING_MONTH
    return (
        billed_units(operations["A"] - CLASS_A_FREE, OPERATION_UNIT) * CLASS_A_PRICE
        + billed_units(operations["B"] - CLASS_B_FREE, OPERATION_UNIT) * CLASS_B_PRICE
        + billed_units(gb_months - STORAGE_FREE_GB_MONTHS, 1) * STORAGE_PRICE
    ), gb_months


def access_enabled(answer, what):
    enabled = dig(answer, "result", "enabled")
    if not isinstance(answer, dict) or answer.get("success") is not True or type(enabled) is not bool:
        raise GuardError(f"{what}: answer has no success and no boolean result.enabled")
    return enabled


def decide(total, limit, enabled, dry_run):
    if total <= limit:
        return "keep"
    if not enabled:
        return "already-off"
    return "would-disable" if dry_run else "disable"


def parse_limit(text):
    if text is None or not re.fullmatch(r"[0-9]+(\.[0-9]+)?", text):
        raise GuardError("R2_MONTHLY_LIMIT_USD must be a positive decimal number")
    limit = D(text)
    if limit <= 0:
        raise GuardError("R2_MONTHLY_LIMIT_USD must be a positive decimal number")
    return limit


def live_inputs(env):
    token = env.get("CLOUDFLARE_API_TOKEN") or ""
    account = env.get("R2_ACCOUNT_ID") or ""
    bucket = env.get("R2_BUCKET") or ""
    if not re.fullmatch(r"[\x21-\x7e]+", token):
        raise GuardError("CLOUDFLARE_API_TOKEN is missing or holds a space or a control character")
    if not re.fullmatch(r"[0-9a-f]{32}", account):
        raise GuardError("R2_ACCOUNT_ID must be 32 lowercase hexadecimal characters")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{1,61}[a-z0-9]", bucket):
        raise GuardError("R2_BUCKET must be 3 to 63 lowercase letters, digits, or inner hyphens")
    return token, account, bucket


def run(args, env, request, now, out):
    limit = parse_limit(env.get("R2_MONTHLY_LIMIT_USD"))
    if args.fixtures == "":
        raise GuardError("--fixtures must name a directory")
    if args.fixtures is not None:
        account, bucket = "0" * 32, "fixture"
        request = request or fixture_request(args.fixtures)
    else:
        token, account, bucket = live_inputs(env)
        request = request or live_request(token)
    dry_run = args.dry_run or args.fixtures is not None

    operations, total_bytes = read_usage(request, account, bucket, now)
    total, gb_months = cost(operations, total_bytes)
    path = domain_path(account, bucket)
    enabled = access_enabled(request("GET", path), "GET custom domain")
    decision = decide(total, limit, enabled, dry_run)
    shown = f"{total:.4f}"

    start, end = month_window(now)
    print(f"month to date (UTC): {iso(start)} to {iso(end)}", file=out)
    print(f"class A requests: {operations['A']}", file=out)
    print(f"class B requests: {operations['B']}", file=out)
    print(f"free requests: {operations['free']}", file=out)
    print(f"storage GB-month: {gb_months:.6f}", file=out)
    print(f"cost USD: {shown}", file=out)
    print(f"limit USD: {limit}", file=out)
    print(f"public access at {DOMAIN}: {'on' if enabled else 'off'}", file=out)
    print(f"dry run: {'yes' if dry_run else 'no'}", file=out)

    if decision == "disable":
        answer = request("PUT", path, {"enabled": False})
        if not isinstance(answer, dict) or answer.get("success") is not True:
            raise GuardError("PUT custom domain: answer has no success")
        if access_enabled(request("GET", path), "GET custom domain"):
            raise GuardError("PUT custom domain: public access is still on")

    print(f"decision: {decision}", file=out)
    output = env.get("GITHUB_OUTPUT")
    if output:
        with open(output, "a", encoding="utf-8") as f:
            f.write(f"decision={decision}\ncost={shown}\nlimit={limit}\ntime={iso(now)}\n")


def main(argv=None, env=None, request=None, now=None, out=None, err=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dry-run", action="store_true", help="read and compute, change nothing")
    parser.add_argument("--fixtures", metavar="DIR", help="read recorded API answers from DIR (implies --dry-run)")
    args = parser.parse_args(argv)
    try:
        run(
            args,
            os.environ if env is None else env,
            request,
            now or datetime.datetime.now(datetime.timezone.utc),
            out or sys.stdout,
        )
    except GuardError as exc:
        print(f"r2-cost-guard: error: {exc}", file=err or sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
