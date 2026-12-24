use super::*;

#[test]
fn audit_protocol_version_is_public_and_current() {
    assert_eq!(AUDIT_PROTOCOL_VERSION, 1);
}

#[test]
fn audit_record_blank_tenant_clears_to_none() {
    let blank =
        AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success).with_tenant("");
    assert!(blank.tenant.is_none());
    let whitespace =
        AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success).with_tenant("   ");
    assert!(whitespace.tenant.is_none());
    let scoped =
        AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success).with_tenant("acme");
    assert_eq!(scoped.tenant.as_deref(), Some("acme"));
}

#[test]
fn tenant_audit_chains_are_isolated_and_reject_mismatched_records() {
    let acme = axvora_tenancy::TenantId::new("acme").unwrap_or_else(|error| panic!("{error}"));
    let globex = axvora_tenancy::TenantId::new("globex").unwrap_or_else(|error| panic!("{error}"));
    let mut audit = TenantAuditLog::new();
    audit
        .append_for_tenant(
            &acme,
            AuditRecord::new("invoice.read", "invoice/1", AuditOutcome::Success),
        )
        .unwrap_or_else(|error| panic!("{error}"));
    audit
        .append_for_tenant(
            &globex,
            AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Denied),
        )
        .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(audit.events_for_tenant(&acme).len(), 1);
    assert_eq!(audit.events_for_tenant(&globex).len(), 1);
    assert_ne!(
        audit.events_for_tenant(&acme)[0].hash,
        audit.events_for_tenant(&globex)[0].hash
    );
    assert_eq!(audit.events_for_tenant(&acme)[0].sequence, 0);
    assert!(matches!(
        audit.append_for_tenant(
            &acme,
            AuditRecord::new("invoice.read", "invoice/2", AuditOutcome::Denied)
                .with_tenant("globex"),
        ),
        Err(AuditError::TenantMismatch)
    ));
    assert_eq!(audit.events_for_tenant(&acme).len(), 1);
    audit
        .verify_tenant(&acme)
        .unwrap_or_else(|error| panic!("{error}"));
    audit
        .verify_tenant(&globex)
        .unwrap_or_else(|error| panic!("{error}"));
}

fn chain() -> AuditChain {
    let mut chain = AuditChain::new();
    chain.append(AuditRecord::new(
        "invoice.read",
        "invoice/7",
        AuditOutcome::Success,
    ));
    chain.append(
        AuditRecord::new("invoice.update", "invoice/7", AuditOutcome::Denied)
            .with_actor("user-1")
            .with_tenant("acme"),
    );
    chain
}

#[test]
fn chain_seals_and_verifies() {
    let chain = chain();
    assert_eq!(chain.len(), 2);
    assert_ne!(chain.last_hash(), GENESIS_HASH);
    chain.verify().unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn editing_an_event_breaks_verification() {
    let mut chain = chain();
    let mut events = chain.events().to_vec();
    events[0].action = "invoice.delete".to_owned();
    chain = AuditChain::from_events(events);
    assert!(matches!(
        chain.verify(),
        Err(AuditError::BrokenChain { sequence: 0 })
    ));
}

#[test]
fn deleting_an_event_breaks_linkage() {
    let chain = chain();
    let mut events = chain.events().to_vec();
    events.remove(0);
    let tampered = AuditChain::from_events(events);
    assert!(tampered.verify().is_err());
}

#[test]
fn reordering_events_breaks_verification() {
    let chain = chain();
    let mut events = chain.events().to_vec();
    events.swap(0, 1);
    let tampered = AuditChain::from_events(events);
    assert!(tampered.verify().is_err());
}

#[test]
fn hashes_are_deterministic_for_identical_records() {
    let at: Timestamp = "2026-01-01T00:00:00Z"
        .parse()
        .unwrap_or_else(|error| panic!("{error}"));
    let record = AuditRecord::new("login", "session", AuditOutcome::Success).at(at);
    let mut first = AuditChain::new();
    let mut second = AuditChain::new();
    let a = first.append(record.clone()).hash.clone();
    let b = second.append(record).hash.clone();
    assert_eq!(a, b);
}
