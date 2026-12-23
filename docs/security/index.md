# Security documentation

## Purpose and scope

Security considerations for the `enterprise` capability crates: assets,
trust boundaries, threats, implemented controls, and residual risks.

## What this section is authoritative for

- The Enterprise threat model and its residual risks.

## Documents

- [Enterprise threat model](threat-model.md) - assets, trust boundaries,
  STRIDE threats with implemented controls and evidence, and residual risks.

## Related standards

- The AXVORA-wide
  AXVORA documentation architecture (`docs/engineering/documentation-architecture.md`
  in the coordinator checkout; not published as a repository)
  (unreleased) defines where security documentation is owned.
- Cross-repository security policy is owned by the coordinator; this repository
  owns its implementation threats and controls.
- The parent threat model is linked from [threat-model.md](threat-model.md).

## Verification

- Control evidence is the named test list in
  [threat-model.md](threat-model.md), backed by `crates/` tests.
- `cargo test --workspace --all-features` as listed in `README.md`.

## Limitations

Live notification/provider tests require external services, and some residual
risks depend on deployment configuration; see
[threat-model.md](threat-model.md).
