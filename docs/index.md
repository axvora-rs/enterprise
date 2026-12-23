# Enterprise documentation

Documentation entry point for the `enterprise` repository: optional audit,
calendar, documents, feature flags, localization, notifications, data
transfer, and workflow capabilities. The repository `README.md` remains the
project entry point; this index is the documentation discovery entry point
(DA-S4).

## Profile and authority

- **Profile:** Standard (DA-P1). The repository provides SDK-style capability
  crates with an audit persistence boundary; a security section is present
  because a trust boundary exists.
- **Authority:** Repository-level documents under `docs/` are authoritative
  for this capability's architecture, behavior, constraints, and security
  considerations. The AXVORA-wide
  AXVORA documentation architecture (`docs/engineering/documentation-architecture.md`
  in the coordinator checkout; not published as a repository)
  (unreleased) governs structure only; it does not restate capability
  knowledge.
- **Deviation:** None recorded (DA-G4).

## Crate-local documentation scope

Crate-local documentation MAY remain authoritative within an explicitly
defined scope (DA-O5). For this repository the declared scope is:

- [`crates/axvora-audit/docs/privacy.md`](../crates/axvora-audit/docs/privacy.md)
  - authoritative for the classified collection policy boundary of
    `axvora_audit::privacy`: schema classification, purpose/tenant binding,
    collection limits, minimization, and receipt contents.

It does not override repository-level documents; where it and `docs/audit/`
describe the audit boundary, `docs/audit/storage.md` covers storage and this
file covers collection privacy.

## Documents

Grouped by reader need:

- Audit and tenant-scoped persistence
  - [Audit documentation index](audit/index.md)
  - [Tenant audit storage](audit/storage.md)
  - [Classified collection policies](../crates/axvora-audit/docs/privacy.md)
    (crate-local, scope above)
- Security
  - [Security documentation index](security/index.md)
  - [Enterprise threat model](security/threat-model.md)
- Status
  - [Implementation status](implementation-status.md) - capability-by-capability
    implementation and verification status across the eight member crates.

## Related repositories

- Framework and implementation status:
  [axvora](https://github.com/axvora-rs/axvora/blob/master/README.md)
  (unreleased) - facade, CLI, and ecosystem-wide implementation status.
- Tenancy dependency: `axvora-tenancy` comes from the
  [identity](https://github.com/axvora-rs/identity/blob/master/README.md)
  repository (unreleased), pinned by revision in the workspace
  `Cargo.toml`.
- Examples and integration:
  [integration](https://github.com/axvora-rs/integration/blob/master/README.md)
  (unreleased).

## Implementation sources

The workspace `Cargo.toml` lists eight member crates: `axvora-audit`,
`axvora-calendar`, `axvora-documents`, `axvora-flags`, `axvora-i18n`,
`axvora-notifications`, `axvora-transfer`, and `axvora-workflow`. Source code
and tests under `crates/` are authoritative for actual behavior (DA-K3).

## Verification sources

- `README.md` collects the repository verification commands (`cargo fmt`,
  `cargo check`, `cargo clippy`, `cargo test`, `cargo doc`).
- `crates/axvora-audit/tests/` holds the audit integration tests.
- The documentation structure is checked with
  `python3 tools/docs-check/check_docs.py enterprise` from the coordinator
  root.

## Release

- [Version policy](version-policy.md) - declared release line and pinning guidance; ecosystem version sources are under reconciliation.
