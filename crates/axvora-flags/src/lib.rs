//! Deterministic feature flag evaluation.
//!
//! Feature flags select behaviour; they never grant access. Authentication and
//! authorization decide *whether* a caller may act, while a flag may only choose
//! *how* an already-authorized action behaves. A flag must never stand in for an
//! authorization check, and disabling a flag must not widen permissions.
//!
//! Evaluation is a pure function of the flag definition, the caller context,
//! and a stable bucketing key (typically the user or tenant id). The same
//! inputs always produce the same result, so a user does not toggle between
//! variants across requests or processes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Number of rollout buckets. A percentage `p` covers `p * 100` buckets.
const BUCKETS: u32 = 10_000;

/// Attributes used for targeting rules.
pub type FlagContext = BTreeMap<String, String>;

/// A single inclusion rule. Rules are evaluated against the caller context.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TargetingRule {
    /// The attribute exists and equals `value`.
    Equals { attribute: String, value: String },
    /// The attribute exists and is one of `values`.
    In {
        attribute: String,
        values: Vec<String>,
    },
    /// The attribute exists with any value.
    Exists { attribute: String },
}

impl TargetingRule {
    fn matches(&self, context: &FlagContext) -> bool {
        match self {
            Self::Equals { attribute, value } => {
                context.get(attribute).is_some_and(|actual| actual == value)
            }
            Self::In { attribute, values } => context
                .get(attribute)
                .is_some_and(|actual| values.iter().any(|value| value == actual)),
            Self::Exists { attribute } => context.contains_key(attribute),
        }
    }
}

/// A feature flag definition.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FeatureFlag {
    pub key: String,
    /// Master switch. When `false`, the flag is off even for targeted callers.
    #[serde(default)]
    pub enabled: bool,
    /// Percentage (`0..=100`) of the bucketed population that sees the flag.
    /// `None` means the entire population once enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollout: Option<u8>,
    /// Inclusion rules. A matching rule exposes the flag regardless of rollout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<TargetingRule>,
}

impl FeatureFlag {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            enabled: false,
            rollout: None,
            rules: Vec::new(),
        }
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn rollout(mut self, percent: u8) -> Self {
        self.rollout = Some(percent);
        self
    }

    pub fn rule(mut self, rule: TargetingRule) -> Self {
        self.rules.push(rule);
        self
    }

    fn validate(&self) -> Result<(), FlagError> {
        if self.key.trim().is_empty() {
            return Err(FlagError::EmptyKey);
        }
        if let Some(percent) = self.rollout
            && percent > 100
        {
            return Err(FlagError::RolloutOutOfRange(percent));
        }
        Ok(())
    }
}

/// Why a flag evaluated the way it did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvaluationReason {
    /// No flag is registered under the requested key.
    Missing,
    /// The master switch is off.
    Disabled,
    /// A targeting rule matched.
    Targeted,
    /// Enabled for everyone with no rollout limit.
    Enabled,
    /// The bucketing key fell inside the rollout percentage.
    Rollout,
    /// The bucketing key fell outside the rollout percentage.
    OutOfRollout,
}

/// The result of evaluating a flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Evaluation {
    pub enabled: bool,
    pub reason: EvaluationReason,
}

impl Evaluation {
    fn on(reason: EvaluationReason) -> Self {
        Self {
            enabled: true,
            reason,
        }
    }

    fn off(reason: EvaluationReason) -> Self {
        Self {
            enabled: false,
            reason,
        }
    }
}

/// A registry of feature flags.
#[derive(Clone, Debug, Default)]
pub struct FeatureFlags {
    flags: BTreeMap<String, FeatureFlag>,
}

impl FeatureFlags {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a flag after validating it.
    pub fn insert(&mut self, flag: FeatureFlag) -> Result<(), FlagError> {
        flag.validate()?;
        self.flags.insert(flag.key.clone(), flag);
        Ok(())
    }

