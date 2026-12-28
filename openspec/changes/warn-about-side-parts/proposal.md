# Proposal

## Why

A person asks for a package, it installs, and then the load check refuses it because one side part does not load. In a survey of 120 packages this stopped 4: `duckdb` (an optional driver), `mdanalysis` (a file of its documentation), `mdtraj` (an example), and `meme` (scripts for a shell that is absent). The person cannot do anything, and each of these packages works (#158).

## What Changes

- A package that must load has main parts and side parts. The main part is the module or the program with the name of the package.
- The failure of a side part is a warning. It names the part, in the message and in the JSON (`side_part`).
- A main part that does not load still stops the install.

## Capabilities

### Modified Capabilities

- `pkg-install`: what must load in a package.
- `pkg-json-results`: `warnings` also has side parts.

## Impact

`crates/inflexa-pkg/src/install/{table,check}.rs`, `README.md`, `ARCHITECTURE.md`.
