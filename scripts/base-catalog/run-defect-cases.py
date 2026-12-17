#!/usr/bin/env python3
"""Bounded parallel runner for base-catalog SquashFS defect cases (stdlib-only).

Runs defect cases over a shared read-only unpacked base tree using per-case
overlayfs mounts, zstd level 1 repacking, isolated process groups, lock-free
signal cancellation with shared deadlines, mountpoint-verified unmount cleanup,
and fail-closed exit-code accounting.
"""

from __future__ import annotations

import argparse
import concurrent.futures
from dataclasses import dataclass
import hashlib
import json
import math
import os
import pathlib
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time
from typing import Callable

MAX_WORKERS_LIMIT = 4
_OCTAL_ESCAPE_RE = re.compile(r"\\([0-7]{3})")


def usage() -> None:
    print(
        "usage:\n"
        "  run-defect-cases.py --fingerprint <dir>\n"
        "  run-defect-cases.py --assert-no-mounts-under <dir>\n"
        "  run-defect-cases.py --cases <jsonl> --work <dir> --base-tree <dir>"
        " --helpers <dir> --check-script <path> --builder <image> --runtime <image>"
        " --arch <amd64|arm64> --version <ver> --lock <pixi.lock>"
        " [--max-workers <1..4>] [--grace-seconds <sec>]",
        file=sys.stderr,
    )
    sys.exit(2)


def _unescape_mount_path(raw: str) -> str:
    return _OCTAL_ESCAPE_RE.sub(lambda m: chr(int(m.group(1), 8)), raw)


def _mountinfo_targets(
    mountinfo_path: pathlib.Path = pathlib.Path("/proc/self/mountinfo"),
) -> set[str]:
    lines = [line for line in mountinfo_path.read_text().splitlines() if line]
    if not lines:
        raise ValueError(f"empty mountinfo: {mountinfo_path}")
    targets: set[str] = set()
    for line in lines:
        parts = line.split(" ")
        if len(parts) < 7 or "-" not in parts[6:]:
            raise ValueError(f"malformed mountinfo line: {line!r}")
        targets.add(_unescape_mount_path(parts[4]))
    return targets


def has_mounts_under(
    root: pathlib.Path,
    mountinfo_path: pathlib.Path = pathlib.Path("/proc/self/mountinfo"),
) -> bool:
    """Return True if any mount in mountinfo is at or beneath root (resolved via realpath)."""
    resolved = os.path.realpath(str(root))
    prefix = "/" if resolved == "/" else resolved + "/"
    return any(
        target == resolved or target.startswith(prefix)
        for target in _mountinfo_targets(mountinfo_path)
    )


def fingerprint_tree(root: pathlib.Path) -> str:
    """Compute a deterministic SHA-256 over paths, types, inodes, hardlinks, modes, sizes, times, and symlink targets."""
    digest = hashlib.sha256()

    def walk(directory: pathlib.Path) -> None:
        rel_dir = os.path.relpath(directory, root)
        dir_st = os.lstat(directory)
        digest.update(
            f"D\t{rel_dir}\t{dir_st.st_mode}\t{dir_st.st_ino}\t{dir_st.st_nlink}"
            f"\t{dir_st.st_mtime_ns}\t{dir_st.st_ctime_ns}\n".encode()
        )
        with os.scandir(directory) as handle:
            entries = sorted(handle, key=lambda e: e.name)
        for entry in entries:
            path = pathlib.Path(entry.path)
            rel = os.path.relpath(path, root)
            st = os.lstat(path)
            if stat.S_ISLNK(st.st_mode):
                target = os.readlink(path)
                digest.update(
                    f"L\t{rel}\t{st.st_mode}\t{st.st_ino}\t{st.st_nlink}\t{st.st_ctime_ns}\t{target}\n".encode()
                )
            elif stat.S_ISDIR(st.st_mode):
                walk(path)
            else:
                digest.update(
                    f"F\t{rel}\t{st.st_mode}\t{st.st_ino}\t{st.st_nlink}\t{st.st_size}"
                    f"\t{st.st_mtime_ns}\t{st.st_ctime_ns}\n".encode()
                )

    walk(root)
    return digest.hexdigest()


class CancelledError(RuntimeError):
    pass


class CaseTimeoutError(RuntimeError):
    def __init__(self, timeout: float, stdout: str, stderr: str) -> None:
        super().__init__(f"timed out after {timeout:.1f}s")
        self.stdout = stdout
        self.stderr = stderr


def _to_text(value: str | bytes | None) -> str:
    if value is None:
        return ""
    if isinstance(value, bytes):
        return value.decode("utf-8", errors="replace")
    return value


def _pgid_alive(pgid: int) -> bool:
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        # EPERM means at least one process exists in pgid that we cannot signal.
        return True


