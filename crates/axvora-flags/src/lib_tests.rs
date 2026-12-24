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
    let oversized: Vec<String> = (0..MAX_TARGETING_VALUES + 1)
        .map(|index| format!("v{index}"))
        .collect();
    assert_eq!(
        flags.insert(FeatureFlag::new("in-bound").rule(TargetingRule::In {
            attribute: "region".to_owned(),
            values: oversized.clone(),
        })),
        Err(FlagError::TooManyTargetingValues {
            count: MAX_TARGETING_VALUES + 1,
            max: MAX_TARGETING_VALUES,
        })
    );
    let over_limit = TargetingRule::In {
        attribute: "region".to_owned(),
        values: oversized,
    };
    assert!(!over_limit.matches(&context(&[("region", "v0")])));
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

#[test]
fn failed_load_keeps_the_previous_registry() {
    let mut flags = FeatureFlags::new();
    flags
        .insert(FeatureFlag::new("kept").enabled(true))
        .unwrap_or_else(|error| panic!("{error}"));

    let replacement = [
        FeatureFlag::new("replacement").enabled(true),
        FeatureFlag::new("bad").rollout(200),
    ];
    assert_eq!(
        flags.load(replacement),
        Err(FlagError::RolloutOutOfRange(200))
    );
    assert_eq!(flags.len(), 1);
    assert!(flags.get("kept").is_some());
    assert!(flags.get("replacement").is_none());

    assert!(flags.load([FeatureFlag::new("only").enabled(true)]).is_ok());
    assert_eq!(flags.len(), 1);
    assert!(flags.get("only").is_some());
}
