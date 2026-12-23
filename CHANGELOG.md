# Changelog

All notable changes to this project are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Release target

- `0.2.1` - Stabilization & Hardening (supersedes the unpublished `0.0.2`).

### Added

- Audit privacy: collection, durability and failure (`c01696b`)
- Mailgun notification provider (`f4d2205`)

### Changed

- Workspace dependency lockfile refresh (`6fc185e`)
- Coordinated workspace version bump to `0.0.2` (superseded by the `0.2.1` stabilization release) (`d4b9d35`)
- Version policy: `0.0.1 -> 0.0.2 -> 0.2.1` is authoritative; the crates.io `0.1.0`/`0.2.0` artifacts are premature and preserved, never yanked.

## [0.0.1] - 2026-12-19

### Added

- Initial `0.0.1` release.
- Packages: `axvora-audit`, `axvora-calendar`, `axvora-documents`, `axvora-flags`, `axvora-i18n`, `axvora-notifications`, `axvora-transfer`, `axvora-workflow`.
- Initial commit (`8c2b6b0`).

### Changed

- Pin first-party dependencies to 0.0.1 commits (`ca82912`).
- Rename default branch from main to master (`3056fa9`).
- Record first-party git sources in lockfiles (`e79aa59`).

## Published crates.io artifacts (no matching tag)

- `0.1.0` - published 2026-12-06.
- `0.2.0` - published 2026-12-16.

These artifacts predate the corrected version policy. No `v0.1.0` or `v0.2.0` tag exists in this repository, and they are preserved for transparency - never yanked or deleted without explicit maintainer authorization. Their archive `.cargo_vcs_info.json` commits do not exist in this history (see `release/historical-archives.json`).

[Unreleased]: https://github.com/axvora-rs/enterprise/compare/v0.0.1...HEAD
[0.0.1]: https://github.com/axvora-rs/enterprise/releases/tag/v0.0.1
