#!/usr/bin/env python3
"""Strict local S3 reverse proxy (C280) for testing `scripts/dag-ci/publish.sh`.

Fronts a real local MinIO instance and enforces invariants strictly harder than
S3/R2 (never looser):
  1. Path-style addressing only (`/<bucket>/...`); rejects virtual-host Host headers.
  2. Every `.conda` and `.source.tar.gz` `PUT` MUST carry `If-None-Match: *` (atomic write-once),
     except the patch of the index, `noarch/patches/inflexa.conda`.
  3. Every repodata `PUT` (`REPODATA_BASENAMES`) MUST carry either
     `If-None-Match: *` or a single strong quoted ETag in `If-Match` (`^"[^"]+"$`).
     A `PUT` of a CEP-16 shard or of the index of the shards is refused.
  4. Records every request (accepted or rejected) as JSONL to `--log-file`.

A line `<method> <path suffix> <fault> <count>` of `--faults-file` gives a fault to the first
`<count>` requests that match it. The fault is an HTTP status, which the store does not see,
`reset`: the store gets the request, and the client gets no answer, `cut`: the client gets half of
the body, `signature`: the store gets a wrong signature, or `<n>s`: the store gets the request after <n>
seconds.
"""

from __future__ import annotations

import argparse
import http.client
import http.server
import json
import posixpath
import re
import signal
import sys
import threading
import time
import urllib.parse
from collections import Counter
from pathlib import Path

REPODATA_BASENAMES = {
    "repodata.json",
    "repodata.json.zst",
    "repodata_from_packages.json",
}
SHARD_RE = re.compile(r"/(noarch|linux-64|linux-aarch64)/shards/")
STRONG_ETAG_RE = re.compile(r'^"[^"]+"$')


def check_strict_rules(
    method: str,
    raw_path: str,
    host_header: str,
    bucket: str,
    if_match: str | None,
    if_none_match: str | None,
) -> str | None:
    """Return a rejection reason string, or None when the request obeys all rules."""
    host_only = host_header.split(":", 1)[0].strip().lower()
    if host_only.startswith(f"{bucket.lower()}."):
        return f"virtual-host addressing rejected for bucket {bucket!r}"

    path_only = urllib.parse.urlsplit(raw_path).path
    if not (path_only == f"/{bucket}" or path_only.startswith(f"/{bucket}/")):
        return f"non-path-style request path rejected: {path_only!r}"

    if method == "PUT":
        base = posixpath.basename(path_only)
        # Each publication with a new mark writes the patch of the index again.
        if base.endswith((".conda", ".source.tar.gz")) and not path_only.endswith("/noarch/patches/inflexa.conda"):
            if (if_none_match or "").strip() != "*":
                return f"missing required If-None-Match: * on write-once PUT ({path_only})"
        elif base == "repodata_shards.msgpack.zst" or SHARD_RE.search(path_only):
            return f"the channel has no shards ({path_only})"
        elif base in REPODATA_BASENAMES:
            has_inm = (if_none_match or "").strip() == "*"
            im_val = (if_match or "").strip()
            # Reject wildcard `If-Match: *`, weak `W/"..."`, and multi-ETag lists; require
            # one strong quoted ETag (CF13, CF19, KF42).
            has_specific_im = bool(STRONG_ETAG_RE.match(im_val))
            if not (has_inm or has_specific_im):
                return (
                    f"missing required specific ETag precondition (quoted If-Match or If-None-Match: *) "
                    f"on repodata PUT ({path_only})"
                )
    return None


class Faults:
    def __init__(self, path: Path | None) -> None:
        self._path = path
        self._used: Counter[str] = Counter()
        self._lock = threading.Lock()

    def take(self, method: str, raw_path: str) -> str | None:
        if self._path is None or not self._path.exists():
            return None
        path_only = urllib.parse.urlsplit(raw_path).path
        with self._lock:
            for line in self._path.read_text(encoding="utf-8").splitlines():
                line_method, suffix, fault, count = line.split()
                if method == line_method and path_only.endswith(suffix) and self._used[line] < int(count):
                    self._used[line] += 1
                    return fault
        return None


