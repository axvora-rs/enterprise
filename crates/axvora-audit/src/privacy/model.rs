use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use axvora_tenancy::TenantId;
use serde_json::{Map, Value};

use super::PrivacyError;

/// Sensitivity assigned by an application-owned schema, not by the caller.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Classification {
    Public,
    Internal,
    Personal,
    Sensitive,
}

impl Classification {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Internal => "internal",
            Self::Personal => "personal",
            Self::Sensitive => "sensitive",
        }
    }
}

macro_rules! identifier {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, PrivacyError> {
                let value = value.into();
                if value.is_empty()
                    || value.len() > 64
                    || !value.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_.".contains(&byte)
                    })
                {
                    return Err(PrivacyError::InvalidIdentifier);
                }
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::borrow::Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "([REDACTED])"))
            }
        }
    };
}

identifier!(
    PurposeId,
    "Application-configured processing purpose; must contain no personal data."
);
identifier!(FieldName, "Validated schema field identifier.");

/// Limits apply to the entire input before purpose minimization.
#[derive(Clone, Copy, Debug)]
pub struct CollectionLimits {
    pub(crate) max_fields: usize,
    pub(crate) max_input_bytes: usize,
}

impl CollectionLimits {
    pub fn new(max_fields: usize, max_input_bytes: usize) -> Result<Self, PrivacyError> {
        if max_fields == 0
            || max_fields > 1024
            || max_input_bytes == 0
            || max_input_bytes > 16 * 1024 * 1024
        {
            return Err(PrivacyError::InvalidLimits);
        }
        Ok(Self {
            max_fields,
            max_input_bytes,
        })
    }
}

/// Trusted classification and purposes for which this field is necessary.
#[derive(Clone, Debug)]
pub struct FieldRule {
    pub(crate) classification: Classification,
    pub(crate) purposes: BTreeSet<PurposeId>,
}

impl FieldRule {
    pub fn new(
        classification: Classification,
        purposes: impl IntoIterator<Item = PurposeId>,
    ) -> Result<Self, PrivacyError> {
        let mut allowed = BTreeSet::new();
        for purpose in purposes {
            if !allowed.insert(purpose) || allowed.len() > 64 {
                return Err(PrivacyError::InvalidRules);
            }
        }
        if allowed.is_empty() {
            return Err(PrivacyError::InvalidRules);
        }
        Ok(Self {
            classification,
            purposes: allowed,
        })
    }
}

/// Minimized flat record with its collection scope and retained classifications.
/// Debug intentionally does not expose identifiers or payloads.
#[derive(Clone)]
pub struct CollectedData {
    pub(crate) tenant: TenantId,
    pub(crate) purpose: PurposeId,
    pub(crate) fields: Map<String, Value>,
    pub(crate) classifications: BTreeMap<FieldName, Classification>,
    pub(crate) removed_fields: usize,
}

impl CollectedData {
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }
    pub fn purpose(&self) -> &PurposeId {
        &self.purpose
    }
    pub fn fields(&self) -> &Map<String, Value> {
        &self.fields
    }
    pub fn classifications(&self) -> &BTreeMap<FieldName, Classification> {
        &self.classifications
    }
    pub fn removed_fields(&self) -> usize {
        self.removed_fields
    }
}

impl fmt::Debug for CollectedData {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CollectedData")
            .field("retained_fields", &self.fields.len())
            .field("removed_fields", &self.removed_fields)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_is_ordered_by_sensitivity() {
        assert!(Classification::Public < Classification::Internal);
        assert!(Classification::Internal < Classification::Personal);
        assert!(Classification::Personal < Classification::Sensitive);
        assert_eq!(Classification::Sensitive.label(), "sensitive");
    }

    #[test]
    fn identifiers_validate_and_redact_debug_output() -> Result<(), PrivacyError> {
        let purpose = PurposeId::new("order-delivery.v2")?;
        assert_eq!(purpose.as_str(), "order-delivery.v2");
        assert_eq!(format!("{purpose:?}"), "PurposeId([REDACTED])");
        let field = FieldName::new("address")?;
        assert_eq!(format!("{field:?}"), "FieldName([REDACTED])");
        for invalid in ["", "UPPER", "with space", "ümlaut"] {
            assert!(matches!(
                PurposeId::new(invalid),
                Err(PrivacyError::InvalidIdentifier)
            ));
            assert!(matches!(
                FieldName::new(invalid),
                Err(PrivacyError::InvalidIdentifier)
            ));
        }
        assert!(matches!(
            PurposeId::new("x".repeat(65)),
            Err(PrivacyError::InvalidIdentifier)
        ));
        Ok(())
    }

    #[test]
    fn field_rule_requires_unique_purposes_and_redacts_them() -> Result<(), PrivacyError> {
        let purpose = PurposeId::new("delivery")?;
        assert!(matches!(
            FieldRule::new(Classification::Personal, [purpose.clone(), purpose.clone()]),
            Err(PrivacyError::InvalidRules)
        ));
        let rule = FieldRule::new(Classification::Personal, [purpose])?;
        let debug = format!("{rule:?}");
        assert!(!debug.contains("delivery"));
        assert!(debug.contains("Personal"));
        Ok(())
    }

    #[test]
    fn limits_reject_zero_and_out_of_range_values() {
        for (fields, bytes) in [(0, 1), (1025, 1), (1, 0), (1, 16 * 1024 * 1024 + 1)] {
            assert!(matches!(
                CollectionLimits::new(fields, bytes),
                Err(PrivacyError::InvalidLimits)
            ));
        }
        assert!(CollectionLimits::new(1, 1).is_ok());
    }
}
