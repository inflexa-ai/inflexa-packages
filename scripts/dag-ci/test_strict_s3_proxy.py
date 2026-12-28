#!/usr/bin/env python3
"""Unit tests for scripts/dag-ci/strict_s3_proxy.py (D12, C280, CF13, CF19, KF42)."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))
import strict_s3_proxy as proxy  # noqa: E402


class StrictS3ProxyTests(unittest.TestCase):
    def test_repodata_put_requires_if_none_match_star_or_single_strong_quoted_etag(self) -> None:
        bucket = "inflexa-test"
        path = f"/{bucket}/noarch/repodata.json"
        host = "127.0.0.1:9000"

        # Valid preconditions pass.
        self.assertIsNone(proxy.check_strict_rules("PUT", path, host, bucket, None, "*"))
        self.assertIsNone(proxy.check_strict_rules("PUT", path, host, bucket, '"abc123"', None))

        # Invalid preconditions (missing, wildcard *, empty, weak W/"...", multi-ETag, malformed quotes) fail (CF13, CF19, KF42).
        for bad_im in (None, "", "*", '""', '"""', 'W/"abc"', '"a", "b"', '"a""b"', "abc"):
            reason = proxy.check_strict_rules("PUT", path, host, bucket, bad_im, None)
            self.assertIsNotNone(reason, f"expected rejection for If-Match={bad_im!r}")

    def test_a_put_of_a_shard_is_refused(self) -> None:
        for key in ("repodata_shards.msgpack.zst", "shards/0a.msgpack.zst"):
            reason = proxy.check_strict_rules("PUT", f"/b/noarch/{key}", "127.0.0.1:9000", "b", None, "*")
            self.assertIn("no shards", reason or "")
        path = "/b/ci-smoke/shards/noarch/repodata.json"
        self.assertIsNone(proxy.check_strict_rules("PUT", path, "127.0.0.1:9000", "b", None, "*"))

    def test_the_patch_of_the_index_is_not_write_once(self) -> None:
        for path, is_refused in (
            ("/b/noarch/patches/inflexa.conda", False),
            ("/b/ci/run1/noarch/patches/inflexa.conda", False),
            ("/b/noarch/inflexa.conda", True),
        ):
            reason = proxy.check_strict_rules("PUT", path, "127.0.0.1:9000", "b", None, None)
            self.assertEqual(reason is not None, is_refused, path)

    def test_the_index_before_the_marks_needs_a_precondition(self) -> None:
        path = "/b/noarch/repodata_from_packages.json"
        self.assertIsNotNone(proxy.check_strict_rules("PUT", path, "127.0.0.1:9000", "b", None, None))
        self.assertIsNone(proxy.check_strict_rules("PUT", path, "127.0.0.1:9000", "b", '"etag"', None))

    def test_source_put_requires_if_none_match_star(self) -> None:
        bucket = "inflexa-test"
        path = f"/{bucket}/noarch/a-1-0.source.tar.gz"
        self.assertIsNone(proxy.check_strict_rules("PUT", path, "127.0.0.1:9000", bucket, None, "*"))
        for if_match in (None, '"etag"'):
            self.assertIsNotNone(proxy.check_strict_rules("PUT", path, "127.0.0.1:9000", bucket, if_match, None))

    def test_a_fault_applies_to_the_first_matching_requests_only(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "faults"
            faults = proxy.Faults(path)
            self.assertIsNone(faults.take("PUT", "/b/README.txt"))
            path.write_text("PUT README.txt 403 2\nGET .source.tar.gz reset 1\n", encoding="utf-8")
            self.assertIsNone(faults.take("GET", "/b/README.txt"))
            self.assertIsNone(faults.take("PUT", "/b/noarch/a-1-0.source.tar.gz"))
            self.assertEqual([faults.take("PUT", "/b/README.txt?x=1") for _ in range(3)], ["403", "403", None])
            self.assertEqual(faults.take("GET", "/b/noarch/a-1-0.source.tar.gz"), "reset")
            self.assertIsNone(faults.take("GET", "/b/noarch/a-1-0.source.tar.gz"))

    def test_conda_put_requires_if_none_match_star_and_path_style(self) -> None:
        bucket = "inflexa-test"
        self.assertIsNone(
            proxy.check_strict_rules("PUT", f"/{bucket}/noarch/a-1-0.conda", "127.0.0.1:9000", bucket, None, "*")
        )
        self.assertIsNotNone(
            proxy.check_strict_rules("PUT", f"/{bucket}/noarch/a-1-0.conda", "127.0.0.1:9000", bucket, '"etag"', None)
        )
        self.assertIsNotNone(
            proxy.check_strict_rules("GET", f"/{bucket}/noarch/repodata.json", f"{bucket}.localhost:9000", bucket, None, None)
        )
        self.assertIsNotNone(
            proxy.check_strict_rules("GET", "/other-bucket/noarch/repodata.json", "127.0.0.1:9000", bucket, None, None)
        )


if __name__ == "__main__":
    unittest.main()