def make_handler(
    upstream_host: str,
    upstream_port: int,
    bucket: str,
    log_file: Path,
    log_lock: threading.Lock,
    faults: Faults,
) -> type[http.server.BaseHTTPRequestHandler]:
    class StrictS3Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def _record(
            self,
            status: int,
            rejected_reason: str | None,
        ) -> None:
            entry = {
                "method": self.command,
                "path": self.path,
                "host": self.headers.get("Host", ""),
                "if_match": self.headers.get("If-Match"),
                "if_none_match": self.headers.get("If-None-Match"),
                "status": status,
                "rejected_reason": rejected_reason,
            }
            line = json.dumps(entry, sort_keys=True) + "\n"
            with log_lock:
                with log_file.open("a", encoding="utf-8") as fh:
                    fh.write(line)

        def _read_request_body(self) -> bytes:
            te = (self.headers.get("Transfer-Encoding") or "").lower()
            if "chunked" in te:
                chunks: list[bytes] = []
                while True:
                    size_line = self.rfile.readline()
                    if not size_line:
                        break
                    size = int(size_line.split(b";", 1)[0].strip(), 16)
                    if size == 0:
                        self.rfile.readline()
                        break
                    chunks.append(self.rfile.read(size))
                    self.rfile.readline()
                return b"".join(chunks)
            cl = self.headers.get("Content-Length")
            if cl is None:
                return b""
            return self.rfile.read(int(cl))

        def _handle(self) -> None:
            body = self._read_request_body()
            reason = check_strict_rules(
                self.command,
                self.path,
                self.headers.get("Host", ""),
                bucket,
                self.headers.get("If-Match"),
                self.headers.get("If-None-Match"),
            )
            status = 400
            fault = faults.take(self.command, self.path) if reason is None else None
            if fault is not None and fault.isdigit():
                status, reason = int(fault), "fault of the test"
            elif fault is not None and fault.endswith("s"):
                time.sleep(int(fault.removesuffix("s")))
            if reason is not None:
                payload = (reason + "\n").encode("utf-8")
                self._record(status, reason)
                self.send_response(status)
                self.send_header("Content-Type", "text/plain; charset=utf-8")
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("Connection", "close")
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(payload)
                return

            conn = http.client.HTTPConnection(upstream_host, upstream_port, timeout=60)
            try:
                forward_headers: dict[str, str] = {}
                for k, v in self.headers.items():
                    kl = k.lower()
                    if kl in ("connection", "transfer-encoding", "proxy-connection"):
                        continue
                    forward_headers[k] = v
                if fault == "signature":
                    forward_headers["Authorization"] = re.sub(
                        r"Signature=\w+", "Signature=" + "0" * 64, forward_headers["Authorization"]
                    )
                if body or self.command in ("PUT", "POST"):
                    forward_headers["Content-Length"] = str(len(body))
                conn.request(self.command, self.path, body=body, headers=forward_headers)
                resp = conn.getresponse()
                resp_body = b"" if self.command == "HEAD" else resp.read()
                self._record(resp.status, None)
                if fault == "reset":
                    self.close_connection = True
                    return

                self.send_response(resp.status, resp.reason)
                for k, v in resp.getheaders():
                    kl = k.lower()
                    if kl in ("connection", "transfer-encoding", "content-length"):
                        continue
                    self.send_header(k, v)
                if self.command == "HEAD":
                    cl_header = resp.getheader("Content-Length")
                    if cl_header is not None:
                        self.send_header("Content-Length", cl_header)
                else:
                    self.send_header("Content-Length", str(len(resp_body)))
                self.send_header("Connection", "close")
                self.end_headers()
                if self.command != "HEAD" and resp_body:
                    self.wfile.write(resp_body[: len(resp_body) // 2] if fault == "cut" else resp_body)
            finally:
                conn.close()

        do_GET = _handle
        do_HEAD = _handle
        do_PUT = _handle
        do_POST = _handle
        do_DELETE = _handle

        def log_message(self, format: str, *args: object) -> None:
            return

    return StrictS3Handler


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Strict S3 ETag/path-style reverse proxy.")
    parser.add_argument("--upstream", required=True, help="e.g. http://127.0.0.1:9000")
    parser.add_argument("--bucket", required=True)
    parser.add_argument("--log-file", required=True, type=Path)
    parser.add_argument("--faults-file", type=Path, default=None)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--port-file", type=Path, default=None)
    args = parser.parse_args(argv)

    parsed = urllib.parse.urlsplit(args.upstream)
    if parsed.scheme != "http" or not parsed.hostname or parsed.port is None:
        print("error: --upstream must be http://<host>:<port>", file=sys.stderr)
        return 2

    args.log_file.parent.mkdir(parents=True, exist_ok=True)
    args.log_file.touch(exist_ok=True)

    handler = make_handler(
        parsed.hostname,
        parsed.port,
        args.bucket,
        args.log_file,
        threading.Lock(),
        Faults(args.faults_file),
    )
    server = http.server.ThreadingHTTPServer(("127.0.0.1", args.port), handler)
    actual_port = server.server_address[1]
    if args.port_file is not None:
        args.port_file.write_text(f"{actual_port}\n", encoding="utf-8")

    def stop(_signum: int, _frame: object) -> None:
        threading.Thread(target=server.shutdown, daemon=True).start()

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    try:
        server.serve_forever()
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
