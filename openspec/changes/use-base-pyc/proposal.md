# Proposal

## Why

Python ignores each `.pyc` file of the base catalog image that holds a time (issue #131). Such a file holds the modification time of its source, and `mksquashfs -all-time 0` gives each source the time 0. Thus each new Python process compiles these sources again, and the image is read-only, thus no process can keep the result. `import scanpy` on the real image has 571 stale files and takes 5.3 s in place of 4.0 s.

## What Changes

- `build.sh` lets each source with a `.pyc` file keep the time of its archive. Each other entry of the image has the time 0.
- `check.sh` fails when such a source lost its time.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `squashfs-base-catalog`: the times of the entries of the image, and their check.

## Impact

- `scripts/base-catalog/build.sh`, `scripts/base-catalog/check.sh`, a new `scripts/base-catalog/pyc-times.py`, their tests, and `ARCHITECTURE.md`.
- No file of the image changes its content. The image has other bytes than an image of the older `build.sh`.
