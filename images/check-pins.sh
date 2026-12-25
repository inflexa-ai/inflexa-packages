#!/usr/bin/env bash
# Finds unpinned inputs in our reviewed Dockerfile: each image that it reads
# (# syntax=, FROM, COPY --from=, RUN --mount=...,from=) and that is not a
# stage of the file (or the empty `scratch`) has a digest, each ADD has a --checksum=sha256: flag, no
# instruction names a live Debian mirror (a host of debian.org other than
# snapshot.debian.org), and each RUN that calls apt names snapshot.debian.org.
# A local file goes in with COPY. A download inside RUN other than apt is out
# of reach.
#
# The check reads the plain instruction forms that the Dockerfile uses. It
# refuses a heredoc and a line whose first word is not an instruction, thus a
# form that it does not read fails. It finds mistakes in a reviewed file. It
# does not resist a hostile Dockerfile.
#   images/check-pins.sh images/Dockerfile
set -euo pipefail
export LC_ALL=C

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <Dockerfile>" >&2
  exit 2
fi

awk '
  BEGIN {
    split("ADD ARG CMD COPY ENTRYPOINT ENV EXPOSE FROM HEALTHCHECK LABEL RUN SHELL STOPSIGNAL USER VOLUME WORKDIR", list, " ")
    for (i in list) instructions[list[i]] = 1
  }
  function refuse(why, line) { print why ": " line; bad = 1 }
  function stage(ref,   prefix) {
    ref = tolower(ref)
    if (ref in stages) return 1
    prefix = ref
    sub(/\$\{targetarch\}$/, "", prefix)
    return prefix != ref && (prefix "amd64") in stages && (prefix "arm64") in stages
  }
  function pinned_or_stage(ref, line) {
    if (ref !~ /@sha256:[0-9a-f]{64}$/ && !stage(ref)) refuse("unpinned image " ref, line)
  }
  function live_mirror(line,   rest, host) {
    rest = tolower(line)
    while (match(rest, /[a-z0-9.-]*debian\.org/)) {
      host = substr(rest, RSTART, RLENGTH)
      if (host != "snapshot.debian.org") return host
      rest = substr(rest, RSTART + RLENGTH)
    }
    return ""
  }
  function instruction(line,   n, w, i, j, k, ref, opts, cmd, sum, host) {
    n = split(line, w, /[[:space:]]+/)
    if (w[1] == "") { for (i = 1; i < n; i++) w[i] = w[i + 1]; n-- }
    cmd = toupper(w[1])
    if (!(cmd in instructions)) { refuse("not an instruction that this check reads", line); return }
    if (line ~ /<</) { refuse("a heredoc, which this check does not read", line); return }
    host = live_mirror(line)
    if (host != "") refuse("live Debian mirror " host, line)
    if (cmd == "RUN" && tolower(line) ~ /(^|[^[:alnum:]_.-])apt(-get)?[[:space:]]/ && tolower(line) !~ /snapshot\.debian\.org/)
      refuse("apt without snapshot.debian.org", line)
    if (cmd == "FROM") {
      ref = ""
      for (i = 2; i <= n; i++) if (w[i] !~ /^--/) { ref = w[i]; break }
      if (ref != "scratch") pinned_or_stage(ref, line)
      if (toupper(w[n - 1]) == "AS") stages[tolower(w[n])] = 1
    }
    if (cmd == "COPY") {
      for (i = 2; i <= n; i++) if (tolower(w[i]) ~ /^--from=/) pinned_or_stage(substr(w[i], 8), line)
    }
    if (cmd == "RUN") {
      for (i = 2; i <= n; i++) if (tolower(w[i]) ~ /^--mount=/) {
        k = split(substr(w[i], 9), opts, ",")
        for (j = 1; j <= k; j++) if (tolower(opts[j]) ~ /^from=/) pinned_or_stage(substr(opts[j], 6), line)
      }
    }
    if (cmd == "ADD") {
      sum = 0
      for (i = 2; i <= n && w[i] ~ /^--/; i++) if (w[i] ~ /^--checksum=sha256:[0-9a-f]{64}$/) sum = 1
      if (!sum) refuse("ADD without a --checksum=sha256: flag", line)
    }
  }
  { sub(/\r+$/, ""); sub(/[ \t]+$/, "") }
  /^[[:space:]]*#/ {
    if (tolower($0) ~ /^[[:space:]]*#[[:space:]]*syntax[[:space:]]*=/) {
      ref = $0
      sub(/^[^=]*=[[:space:]]*/, "", ref)
      pinned_or_stage(ref, $0)
    }
    next
  }
  /^$/ { next }
  /\\$/ { buf = buf substr($0, 1, length($0) - 1) " "; next }
  { instruction(buf $0); buf = "" }
  END {
    if (buf != "") instruction(buf)
    exit bad
  }
' "$1"
echo "each image, each ADD, and each apt source is pinned"
