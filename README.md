<div align="center">

# AXVORA Enterprise

**Optional audit, calendar, documents, feature flags, localization, notifications, data transfer, and workflow capabilities.**

[![crates.io](https://img.shields.io/crates/v/axvora-audit?style=flat-square)](https://crates.io/crates/axvora-audit)
[![docs.rs](https://img.shields.io/docsrs/axvora-audit?style=flat-square)](https://docs.rs/axvora-audit)
[![License](https://img.shields.io/badge/License-Apache%202.0-2563eb?style=flat-square)](LICENSE)
[![MSRV](https://img.shields.io/badge/MSRV-1.94-d97706?style=flat-square)](Cargo.toml)

[Framework](https://github.com/axvora-rs/axvora) · [Examples](https://github.com/axvora-rs/integration) · [Implementation status](https://github.com/axvora-rs/axvora/blob/master/docs/implementation-status.md)

</div>

---

Optional audit, calendar, documents, feature flags, localization, notifications, data transfer, and workflow capabilities for AXVORA. Each crate keeps its optional features explicit.

## Install

```toml
[dependencies]
axvora-audit = "0.2.1"          # features: sqlite, postgres, mysql
axvora-calendar = "0.2.1"       # feature: tzdb (default)
axvora-documents = "0.2.1"
axvora-flags = "0.2.1"
axvora-i18n = "0.2.1"
axvora-notifications = "0.2.1"  # features: smtp, mailgun
axvora-transfer = "0.2.1"       # feature: xlsx
axvora-workflow = "0.2.1"
```

Requires Rust 1.94 or newer. Pre-1.0: APIs may change between minor releases.

## Verification

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo doc --workspace --no-deps
```

## Support & community

- Questions and ideas: [GitHub Discussions on axvora](https://github.com/axvora-rs/axvora/discussions)
- Bugs and docs fixes: reporting guidance in the [axvora repository](https://github.com/axvora-rs/axvora/blob/master/CONTRIBUTING.md#reporting-bugs); please check the repository-local `AGENTS.md` and the [contribution guide](https://github.com/axvora-rs/axvora/blob/master/CONTRIBUTING.md) first.
- Security issues: follow the [security policy](https://github.com/axvora-rs/axvora/blob/master/SECURITY.md); do not open a public issue with exploit details.

## License

Apache-2.0. See [LICENSE](LICENSE).

## Release notes

See [CHANGELOG.md](CHANGELOG.md) for version changes.