    /// Replaces all flags atomically from an iterator.
    pub fn load(&mut self, flags: impl IntoIterator<Item = FeatureFlag>) -> Result<(), FlagError> {
        let mut next = BTreeMap::new();
        for flag in flags {
            flag.validate()?;
            next.insert(flag.key.clone(), flag);
        }
        self.flags = next;
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&FeatureFlag> {
        self.flags.get(key)
    }

    pub fn len(&self) -> usize {
        self.flags.len()
    }

    pub fn is_empty(&self) -> bool {
        self.flags.is_empty()
    }

    /// Evaluates `key` for one caller.
    ///
    /// `bucketing_key` must be stable for the caller (for example a user id).
    /// Targeted callers bypass rollout so staff and tests can opt in without
    /// changing the percentage everyone else sees.
    pub fn evaluate(&self, key: &str, context: &FlagContext, bucketing_key: &str) -> Evaluation {
        let Some(flag) = self.flags.get(key) else {
            return Evaluation::off(EvaluationReason::Missing);
        };
        if !flag.enabled {
            return Evaluation::off(EvaluationReason::Disabled);
        }
        if flag.rules.iter().any(|rule| rule.matches(context)) {
            return Evaluation::on(EvaluationReason::Targeted);
        }
        match flag.rollout {
            None => Evaluation::on(EvaluationReason::Enabled),
            Some(percent) => {
                let threshold = u32::from(percent) * 100;
                if bucket(key, bucketing_key) < threshold {
                    Evaluation::on(EvaluationReason::Rollout)
                } else {
                    Evaluation::off(EvaluationReason::OutOfRollout)
                }
            }
        }
    }
}

/// Deterministic bucket in `0..10000` for a flag key and caller key.
pub fn bucket(flag_key: &str, bucketing_key: &str) -> u32 {
    let mut hasher = Sha256::new();
    hasher.update(flag_key.as_bytes());
    hasher.update([0u8]);
    hasher.update(bucketing_key.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    let value = u64::from_be_bytes(bytes);
    (value % u64::from(BUCKETS)) as u32
}

/// Flag definition failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum FlagError {
    #[error("flag key is empty")]
    EmptyKey,
    #[error("rollout percentage {0} is outside 0..=100")]
    RolloutOutOfRange(u8),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(pairs: &[(&str, &str)]) -> FlagContext {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn missing_flags_are_off() {
        let flags = FeatureFlags::new();
        let evaluation = flags.evaluate("nope", &FlagContext::new(), "user-1");
        assert_eq!(evaluation, Evaluation::off(EvaluationReason::Missing));
    }

    #[test]
    fn evaluation_is_deterministic() {
        let mut flags = FeatureFlags::new();
        flags
            .insert(FeatureFlag::new("alpha").enabled(true).rollout(50))
            .unwrap_or_else(|error| panic!("{error}"));
        let first = flags.evaluate("alpha", &FlagContext::new(), "user-42");
        let second = flags.evaluate("alpha", &FlagContext::new(), "user-42");
        assert_eq!(first, second);
        assert_eq!(bucket("alpha", "user-42"), bucket("alpha", "user-42"));
        assert_ne!(bucket("alpha", "user-42"), bucket("alpha", "user-43"));
    }

    #[test]
    fn zero_rollout_disables_and_full_rollout_enables() {
        let mut flags = FeatureFlags::new();
        flags
            .insert(FeatureFlag::new("off").enabled(true).rollout(0))
            .unwrap_or_else(|error| panic!("{error}"));
        flags
            .insert(FeatureFlag::new("on").enabled(true).rollout(100))
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            flags.evaluate("off", &FlagContext::new(), "anyone"),
            Evaluation::off(EvaluationReason::OutOfRollout)
        );
        assert_eq!(
            flags.evaluate("on", &FlagContext::new(), "anyone"),
            Evaluation::on(EvaluationReason::Rollout)
        );
    }

    #[test]
    fn targeting_overrides_rollout() {
        let mut flags = FeatureFlags::new();
        flags
            .insert(
                FeatureFlag::new("beta")
                    .enabled(true)
                    .rollout(0)
                    .rule(TargetingRule::Equals {
                        attribute: "team".to_owned(),
                        value: "platform".to_owned(),
                    }),
            )
            .unwrap_or_else(|error| panic!("{error}"));
        let platform = context(&[("team", "platform")]);
        let other = context(&[("team", "sales")]);
        assert_eq!(
            flags.evaluate("beta", &platform, "user-1"),
            Evaluation::on(EvaluationReason::Targeted)
        );
        assert_eq!(
            flags.evaluate("beta", &other, "user-1"),
            Evaluation::off(EvaluationReason::OutOfRollout)
        );
    }

    #[test]
    fn master_switch_wins_over_targeting() {
        let mut flags = FeatureFlags::new();
        flags
            .insert(
                FeatureFlag::new("gone")
                    .enabled(false)
                    .rule(TargetingRule::Exists {
                        attribute: "team".to_owned(),
                    }),
            )
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            flags.evaluate("gone", &context(&[("team", "x")]), "user-1"),
            Evaluation::off(EvaluationReason::Disabled)
        );
    }

    #[test]
    fn in_rules_match_any_listed_value() {
        let rule = TargetingRule::In {
            attribute: "region".to_owned(),
            values: vec!["eu".to_owned(), "us".to_owned()],
        };
        assert!(rule.matches(&context(&[("region", "eu")])));
        assert!(!rule.matches(&context(&[("region", "apac")])));
        assert!(!rule.matches(&FlagContext::new()));
    }

    #[test]
    fn invalid_definitions_are_rejected() {
        let mut flags = FeatureFlags::new();
        assert_eq!(
            flags.insert(FeatureFlag::new("  ")),
            Err(FlagError::EmptyKey)
        );
        assert_eq!(
            flags.insert(FeatureFlag::new("bad").rollout(101)),
            Err(FlagError::RolloutOutOfRange(101))
        );
        assert!(flags.is_empty());
    }

    #[test]
    fn rollout_is_roughly_proportional() {
        let enabled = (0..2_000)
            .filter(|index| bucket("experiment", &index.to_string()) < 2_500)
            .count();
        let ratio = enabled as f64 / 2_000.0;
        assert!((ratio - 0.25).abs() < 0.03, "observed {ratio}");
    }
}