def _signal_pgid(pgid: int, sig: int) -> None:
    try:
        os.killpg(pgid, sig)
    except ProcessLookupError:
        pass


def terminate_pgids(
    pgids: list[int],
    grace_seconds: float,
    procs: list[subprocess.Popen[str]] | None = None,
) -> bool:
    """Send SIGTERM to all process groups, wait up to one shared deadline, then SIGKILL survivors."""
    def _reap() -> None:
        if procs:
            for proc in procs:
                proc.poll()

    _reap()
    live = [p for p in pgids if _pgid_alive(p)]
    if not live:
        return True
    for pgid in live:
        try:
            _signal_pgid(pgid, signal.SIGTERM)
        except PermissionError:
            pass
    deadline = time.monotonic() + max(0.0, grace_seconds)
    while live and time.monotonic() < deadline:
        time.sleep(0.05)
        _reap()
        live = [p for p in live if _pgid_alive(p)]
    if live:
        for pgid in live:
            try:
                _signal_pgid(pgid, signal.SIGKILL)
            except PermissionError:
                pass
        kill_deadline = time.monotonic() + 1.0
        while live and time.monotonic() < kill_deadline:
            time.sleep(0.05)
            _reap()
            live = [p for p in live if _pgid_alive(p)]
    return not live


class ProcessTracker:
    """Tracks active session-leader subprocesses with lock-free signal wakeups and shared-deadline cancellation."""

    def __init__(self, grace_seconds: float = 4.0) -> None:
        self._lock = threading.Lock()
        self._active: set[int] = set()
        self._cleanup_active: set[int] = set()
        self.surviving_pgids: set[int] = set()
        self.cancelled = threading.Event()
        self.cancel_signal: int | None = None
        self._cancel_deadline: float | None = None
        self._cleanup_deadline: float | None = None
        self._cleanup_expired = threading.Event()
        self.grace_seconds = grace_seconds
        self._r_fd, self._w_fd = os.pipe()
        os.set_blocking(self._w_fd, False)
        self._stop_event = threading.Event()
        self._closed = False
        self._cancel_thread = threading.Thread(target=self._cancel_loop, daemon=True)
        self._cancel_thread.start()

    def notify_signal_lockfree(self, signum: int) -> None:
        """Async-signal-safe wakeup called from Python signal handler (no locks, no thread creation)."""
        try:
            os.write(self._w_fd, bytes([signum & 0xFF]))
        except OSError:
            pass

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        self._stop_event.set()
        try:
            os.write(self._w_fd, b"\x00")
        except OSError:
            pass
        self._cancel_thread.join(timeout=1.0)
        for fd in (self._r_fd, self._w_fd):
            try:
                os.close(fd)
            except OSError:
                pass

    def _cancel_loop(self) -> None:
        try:
            data = os.read(self._r_fd, 1)
        except OSError:
            return
        if not data or data[0] == 0:
            return
        signum = data[0]
        grace = max(0.0, self.grace_seconds)
        cleanup_budget = min(max(grace, 0.5), 4.0)
        now = time.monotonic()
        with self._lock:
            if self.cancel_signal is None:
                self.cancel_signal = signum
            self._cancel_deadline = now + grace
            self._cleanup_deadline = self._cancel_deadline + cleanup_budget
            self.cancelled.set()
            pgids = list(self._active)
        for pgid in pgids:
            try:
                _signal_pgid(pgid, signal.SIGTERM)
            except PermissionError:
                pass
        deadline = self._cancel_deadline
        while deadline is not None and time.monotonic() < deadline:
            with self._lock:
                pgids = list(self._active)
            if not any(_pgid_alive(p) for p in pgids):
                break
            if self._stop_event.wait(0.05):
                return
        with self._lock:
            pgids = list(self._active)
        for pgid in pgids:
            try:
                _signal_pgid(pgid, signal.SIGKILL)
            except PermissionError:
                pass

        cleanup_deadline = self._cleanup_deadline
        while cleanup_deadline is not None and time.monotonic() < cleanup_deadline:
            if self._stop_event.wait(0.05):
                return
        with self._lock:
            cleanup_pgids = list(self._cleanup_active)
        if not cleanup_pgids:
            return
        self._cleanup_expired.set()
        for pgid in cleanup_pgids:
            try:
                _signal_pgid(pgid, signal.SIGTERM)
            except PermissionError:
                pass
        esc_deadline = time.monotonic() + min(0.5, grace)
        while time.monotonic() < esc_deadline:
            with self._lock:
                cleanup_pgids = list(self._cleanup_active)
            if not any(_pgid_alive(p) for p in cleanup_pgids):
                return
            if self._stop_event.wait(0.05):
                return
        with self._lock:
            cleanup_pgids = list(self._cleanup_active)
        for pgid in cleanup_pgids:
            try:
                _signal_pgid(pgid, signal.SIGKILL)
            except PermissionError:
                pass

    def _remaining_grace(self) -> float:
        deadline = self._cancel_deadline
        if deadline is None:
            return self.grace_seconds
        return max(0.0, deadline - time.monotonic())

    def run(
        self,
        cmd: list[str],
        *,
        env: dict[str, str] | None = None,
        timeout: float | None = None,
        on_start: Callable[[int], None] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        with self._lock:
            if self.cancelled.is_set():
                raise CancelledError("cancelled before start")
            proc = subprocess.Popen(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                start_new_session=True,
                env=env,
            )
            self._active.add(proc.pid)
        if on_start is not None:
            on_start(proc.pid)
        timed_out = False
        try:
            try:
                out, err = proc.communicate(timeout=timeout)
            except subprocess.TimeoutExpired as exc:
                timed_out = True
                if not terminate_pgids([proc.pid], self.grace_seconds, [proc]):
                    with self._lock:
                        self.surviving_pgids.add(proc.pid)
                try:
                    out, err = proc.communicate(timeout=1.0)
                except subprocess.TimeoutExpired:
                    out = _to_text(exc.stdout)
                    err = _to_text(exc.stderr)
                raise CaseTimeoutError(timeout or 0.0, out, err) from exc
            if self.cancelled.is_set():
                raise CancelledError("cancelled during run")
            return subprocess.CompletedProcess(cmd, proc.returncode, out, err)
        finally:
            if not timed_out:
                proc.poll()
                if _pgid_alive(proc.pid):
                    grace = self._remaining_grace() if self.cancelled.is_set() else self.grace_seconds
                    if not terminate_pgids([proc.pid], grace, [proc]):
                        with self._lock:
                            self.surviving_pgids.add(proc.pid)
            with self._lock:
                self._active.discard(proc.pid)

    def run_helper(
        self,
        cmd: list[str],
        *,
        timeout: float = 30.0,
        allow_when_cancelled: bool = False,
    ) -> subprocess.CompletedProcess[str]:
        """Run a host helper in its own session with LC_ALL=C under shared cancellation deadlines."""
        helper_env = os.environ.copy()
        helper_env["LC_ALL"] = "C"
        if not allow_when_cancelled:
            return self.run(cmd, env=helper_env, timeout=timeout)

        with self._lock:
            cleanup_deadline = self._cleanup_deadline
            if cleanup_deadline is not None:
                remaining = cleanup_deadline - time.monotonic()
                if remaining <= 0:
                    raise RuntimeError(f"helper {cmd[0]} skipped: shared cleanup deadline exceeded")
                eff_timeout = min(timeout, remaining)
            else:
                eff_timeout = timeout
            proc = subprocess.Popen(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                start_new_session=True,
                env=helper_env,
            )
            self._cleanup_active.add(proc.pid)

        timed_out = False
        try:
            try:
                out, err = proc.communicate(timeout=eff_timeout)
            except subprocess.TimeoutExpired as exc:
                timed_out = True
                grace_cap = 0.5 if self.cancelled.is_set() else 2.0
                helper_grace = min(grace_cap, max(0.0, self.grace_seconds))
                if not terminate_pgids([proc.pid], helper_grace, [proc]):
                    with self._lock:
                        self.surviving_pgids.add(proc.pid)
                try:
                    proc.communicate(timeout=1.0)
                except subprocess.TimeoutExpired:
                    pass
                raise RuntimeError(f"helper {cmd[0]} timed out after {eff_timeout:.1f}s") from exc
            if self._cleanup_expired.is_set() and proc.returncode != 0:
                raise RuntimeError(
                    f"helper {cmd[0]} killed at shared cleanup deadline (exit {proc.returncode})"
                )
            return subprocess.CompletedProcess(cmd, proc.returncode, out, err)
        finally:
            if not timed_out:
                proc.poll()
                if _pgid_alive(proc.pid):
                    grace_cap = 0.5 if self.cancelled.is_set() else 2.0
                    helper_grace = min(grace_cap, max(0.0, self.grace_seconds))
                    if not terminate_pgids([proc.pid], helper_grace, [proc]):
                        with self._lock:
                            self.surviving_pgids.add(proc.pid)
            with self._lock:
                self._cleanup_active.discard(proc.pid)


def _run_host_helper(
    cmd: list[str],
    timeout: float = 30.0,
    *,
    tracker: ProcessTracker | None = None,
    allow_when_cancelled: bool = False,
) -> subprocess.CompletedProcess[str]:
    """Run a host helper through ProcessTracker with LC_ALL=C and bounded timeout."""
    if tracker is not None:
        return tracker.run_helper(cmd, timeout=timeout, allow_when_cancelled=allow_when_cancelled)
    local_tracker = ProcessTracker(grace_seconds=2.0)
    try:
        return local_tracker.run_helper(cmd, timeout=timeout, allow_when_cancelled=allow_when_cancelled)
    finally:
        local_tracker.close()


def default_mount_overlay(
    lower: pathlib.Path,
    upper: pathlib.Path,
    owork: pathlib.Path,
    merged: pathlib.Path,
    tracker: ProcessTracker | None = None,
) -> subprocess.CompletedProcess[str]:
    return _run_host_helper(
        [
            "mount",
            "-t",
            "overlay",
            "overlay",
            "-o",
            f"lowerdir={lower},upperdir={upper},workdir={owork}",
            str(merged),
        ],
        timeout=30.0,
        tracker=tracker,
        allow_when_cancelled=False,
    )


def default_is_mountpoint(
    path: pathlib.Path,
    tracker: ProcessTracker | None = None,
    *,
    mountinfo_path: pathlib.Path = pathlib.Path("/proc/self/mountinfo"),
) -> bool:
    del tracker
    if path.is_symlink() or not path.is_dir():
        return False
    resolved = os.path.realpath(str(path))
    return resolved in _mountinfo_targets(mountinfo_path)


def default_umount(
    path: pathlib.Path,
    tracker: ProcessTracker | None = None,
) -> subprocess.CompletedProcess[str]:
    return _run_host_helper(
        ["umount", str(path)],
        timeout=30.0,
        tracker=tracker,
        allow_when_cancelled=True,
    )


def default_remove_container(
    name: str,
    tracker: ProcessTracker | None = None,
) -> tuple[bool, str]:
    try:
        res = _run_host_helper(
            ["docker", "rm", "-f", name],
            timeout=10.0,
            tracker=tracker,
            allow_when_cancelled=True,
        )
    except (OSError, RuntimeError) as exc:
        return (False, f"container removal failed for {name}: {exc}")
    if res.returncode == 0:
        return (True, "")
    combined = ((res.stderr or "") + (res.stdout or "")).strip()
    if "No such container" in combined:
        # --rm can remove the container before docker rm -f runs after cancellation.
        return (True, "")
    return (False, f"docker rm -f {name} exited {res.returncode}: {combined}")


def default_repack_cmd(
    helpers_dir: pathlib.Path,
    merged_dir: pathlib.Path,
    out_dir: pathlib.Path,
    mutation: str,
    version: str,
    arch: str,
    builder: str,
    container_name: str,
) -> list[str]:
    return [
        "docker",
        "run",
        "--rm",
        "--init",
        "--name",
        container_name,
        "--network",
        "none",
        "--mount",
        f"type=bind,source={helpers_dir},target=/w,readonly",
        "--mount",
        f"type=bind,source={merged_dir},target=/work/x",
        "--mount",
        f"type=bind,source={out_dir},target=/out",
        "--env",
        f"VERSION={version}",
        "--env",
        f"ARCH={arch}",
        builder,
        "bash",
        "-euo",
        "pipefail",
        "-c",
        (
            'name="base-catalog-${VERSION}-${ARCH}.sqfs"\n'
            "cd /work/x\n"
            'eval "$1"\n'
            "cd /\n"
            'mksquashfs /work/x "/out/${name}" -noappend -no-recovery -no-progress -quiet -exit-on-error '
            "-comp zstd -Xcompression-level 1 -all-root -mkfs-time 0 -all-time 0 -no-xattrs\n"
            "cd /out\n"
            'sha256sum "${name}" >"${name}.sha256"\n'
        ),
        "bash",
        mutation,
    ]


def default_check_cmd(
    check_script: pathlib.Path,
    mutant_path: pathlib.Path,
    builder: str,
    runtime: str,
    arch: str,
    version: str,
    lock: pathlib.Path,
) -> list[str]:
    return [
        str(check_script),
        "--image",
        str(mutant_path),
        "--builder",
        builder,
        "--runtime",
        runtime,
        "--arch",
        arch,
        "--version",
        version,
        "--lock",
        str(lock),
    ]


@dataclass(frozen=True)
class RunnerOpts:
    mount_overlay: Callable[
        [pathlib.Path, pathlib.Path, pathlib.Path, pathlib.Path, ProcessTracker | None],
        subprocess.CompletedProcess[str],
    ] = default_mount_overlay
    is_mountpoint: Callable[[pathlib.Path, ProcessTracker | None], bool] = default_is_mountpoint
    umount: Callable[[pathlib.Path, ProcessTracker | None], subprocess.CompletedProcess[str]] = default_umount
    repack_cmd: Callable[
        [pathlib.Path, pathlib.Path, pathlib.Path, str, str, str, str, str], list[str]
    ] = default_repack_cmd
    check_cmd: Callable[
        [pathlib.Path, pathlib.Path, str, str, str, str, pathlib.Path], list[str]
    ] = default_check_cmd
    remove_container: Callable[[str, ProcessTracker | None], tuple[bool, str]] = default_remove_container
    grace_seconds: float = 4.0
    default_timeout: float = 300.0
    timing: bool = False


@dataclass
class CaseResult:
    stdout: str
    stderr: str
    failures: int


def validate_cases(cases: list[dict], *, default_timeout: float = 300.0) -> None:
    """Validate loaded JSONL cases fail-closed before running any worker."""
    if not cases:
        raise ValueError("cases list is empty")
    seen_labels: set[str] = set()
    for idx, case in enumerate(cases, start=1):
        if not isinstance(case, dict):
            raise ValueError(f"case {idx} is not a JSON object")
        label = case.get("label")
        if not isinstance(label, str) or not label or "\n" in label:
            raise ValueError(f"case {idx} has an invalid label")
        if label in seen_labels:
            raise ValueError(f"duplicate case label: {label}")
        seen_labels.add(label)
        mutation = case.get("mutation")
        if not isinstance(mutation, str) or not mutation:
            raise ValueError(f"case '{label}' has an empty mutation")
        if "timeout" in case:
            raw_timeout = case["timeout"]
            if isinstance(raw_timeout, bool) or not isinstance(raw_timeout, (int, float)):
                raise ValueError(f"case '{label}' has non-numeric timeout: {raw_timeout!r}")
            if not math.isfinite(raw_timeout) or raw_timeout <= 0 or raw_timeout > default_timeout:
                raise ValueError(
                    f"case '{label}' has out-of-range timeout: {raw_timeout!r} "
                    f"(must be 0 < timeout <= {default_timeout})"
                )
        kind = case.get("kind", "defect")
        if kind == "defect":
            checks = case.get("checks")
            if not isinstance(checks, list) or not checks:
                raise ValueError(f"case '{label}' has an empty checks list")
            for chk in checks:
                if not isinstance(chk, dict):
                    raise ValueError(f"case '{label}' has a non-object check")
                name = chk.get("name")
                want_rc = chk.get("want_rc")
                want_text = chk.get("want_text")
                if not isinstance(name, str) or not name:
                    raise ValueError(f"case '{label}' has an invalid check name")
                if type(want_rc) is not int:
                    raise ValueError(f"case '{label}' check '{name}' has non-int want_rc")
                if not isinstance(want_text, str) or not want_text:
                    raise ValueError(f"case '{label}' check '{name}' has empty want_text")
        elif kind == "probe":
            if not isinstance(case.get("probe_target"), str) or not case["probe_target"]:
                raise ValueError(f"case '{label}' has no probe_target")
        elif kind == "stops_at":
            if not isinstance(case.get("want_text"), str) or not case["want_text"]:
                raise ValueError(f"case '{label}' has no want_text")
        else:
            raise ValueError(f"case '{label}' has unknown kind '{kind}'")


def unmount_tree(
    case_dir: pathlib.Path,
    opts: RunnerOpts,
    tracker: ProcessTracker | None = None,
) -> tuple[bool, str]:
    """Unmount all mounted paths under case_dir/tmp/* and case_dir/merged."""
    errors: list[str] = []
    candidates: list[pathlib.Path] = []
    tmp_dir = case_dir / "tmp"
    if tmp_dir.is_dir():
        candidates.extend(sorted(tmp_dir.iterdir()))
    candidates.append(case_dir / "merged")
    for mnt in candidates:
        try:
            is_mnt = opts.is_mountpoint(mnt, tracker)
        except Exception as exc:  # noqa: BLE001 — fail closed if mountpoint probe errors
            errors.append(f"left mounted: {mnt}: mountpoint probe failed: {exc}")
            continue
        if is_mnt:
            try:
                res = opts.umount(mnt, tracker)
                still_mounted = res.returncode != 0 or opts.is_mountpoint(mnt, tracker)
                detail = (res.stderr or res.stdout or "").strip()
            except Exception as exc:  # noqa: BLE001 — fail closed if umount errors
                still_mounted = True
                detail = str(exc)
            if still_mounted:
                msg = f"left mounted: {mnt}" + (f": {detail}" if detail else "")
                errors.append(msg)
    return (len(errors) == 0, "".join(f"{line}\n" for line in errors))


def _tail20(text: str) -> str:
    lines = text.splitlines()
    return "\n".join(lines[-20:]) + ("\n" if lines else "")


def _assert_output(
    name: str, rc: int, buf: str, want_rc: int, want_text: str, out: list[str], err: list[str]
) -> int:
    if rc == want_rc and want_text in buf:
        out.append(f"ok: {name}\n")
        return 0
    err.append(f"FAIL: {name}: exit {rc}, expected {want_rc} and '{want_text}':\n")
    err.append(_tail20(buf))
    return 1


def run_one_case(
    case: dict,
    case_dir: pathlib.Path,
    case_idx: int,
    *,
    base_tree: pathlib.Path,
    helpers_dir: pathlib.Path,
    check_script: pathlib.Path,
    builder: str,
    runtime: str,
    arch: str,
    version: str,
    lock: pathlib.Path,
    tracker: ProcessTracker,
    opts: RunnerOpts,
) -> CaseResult:
    label = str(case["label"])
    kind = str(case.get("kind", "defect"))
    mutation = str(case["mutation"])
    if tracker.cancelled.is_set():
        return CaseResult("", f"FAIL: {label}: cancelled before start\n", 1)

    out: list[str] = []
    err: list[str] = []
    failures = 0
    cleanup_ok = True
    mounts_cleaned = False
    repack_needs_rm = False
    container_name = f"inflexa-repack-{os.getpid()}-{case_dir.parent.name}-{case_idx}"
    t0 = time.monotonic()

    upper = case_dir / "upper"
    owork = case_dir / "owork"
    merged = case_dir / "merged"
    out_dir = case_dir / "out"
    tmp_dir = case_dir / "tmp"
    mutant = out_dir / f"base-catalog-{version}-{arch}.sqfs"

    for d in (upper, owork, merged, out_dir, tmp_dir):
        d.mkdir(parents=True, exist_ok=True)

    try:
        mres = opts.mount_overlay(base_tree, upper, owork, merged, tracker)
        if mres.returncode != 0:
            detail = (mres.stderr or mres.stdout or "").strip()
            err.append(f"FAIL: {label}: overlay mount failed (exit {mres.returncode}): {detail}\n")
            failures += 1
        else:
            rcmd = opts.repack_cmd(
                helpers_dir, merged, out_dir, mutation, version, arch, builder, container_name
            )
            repack_launched = False

            def _mark_repack_launched(_pid: int) -> None:
                nonlocal repack_launched
                repack_launched = True

            try:
                rres = tracker.run(rcmd, timeout=opts.default_timeout, on_start=_mark_repack_launched)
            except (CancelledError, CaseTimeoutError):
                if repack_launched:
                    repack_needs_rm = True
                raise
            if rres.returncode != 0:
                repack_needs_rm = True
                combined = (rres.stdout or "") + (rres.stderr or "")
                err.append(f"FAIL: {label}: repack exited {rres.returncode}:\n{_tail20(combined)}")
                failures += 1
            else:
                ok_umount, umount_err = unmount_tree(case_dir, opts, tracker)
                if not ok_umount:
                    err.append(f"FAIL: {label}: {umount_err}")
                    cleanup_ok = False
                    mounts_cleaned = True
                    failures += 1
                else:
                    for d in (upper, owork, merged):
                        if d.exists():
                            shutil.rmtree(d)

                    env = os.environ.copy()
                    env["TMPDIR"] = str(tmp_dir)
                    ccmd = opts.check_cmd(check_script, mutant, builder, runtime, arch, version, lock)
                    case_timeout = float(
                        case.get("timeout", 120.0 if kind == "stops_at" else opts.default_timeout)
                    )
                    cres = tracker.run(ccmd, env=env, timeout=case_timeout)
                    combined = (cres.stdout or "") + (cres.stderr or "")

                    if kind == "defect":
                        for chk in case["checks"]:
                            failures += _assert_output(
                                chk["name"],
                                cres.returncode,
                                combined,
                                int(chk["want_rc"]),
                                str(chk["want_text"]),
                                out,
                                err,
                            )
                    elif kind == "probe":
                        probe_target = pathlib.Path(str(case["probe_target"]))
                        expected_re = re.compile(
                            r"^FAIL: the loop mount is read-only: the probe exited 3: "
                            r"the image holds an entry at the path of the write probe",
                            re.MULTILINE,
                        )
                        if cres.returncode == 1 and not probe_target.exists() and expected_re.search(combined):
                            out.append(f"ok: {label}\n")
                        else:
                            err.append(
                                f"FAIL: {label}: exit {cres.returncode}, "
                                f"probe_target_exists={probe_target.exists()}:\n{_tail20(combined)}"
                            )
                            failures += 1
                    elif kind == "stops_at":
                        want_text = str(case["want_text"])
                        ok_count = len(re.findall(r"^ok:", combined, re.MULTILINE))
                        fail_count = len(re.findall(r"^FAIL:", combined, re.MULTILINE))
                        fail_match = re.search(rf"^FAIL: .*{re.escape(want_text)}", combined, re.MULTILINE)
                        if cres.returncode == 1 and ok_count == 1 and fail_count == 1 and fail_match:
                            out.append(f"ok: {label}\n")
                        else:
                            err.append(
                                f"FAIL: {label}: exit {cres.returncode}, ok={ok_count}, fail={fail_count}, "
                                f"expected '{want_text}':\n{_tail20(combined)}"
                            )
                            failures += 1
    except CancelledError as exc:
        err.append(f"FAIL: {label}: {exc}\n")
        failures += 1
    except CaseTimeoutError as exc:
        err.append(f"FAIL: {label}: {exc}:\n{_tail20(exc.stdout + exc.stderr)}")
        failures += 1
    except Exception as exc:  # noqa: BLE001 — fail closed on any unexpected worker error
        err.append(f"FAIL: {label}: worker error: {type(exc).__name__}: {exc}\n")
        failures += 1
    finally:
        if repack_needs_rm:
            try:
                rm_ok, rm_err = opts.remove_container(container_name, tracker)
            except Exception as exc:  # noqa: BLE001 — never skip unmount_tree
                rm_ok = False
                rm_err = f"remove_container error: {type(exc).__name__}: {exc}"
            if not rm_ok:
                err.append(f"FAIL: {label}: {rm_err}\n")
                cleanup_ok = False
                failures += 1
        if not mounts_cleaned:
            ok_umount, umount_err = unmount_tree(case_dir, opts, tracker)
            if not ok_umount:
                err.append(f"FAIL: {label}: {umount_err}")
                cleanup_ok = False
                failures += 1
        if cleanup_ok and case_dir.exists():
            try:
                shutil.rmtree(case_dir)
            except OSError as exc:
                err.append(f"FAIL: {label}: rmtree {case_dir} failed: {exc}\n")
                failures += 1

    if opts.timing:
        elapsed_ms = int((time.monotonic() - t0) * 1000)
        out.append(f"# timing: {label} ({elapsed_ms}ms)\n")
    return CaseResult("".join(out), "".join(err), failures)


def run_cases(
    cases: list[dict],
    *,
    work_dir: pathlib.Path,
    base_tree: pathlib.Path,
    helpers_dir: pathlib.Path,
    check_script: pathlib.Path,
    builder: str,
    runtime: str,
    arch: str,
    version: str,
    lock: pathlib.Path,
    max_workers: int,
    opts: RunnerOpts,
    install_signals: bool = True,
) -> tuple[int, str, str]:
    if max_workers < 1 or max_workers > MAX_WORKERS_LIMIT:
        raise ValueError(f"invalid max_workers: {max_workers} (must be between 1 and {MAX_WORKERS_LIMIT})")
    if not math.isfinite(opts.grace_seconds) or opts.grace_seconds < 0:
        raise ValueError(f"invalid grace_seconds: {opts.grace_seconds!r} (must be finite and >= 0)")
    validate_cases(cases, default_timeout=opts.default_timeout)

    cases_root = work_dir / "cases"
    cases_root.mkdir(parents=True, exist_ok=True)
    batch_dir = pathlib.Path(tempfile.mkdtemp(prefix="batch-", dir=cases_root))
    tracker = ProcessTracker(grace_seconds=opts.grace_seconds)

    prev_int = None
    prev_term = None

    def _on_signal(signum: int, _frame: object) -> None:
        tracker.notify_signal_lockfree(signum)

    if install_signals:
        prev_int = signal.getsignal(signal.SIGINT)
        prev_term = signal.getsignal(signal.SIGTERM)
        signal.signal(signal.SIGINT, _on_signal)
        signal.signal(signal.SIGTERM, _on_signal)

    futures: list[tuple[str, concurrent.futures.Future[CaseResult]]] = []
    out_chunks: list[str] = []
    err_chunks: list[str] = []
    total_failures = 0

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=max_workers) as pool:
            for idx, case in enumerate(cases, start=1):
                cdir = batch_dir / str(idx)
                fut = pool.submit(
                    run_one_case,
                    case,
                    cdir,
                    idx,
                    base_tree=base_tree,
                    helpers_dir=helpers_dir,
                    check_script=check_script,
                    builder=builder,
                    runtime=runtime,
                    arch=arch,
                    version=version,
                    lock=lock,
                    tracker=tracker,
                    opts=opts,
                )
                futures.append((str(case["label"]), fut))

            for label, fut in futures:
                try:
                    res = fut.result()
                except Exception as exc:  # noqa: BLE001 — fail closed on future error
                    err_chunks.append(f"FAIL: {label}: worker crashed: {type(exc).__name__}: {exc}\n")
                    total_failures += 1
                    continue
                out_chunks.append(res.stdout)
                err_chunks.append(res.stderr)
                total_failures += res.failures
    finally:
        if install_signals:
            if prev_int is not None:
                signal.signal(signal.SIGINT, prev_int)
            if prev_term is not None:
                signal.signal(signal.SIGTERM, prev_term)
        tracker.close()
        if tracker.surviving_pgids:
            err_chunks.append(
                f"FAIL: subprocess group(s) survived SIGKILL: {sorted(tracker.surviving_pgids)}\n"
            )
            total_failures += 1
        if batch_dir.exists() and not any(batch_dir.iterdir()):
            batch_dir.rmdir()

    if tracker.cancel_signal == signal.SIGINT:
        return (130, "".join(out_chunks), "".join(err_chunks))
    if tracker.cancel_signal == signal.SIGTERM:
        return (143, "".join(out_chunks), "".join(err_chunks))
    return (1 if total_failures > 0 else 0, "".join(out_chunks), "".join(err_chunks))


