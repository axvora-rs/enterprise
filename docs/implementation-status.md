# Implementation status

## Scope

This document tracks the implementation and verification status of the eight
member crates of the `enterprise` repository: `axvora-audit`,
`axvora-calendar`, `axvora-documents`, `axvora-flags`, `axvora-i18n`,
`axvora-notifications`, `axvora-transfer`, and `axvora-workflow`. It covers
capability areas, not individual functions, so each row is a coherent behavior
validated by named tests.

- **Profile:** Standard with a declared status file (DA-I2), justified because
  the repository publishes several independent capability and contract areas.
- **Snapshot date:** 2026-12-23.
- **Authority:** Implementation status reflects source code and tests at the
  snapshot (DA-K3). Verification status records only what was demonstrated.
  No `verified` row is claimed here: `cargo` was not run while producing this
  snapshot, so a row is `partially verified` only when named tests exist in the
  tree that exercise it, and `unverified` otherwise. A named test is evidence of
  intent and coverage, not of a passing run (DA-V4, DA-K2). This file describes
  actual state, not roadmap (DA-I4); planned work belongs in `plans/`.

Status vocabulary follows DA-K2. Implementation: `planned`, `partial`,
`implemented`, `deprecated`, `removed`. Verification: `unverified`,
`partially verified`, `verified`.

## Capabilities

