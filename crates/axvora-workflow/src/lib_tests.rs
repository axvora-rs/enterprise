use super::*;

fn order_workflow() -> WorkflowDefinition {
    WorkflowDefinition::builder("order", "draft")
        .transition(Transition::new("submit", "draft", "submitted"))
        .transition(Transition::new("approve", "submitted", "approved"))
        .transition(Transition::new("reject", "submitted", "rejected"))
        .terminal("approved")
        .terminal("rejected")
        .build()
        .unwrap_or_else(|error| panic!("{error}"))
}

#[test]
fn applies_a_valid_path_and_records_history() {
    let mut instance = order_workflow().start();
    assert_eq!(instance.current(), "draft");
    assert_eq!(
        instance
            .apply("submit")
            .unwrap_or_else(|error| panic!("{error}")),
        "submitted"
    );
    instance
        .apply("approve")
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(instance.current(), "approved");
    assert!(instance.is_terminal());
    assert_eq!(instance.history().len(), 2);
    assert_eq!(instance.history()[0].from, "draft");
}

#[test]
fn invalid_events_do_not_mutate_state() {
    let mut instance = order_workflow().start();
    assert_eq!(
        instance.apply("approve"),
        Err(WorkflowError::InvalidTransition {
            from: "draft".to_owned(),
            event: "approve".to_owned(),
        })
    );
    assert_eq!(instance.current(), "draft");
    assert!(instance.history().is_empty());
}

#[test]
fn terminal_states_reject_further_events() {
    let mut instance = order_workflow().start();
    instance
        .apply("submit")
        .unwrap_or_else(|error| panic!("{error}"));
    instance
        .apply("reject")
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        instance.apply("submit"),
        Err(WorkflowError::Terminal("rejected".to_owned()))
    );
}

#[test]
fn definitions_reject_duplicate_and_terminal_transitions() {
    let duplicate = WorkflowDefinition::builder("dup", "a")
        .transition(Transition::new("go", "a", "b"))
        .transition(Transition::new("go", "a", "c"))
        .build();
    assert!(matches!(
        duplicate,
        Err(WorkflowError::InvalidDefinition(_))
    ));

    let terminal = WorkflowDefinition::builder("term", "a")
        .transition(Transition::new("go", "a", "b"))
        .terminal("a")
        .build();
    assert!(matches!(terminal, Err(WorkflowError::InvalidDefinition(_))));
}

#[test]
fn events_from_reports_available_transitions() {
    let definition = order_workflow();
    assert_eq!(definition.events_from("submitted"), ["approve", "reject"]);
    assert!(definition.events_from("approved").is_empty());
    assert!(definition.is_terminal("approved"));
    assert!(definition.is_state("draft"));
}

#[test]
fn states_and_terminals_are_sorted_and_complete() {
    let definition = order_workflow();
    let states: Vec<_> = definition.states().collect();
    assert_eq!(states, ["approved", "draft", "rejected", "submitted"]);
    let terminals: Vec<_> = definition.terminal_states().collect();
    assert_eq!(terminals, ["approved", "rejected"]);
    assert_eq!(order_workflow().start().available_events(), ["submit"]);
}

#[test]
fn blank_and_padded_labels_are_rejected() {
    let blank_name = WorkflowDefinition::builder(" ", "draft").build();
    assert!(matches!(
        blank_name,
        Err(WorkflowError::InvalidDefinition(_))
    ));

    let blank_initial = WorkflowDefinition::builder("order", "").build();
    assert!(matches!(
        blank_initial,
        Err(WorkflowError::InvalidDefinition(_))
    ));

    let blank_event = WorkflowDefinition::builder("order", "draft")
        .transition(Transition::new("", "draft", "submitted"))
        .build();
    assert!(matches!(
        blank_event,
        Err(WorkflowError::InvalidDefinition(_))
    ));

    let padded_state = WorkflowDefinition::builder("order", "draft")
        .transition(Transition::new("submit", " draft", "submitted"))
        .build();
    assert!(matches!(
        padded_state,
        Err(WorkflowError::InvalidDefinition(_))
    ));
}

#[test]
fn blank_terminal_state_is_rejected() {
    let result = WorkflowDefinition::builder("order", "draft")
        .transition(Transition::new("submit", "draft", "submitted"))
        .terminal("")
        .build();
    assert!(matches!(result, Err(WorkflowError::InvalidDefinition(_))));
}

#[test]
fn history_entries_record_timestamps_and_definition_is_shared() {
    let mut instance = order_workflow().start();
    let start = jiff::Timestamp::now();
    let expected = instance.definition().name().to_owned();
    instance
        .apply("submit")
        .unwrap_or_else(|error| panic!("{error}"));
    let entry = &instance.history()[0];
    assert_eq!(entry.event, "submit");
    assert_eq!(entry.to, "submitted");
    assert!(entry.at >= start);
    assert_eq!(instance.definition().name(), expected);
}

#[test]
fn apply_rejects_history_growth_beyond_the_configured_limit() {
    // Two-state ping-pong so the instance never reaches a terminal state.
    let definition = WorkflowDefinition::builder("ping", "a")
        .transition(Transition::new("to_b", "a", "b"))
        .transition(Transition::new("to_a", "b", "a"))
        .build()
        .unwrap_or_else(|error| panic!("{error}"));
    let mut instance = definition.start();
    for index in 0..MAX_HISTORY_ENTRIES {
        let event = if index % 2 == 0 { "to_b" } else { "to_a" };
        instance
            .apply(event)
            .unwrap_or_else(|error| panic!("apply {index}: {error}"));
    }
    assert_eq!(instance.history().len(), MAX_HISTORY_ENTRIES);
    assert_eq!(
        instance.apply("to_b"),
        Err(WorkflowError::HistoryLimit {
            max: MAX_HISTORY_ENTRIES
        })
    );
    assert_eq!(instance.history().len(), MAX_HISTORY_ENTRIES);
}
