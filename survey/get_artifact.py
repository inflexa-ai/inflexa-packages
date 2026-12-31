"""get_artifact.py <run> <name> <file.zip>: gets an artifact in parts, 8 at the same time.

One connection to the store of GitHub can be very slow. A part that is slow or stops is tried again on a new
connection, and no other part is lost. GitHub gives the SHA-256 of the whole file."""
import hashlib
import json
import os
import subprocess as sp
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor

PART, TRIES = 64 * 1024 * 1024, 12
API = f"{os.environ.get('GITHUB_API_URL', 'https://api.github.com')}/repos/{os.environ['GITHUB_REPOSITORY']}/actions"
HEADERS = f"Authorization: Bearer {os.environ['GH_TOKEN']}\nAccept: application/vnd.github+json\n"


def curl(*arguments, headers=HEADERS):
    return sp.run(["curl", "-sS", "--fail", "--retry", "5", "-H", "@-", *arguments], input=headers, stdout=sp.PIPE, text=True, check=True).stdout


def main(run, name, path):
    found = json.loads(curl(f"{API}/runs/{run}/artifacts?name={name}"))["artifacts"]
    artifact = max(found, key=lambda a: a["created_at"])
    size = artifact["size_in_bytes"]
    with open(path, "wb") as out:
        out.truncate(size)

    lock, last = threading.Lock(), dict(address=None, at=0.0, calls=0)

    def address():
        """The address lives one minute, and it needs no token. All parts share it, because the jobs of a repository
        share 1000 calls of the API in an hour."""
        with lock:
            if time.time() - last["at"] > 40:
                last.update(at=time.time(), calls=last["calls"] + 1, address=curl("-o", os.devnull, "-w", "%{redirect_url}", f"{API}/artifacts/{artifact['id']}/zip"))
            return last["address"]

    def get(start):
        end = min(start + PART, size) - 1
        part = f"{path}.{start}"
        for _ in range(TRIES):
            done = sp.run(["curl", "-sS", "--fail", "-r", f"{start}-{end}", "--speed-limit", "1000000", "--speed-time", "15", "-o", part, address()])
            if done.returncode == 0 and os.path.getsize(part) == end - start + 1:
                with open(part, "rb") as source, open(path, "r+b") as out:
                    out.seek(start)
                    out.write(source.read())
                os.remove(part)
                return
            time.sleep(2)
        raise SystemExit(f"{name}: the part at {start} does not come after {TRIES} tries")

    began = time.time()
    with ThreadPoolExecutor(8) as pool:
        list(pool.map(get, range(0, size, PART)))
    with open(path, "rb") as handle:
        digest = "sha256:" + hashlib.file_digest(handle, "sha256").hexdigest()
    if digest != artifact["digest"]:
        raise SystemExit(f"{name}: {digest} is not {artifact['digest']}")
    print(f"{name}: {size} bytes in {time.time() - began:.0f} s, {last['calls']} addresses, {digest}")


if __name__ == "__main__":
    main(*sys.argv[1:])