def timing_enabled(env: dict[str, str] | os._Environ[str] = os.environ) -> bool:
    return env.get("BASE_CATALOG_TEST_TIMING") == "1"


def main(argv: list[str]) -> int:
    if not argv:
        usage()
    parser = argparse.ArgumentParser(add_help=True)
    parser.add_argument("--fingerprint", type=pathlib.Path)
    parser.add_argument("--assert-no-mounts-under", type=pathlib.Path)
    parser.add_argument("--cases", type=pathlib.Path)
    parser.add_argument("--work", type=pathlib.Path)
    parser.add_argument("--base-tree", type=pathlib.Path)
    parser.add_argument("--helpers", type=pathlib.Path)
    parser.add_argument("--check-script", type=pathlib.Path)
    parser.add_argument("--builder")
    parser.add_argument("--runtime")
    parser.add_argument("--arch")
    parser.add_argument("--version")
    parser.add_argument("--lock", type=pathlib.Path)
    parser.add_argument("--max-workers", type=int)
    parser.add_argument("--grace-seconds", type=float, default=4.0)
    args = parser.parse_args(argv)

    if args.fingerprint is not None:
        print(fingerprint_tree(args.fingerprint))
        return 0

    if args.assert_no_mounts_under is not None:
        try:
            if has_mounts_under(args.assert_no_mounts_under):
                return 1
            print("no mounts")
            return 0
        except (OSError, ValueError) as exc:
            print(f"mount check failed: {exc}", file=sys.stderr)
            return 2

    required = (
        args.cases,
        args.work,
        args.base_tree,
        args.helpers,
        args.check_script,
        args.builder,
        args.runtime,
        args.arch,
        args.version,
        args.lock,
    )
    if any(v is None for v in required):
        usage()

    max_workers = args.max_workers
    if max_workers is None:
        max_workers = min(max(os.cpu_count() or MAX_WORKERS_LIMIT, 1), MAX_WORKERS_LIMIT)
    if max_workers < 1 or max_workers > MAX_WORKERS_LIMIT:
        print(
            f"invalid --max-workers: {max_workers} (must be between 1 and {MAX_WORKERS_LIMIT})",
            file=sys.stderr,
        )
        return 2

    if not math.isfinite(args.grace_seconds) or args.grace_seconds < 0:
        print(
            f"invalid --grace-seconds: {args.grace_seconds!r} (must be finite and >= 0)",
            file=sys.stderr,
        )
        return 2

    opts = RunnerOpts(
        grace_seconds=args.grace_seconds,
        timing=timing_enabled(),
    )
    try:
        raw_lines = args.cases.read_text().splitlines()
        cases = [json.loads(line) for line in raw_lines if line.strip()]
        validate_cases(cases, default_timeout=opts.default_timeout)
    except (OSError, ValueError) as exc:
        print(f"invalid cases file: {exc}", file=sys.stderr)
        return 2

    for tool in ("mount", "umount"):
        if shutil.which(tool) is None:
            print(f"required host tool not found on PATH: {tool}", file=sys.stderr)
            return 2

    rc, out, err = run_cases(
        cases,
        work_dir=args.work,
        base_tree=args.base_tree,
        helpers_dir=args.helpers,
        check_script=args.check_script,
        builder=args.builder,
        runtime=args.runtime,
        arch=args.arch,
        version=args.version,
        lock=args.lock,
        max_workers=max_workers,
        opts=opts,
    )
    sys.stdout.write(out)
    sys.stderr.write(err)
    return rc


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
