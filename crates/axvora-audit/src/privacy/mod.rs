//! Tenant-bound, purpose-limited collection of classified flat records.
//!
//! This is an opt-in collection boundary, not a content detector or a legal
//! compliance assertion. Applications supply trusted classifications and purpose
//! identifiers; these must never be populated from untrusted request fields.
//! Use [`crate::privacy::CollectionPolicy::collect_and_audit`] when a collection receipt is
//! required. The audit store must provide the durability the application needs.

mod model;
mod policy;
mod receipt;

pub use model::{Classification, CollectedData, CollectionLimits, FieldName, FieldRule, PurposeId};
pub use policy::CollectionPolicy;

/// Redacted errors contain no submitted field names, values, or tenant IDs.
#[derive(Debug, thiserror::Error)]
pub enum PrivacyError {
    #[error("invalid privacy identifier")]
    InvalidIdentifier,
    #[error("invalid collection limits")]
    InvalidLimits,
    #[error("invalid collection rules")]
    InvalidRules,
    #[error("collection scope does not match policy")]
    ScopeMismatch,
    #[error("collection contains an unclassified field")]
    UnknownField,
    #[error("nested collection values require a separate classified schema")]
    NestedValue,
    #[error("collection exceeds the input byte limit")]
    InputTooLarge,
    #[error("collection exceeds the field limit")]
    TooManyFields,
    #[error("collection serialization failed")]
    Serialization {
        #[source]
        source: serde_json::Error,
    },
    #[error("collection audit failed")]
    Audit {
        #[source]
        source: crate::AuditError,
    },
}
