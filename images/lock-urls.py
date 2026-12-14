"""Print the sorted conda package URLs of one environment and platform of a pixi.lock.

Usage: python3 -I images/lock-urls.py <pixi.lock> <environment> <platform>

Reads the `environments:` section of a pixi lockfile (format version 6 or 7):

    environments:
      <environment>:
        ...
        packages:
          <platform>:
          - conda: <url>
          - pypi: <url>

The standard library has no YAML parser, and this layout is the one that pixi
writes, thus the reader matches it by indentation and fails when it finds no
package for the request.
"""

import re
import sys

ENV = re.compile(r"^  ([^\s:][^:]*):\s*$")
PLATFORM = re.compile(r"^      ([a-z0-9-]+):\s*$")
CONDA = re.compile(r"^      - conda: (\S+)\s*$")


def conda_urls(path, environment, platform):
    urls = []
    in_environments = False
    current_env = None
    current_platform = None
    with open(path, encoding="utf-8") as lock:
        for line in lock:
            if not line.startswith(" "):
                in_environments = line.rstrip() == "environments:"
                current_env = None
                current_platform = None
                continue
            if not in_environments:
                continue
            if m := ENV.match(line):
                current_env = m.group(1)
                current_platform = None
            elif m := PLATFORM.match(line):
                current_platform = m.group(1)
            elif (m := CONDA.match(line)) and (current_env, current_platform) == (environment, platform):
                urls.append(m.group(1))
    if not urls:
        sys.exit(f"no conda package for environment {environment!r} and platform {platform!r} in {path}")
    return sorted(urls)


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    print("\n".join(conda_urls(*sys.argv[1:])))
