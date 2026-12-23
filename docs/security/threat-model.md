# Enterprise threat model

**Component:** `enterprise` (`axvora-audit`, `axvora-documents`, `axvora-workflow`, `axvora-notifications`, `axvora-flags`, `axvora-calendar`, `axvora-transfer`, `axvora-i18n`)
**Parent model:** [../../../THREAT_MODEL.md](../../../THREAT_MODEL.md)

## Assets

- Tenant audit trail and its hash-chain heads.
- Rendered documents and template output.
- Workflow state and approver identity.
- Notification recipients and provider API keys.
- Feature flags, calendar data and transfer bundles.

## Trust boundaries

- Business records -> audit store (append is privileged, verify is per tenant).
- Template/user content -> rendered HTML/markdown (output encoding boundary).
- Application -> SMTP / notification provider.
- Workflow participants -> approval decisions.

## Threats and controls

| STRIDE | Threat | Implemented control | Evidence |
|---|---|---|---|
| Tampering | Audit event or chain-head rewrite | Tenant-scoped SHA-256 chains with per-tenant verification; mismatched records rejected | `tenant_audit_chains_are_isolated_and_reject_mismatched_records`, `chain_seals_and_verifies`, `sqlite_verification_detects_persisted_event_tampering` |
| Tampering | Concurrent appends corrupt the chain | One valid chain per tenant under concurrency | `sqlite_concurrent_appends_keep_one_valid_chain_per_tenant` |
| Repudiation | Data collected beyond scope or a false success receipt | Privacy collection minimizes and records only scoped metadata; rejected scope/schema writes no success receipt; audit failure releases no data and keeps a redacted source | `collection_minimizes_and_records_only_scoped_metadata`, `rejected_scope_or_schema_never_writes_a_success_receipt`, `audit_failure_releases_no_data_and_preserves_a_redacted_source` |
| Information disclosure | XSS through rendered documents | HTML output escaped; heading markdown escaped; resolved values escaped in headings | `html_output_is_escaped`, `heading_markdown_is_escaped`, `resolved_values_are_escaped_in_headings` |
| Tampering / Spoofing | Header injection or key leak in notifications | SMTP header injection rejected; Mailgun debug redacts the API key | `header_injection_is_rejected`, `debug_output_redacts_the_api_key` |
| Denial of service | Unbounded calendar expansion | Occurrence and window limits return nothing or an error | `invalid_windows_and_empty_limits_return_nothing`, `local_dates_surfaces_occurrence_limit_errors` |
| Information disclosure | Sensitive identifiers in logs | Privacy identifiers validate and redact Debug output; field rules redact purposes | `identifiers_validate_and_redact_debug_output`, `field_rule_requires_unique_purposes_and_redacts_them` |

## Residual risks / gaps

- A privileged actor who can rewrite the whole store and chain head can
  recompute the chain; deployments need independent append-only anchoring
  (root model T3/R1).
- No end-to-end identity-to-audit attribution evidence exists (root model R1).
- SMTP/provider TLS and delivery trust are assumed from the deployment.
- Live notification/provider tests require external services.

**Reviewed:** 2026-12-22
