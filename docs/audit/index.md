# Audit documentation

## Purpose and scope

Entry point for the `axvora-audit` capability: tamper-evident audit event
contracts, tenant-scoped storage, and classified collection policies.

## What this section is authoritative for

- Tenant audit storage behavior: `TenantAuditStore` adapters, per-tenant hash
  chains, provider features, limits, and verification status.
- The routing to the crate-local privacy documentation that is authoritative
  for collection-policy behavior.

It does not restate the contents of the documents it links.

## Documents

- [Tenant audit storage](storage.md) - in-memory and SQL-backed stores,
  provider features, size limits, and verification status.
- [Classified collection policies](../../crates/axvora-audit/docs/privacy.md)
  - crate-local; authoritative for `axvora_audit::privacy` within the scope
  declared in [the repository index](../index.md#crate-local-documentation-scope).

## Implementation sources

- `crates/axvora-audit/src/` - store, privacy, and event contracts.
- `crates/axvora-audit/Cargo.toml` - features `sqlite`, `postgres`, `mysql`
  (no database feature enabled by default).

## Verification

- `crates/axvora-audit/tests/` - audit integration tests, including
  file-backed SQLite coverage.
- `cargo test --workspace --all-features` as listed in `README.md`.

## Limitations

PostgreSQL and MySQL/MariaDB feature combinations compile, but live-server
concurrency and schema behavior are not verified; retention and export are not
implemented. Details are kept in [storage.md](storage.md).