| Capability | Implementation | Verification | Evidence | Source |
|---|---|---|---|---|
| `axvora-audit`: hash-chained audit event contracts (`AuditChain`, `AuditRecord`, `AuditEvent`, `AuditOutcome`, `AUDIT_PROTOCOL_VERSION`) | implemented | partially verified | `crates/axvora-audit/src/lib_tests.rs`: `chain_seals_and_verifies`, `editing_an_event_breaks_verification`, `deleting_an_event_breaks_linkage`, `reordering_events_breaks_verification`, `hashes_are_deterministic_for_identical_records`, `tenant_audit_chains_are_isolated_and_reject_mismatched_records` | `crates/axvora-audit/src/lib.rs` |
| `axvora-audit`: in-memory tenant audit store (`MemoryTenantAuditStore`, bounded paging) | implemented | partially verified | `crates/axvora-audit/tests/tenant_audit_store.rs`: `memory_store_keeps_tenant_chains_separate_and_rejects_mismatches`, `memory_store_rejects_oversized_events_without_advancing_the_chain`, `memory_store_pages_history_and_rejects_unbounded_page_sizes` | `crates/axvora-audit/src/lib.rs` |
| `axvora-audit`: SQL-backed tenant audit store, SQLite provider (`sql` module, `sqlite` feature) | implemented | partially verified | `crates/axvora-audit/tests/tenant_audit_store.rs`: `sqlite_store_persists_isolated_chains_across_reopen_and_verifies_them`, `sqlite_concurrent_appends_keep_one_valid_chain_per_tenant`, `sqlite_append_rolls_back_head_when_event_insert_fails`, `sqlite_store_rejects_oversized_events_without_advancing_the_chain`, `sqlite_verification_detects_persisted_event_tampering`, `sqlite_verification_scans_history_in_bounded_pages`, `sqlite_verification_does_not_skip_negative_legacy_sequences`, `sqlite_page_and_append_reject_oversized_legacy_rows`, `sqlite_install_refuses_unknown_schema_version` | `crates/axvora-audit/src/sql/`, `crates/axvora-audit/Cargo.toml` |
| `axvora-audit`: PostgreSQL and MySQL SQL dialects (`postgres`, `mysql` features) | implemented | partially verified | `crates/axvora-audit/src/sql_tests.rs`: `postgres_event_byte_count_is_decoded_as_bigint`, `mysql_event_byte_count_uses_signed_integer_cast` | `crates/axvora-audit/src/sql/`, `crates/axvora-audit/Cargo.toml` |
| `axvora-audit`: PostgreSQL/MySQL live-server concurrency and schema behavior | implemented | unverified | `crates/axvora-audit/tests/live_providers.rs` `audit_concurrency_isolation_and_tampering` is `#[ignore = "requires a disposable database"]`; needs `AXVORA_TEST_POSTGRES_URL` / `AXVORA_TEST_MYSQL_URL` | `crates/axvora-audit/tests/live_providers.rs` |
| `axvora-audit`: classified collection policies and audit receipts (`privacy`: `CollectionPolicy`, `Classification`, `CollectionLimits`, `FieldRule`, `CollectedData`) | implemented | partially verified | `crates/axvora-audit/tests/privacy_collection.rs`: `collection_minimizes_and_records_only_scoped_metadata`, `rejected_scope_or_schema_never_writes_a_success_receipt`, `byte_limit_measures_escaped_utf8_before_minimization`, `invalid_configuration_is_rejected`; `tests/privacy_audit_failure.rs`: `audit_failure_releases_no_data_and_preserves_a_redacted_source`; `tests/privacy_durable.rs`: `collection_receipt_survives_reopen_without_persisting_payload` | `crates/axvora-audit/src/privacy/`, `crates/axvora-audit/docs/privacy.md` |
| `axvora-calendar`: calendar events, recurrence, and availability (`CalendarEvent`, `Recurrence`, `Frequency`, `MAX_OCCURRENCES`) | implemented | partially verified | `crates/axvora-calendar/src/lib_tests.rs`: `rejects_inverted_ranges`, `converts_to_local_timezone`, `timezone_rules_apply_daylight_saving_offsets`, `weekly_recurrence_respects_count_and_window`, `until_bounds_daily_recurrence`, `overlap_ignores_touching_endpoints`, `free_slots_subtract_and_merge_busy_events`, `daily_recurrence_keeps_utc_spacing_across_dst`, `invalid_windows_and_empty_limits_return_nothing`, `occurrences_reports_truncation_instead_of_silently_dropping`, `occurrences_fast_forwards_to_far_window`, `local_dates_surfaces_occurrence_limit_errors` | `crates/axvora-calendar/src/lib.rs` |
| `axvora-documents`: safe document templating and rendering (`Document`, `Block`, `OutputFormat`, `values_from_json`) | implemented | partially verified | `crates/axvora-documents/src/lib_tests.rs`: `replaces_placeholders`, `html_output_is_escaped`, `missing_values_are_reported`, `invalid_placeholder_names_are_not_evaluated`, `json_values_are_flattened_for_placeholders`, `heading_markdown_is_escaped`, `deserialized_heading_levels_are_clamped`, `resolved_values_are_escaped_in_headings` | `crates/axvora-documents/src/lib.rs` |
| `axvora-flags`: feature flag evaluation and deterministic targeting (`FeatureFlags`, `FeatureFlag`, `TargetingRule`, `EvaluationReason`, `bucket`) | implemented | partially verified | `crates/axvora-flags/src/lib_tests.rs`: `missing_flags_are_off`, `evaluation_is_deterministic`, `zero_rollout_disables_and_full_rollout_enables`, `targeting_overrides_rollout`, `master_switch_wins_over_targeting`, `in_rules_match_any_listed_value`, `invalid_definitions_are_rejected`, `rollout_is_roughly_proportional`, `failed_load_keeps_the_previous_registry` | `crates/axvora-flags/src/lib.rs` |
| `axvora-i18n`: locale negotiation, catalogs, pluralization, and formatting (`Locale`, `Catalog`, `PluralRules`, `negotiate`, `plural_category`, `format_date`, `format_number`) | implemented | partially verified | `crates/axvora-i18n/src/lib_tests.rs`: `parses_and_normalizes_locales`, `negotiates_by_quality_then_order`, `negotiation_falls_back_to_language_and_wildcard`, `plural_categories_follow_language_rules`, `catalog_translates_with_fallback_and_interpolation`, `plural_translation_selects_and_falls_back`, `formats_dates_and_numbers_per_locale` | `crates/axvora-i18n/src/` |
| `axvora-notifications`: notification rendering and routing (`Notification`, `Template`, `TemplateCatalog`, `NotificationRouter`, `Channel`, `RecipientPreferences`, `Transport`, `MemoryTransport`) | implemented | partially verified | `crates/axvora-notifications/src/lib_tests.rs`: `renders_to_every_channel_in_preference_order`, `requested_channels_are_filtered_to_available_templates`, `missing_variables_fail_rendering`, `template_renders_subject_and_body` | `crates/axvora-notifications/src/lib.rs` |
| `axvora-notifications`: SMTP transport (`smtp` feature) | implemented | partially verified | `crates/axvora-notifications/src/smtp.rs`: `message_is_crlf_and_dot_stuffed`, `header_injection_is_rejected`, `invalid_addresses_are_rejected`, `delivers_email_to_a_local_smtp_server`, `refuses_non_email_channels`, `refuses_plaintext_to_remote_hosts`, `bounds_smtp_reply_line_memory`, `bounds_multiline_smtp_reply_count`, `malformed_success_is_not_delivery_confirmation`; external-sink path `crates/axvora-notifications/tests/smtp_live.rs` `smtp_transport_delivers_to_local_sink` is `#[ignore = "requires a disposable loopback SMTP sink"]` | `crates/axvora-notifications/src/smtp.rs`, `crates/axvora-notifications/Cargo.toml` |
| `axvora-notifications`: Mailgun transport (`mailgun` feature) | implemented | partially verified | `crates/axvora-notifications/src/mailgun.rs`: `posts_form_encoded_message_to_the_mailgun_api`, `non_success_status_is_a_delivery_error`, `unsupported_channel_is_rejected_without_a_request`, `configuration_rejects_insecure_or_malformed_values`, `debug_output_redacts_the_api_key` | `crates/axvora-notifications/src/mailgun.rs`, `crates/axvora-notifications/Cargo.toml` |
| `axvora-transfer`: streaming CSV, JSON-lines, and XML import/export (`CsvImport`, `XmlImport`, `export_csv`, `export_json_lines`, `export_xml`, `TransferLimits`) | implemented | partially verified | `crates/axvora-transfer/src/tests.rs`: `exports_and_imports_csv_rows`, `formula_cells_are_neutralised`, `ragged_rows_are_rejected`, `duplicate_headers_are_rejected`, `json_lines_export_is_streamed`, `exports_and_imports_xml_rows`, `malformed_xml_is_reported`, `duplicate_xml_fields_are_rejected`, `unknown_xml_entities_are_rejected`, `xml_import_rejects_oversized_fields_as_they_are_read` | `crates/axvora-transfer/src/` |
| `axvora-transfer`: XLSX import and export (`xlsx` feature) | implemented | partially verified | `crates/axvora-transfer/src/tests.rs`: `exports_and_imports_xlsx_rows`, `xlsx_byte_cap_is_enforced` | `crates/axvora-transfer/src/xlsx.rs`, `crates/axvora-transfer/Cargo.toml` |
| `axvora-workflow`: deterministic workflow state machines (`WorkflowDefinition`, `WorkflowBuilder`, `WorkflowInstance`, `Transition`, `HistoryEntry`) | implemented | partially verified | `crates/axvora-workflow/src/lib_tests.rs`: `applies_a_valid_path_and_records_history`, `invalid_events_do_not_mutate_state`, `terminal_states_reject_further_events`, `definitions_reject_duplicate_and_terminal_transitions`, `events_from_reports_available_transitions`, `states_and_terminals_are_sorted_and_complete`, `blank_and_padded_labels_are_rejected`, `blank_terminal_state_is_rejected`, `history_entries_record_timestamps_and_definition_is_shared` | `crates/axvora-workflow/src/lib.rs` |

## Notes and limitations

- Verification was not executed for this snapshot; the `README.md` commands
  (`cargo fmt`, `cargo check`, `cargo clippy`, `cargo test`, `cargo doc`) are the
  reproducible path to promote `partially verified` rows to `verified`.
- Provider- and network-dependent paths (PostgreSQL/MySQL live servers, external
  SMTP sink) stay `unverified` until their ignored tests run against disposable
  services.
- Audit retention and export are not implemented; see
  [Tenant audit storage](audit/storage.md) for the storage scope and
  [Classified collection policies](../crates/axvora-audit/docs/privacy.md) for
  the collection boundary.
- Feature-gated crates are opt-in: `axvora-audit` (`sqlite`, `postgres`,
  `mysql`), `axvora-notifications` (`mailgun`, `smtp`), `axvora-transfer`
  (`xlsx`), and `axvora-calendar` (`tzdb`, on by default).
