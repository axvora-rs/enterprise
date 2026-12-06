//! Deterministic workflow state machines.
//!
//! A workflow is a set of named states plus event-driven transitions. Given the
//! same current state and event, an instance always performs the same
//! transition, which makes workflows auditable and testable. Side effects
//! belong to callers reacting to transition history.
//!
//! Terminal states have no outgoing transitions. Applying an event that is not
//! allowed fails without mutating the instance.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A directed transition triggered by an event.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub event: String,
    pub from: String,
    pub to: String,
}

impl Transition {
    pub fn new(event: impl Into<String>, from: impl Into<String>, to: impl Into<String>) -> Self {
        Self {
            event: event.into(),
            from: from.into(),
            to: to.into(),
        }
    }
}

/// Builds and validates a [`WorkflowDefinition`].
#[derive(Clone, Debug)]
pub struct WorkflowBuilder {
    name: String,
    initial: String,
    transitions: Vec<Transition>,
    terminal: BTreeSet<String>,
}

impl WorkflowBuilder {
    pub fn new(name: impl Into<String>, initial: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            initial: initial.into(),
            transitions: Vec::new(),
            terminal: BTreeSet::new(),
        }
    }

    pub fn transition(mut self, transition: Transition) -> Self {
        self.transitions.push(transition);
        self
    }

    /// Marks a state as terminal. Terminal states may not have outgoing
    /// transitions.
    pub fn terminal(mut self, state: impl Into<String>) -> Self {
        self.terminal.insert(state.into());
        self
    }

    pub fn build(self) -> Result<WorkflowDefinition, WorkflowError> {
        if self.name.trim().is_empty() {
            return Err(WorkflowError::InvalidDefinition(
                "workflow name is empty".to_owned(),
            ));
        }
        let mut states = BTreeSet::new();
        states.insert(self.initial.clone());
        let mut transitions = BTreeMap::new();
        for transition in &self.transitions {
            states.insert(transition.from.clone());
            states.insert(transition.to.clone());
            let key = (transition.from.clone(), transition.event.clone());
            if transitions.insert(key, transition.to.clone()).is_some() {
                return Err(WorkflowError::InvalidDefinition(format!(
                    "duplicate transition `{}` from `{}`",
                    transition.event, transition.from
                )));
            }
        }
        for state in &self.terminal {
            if !states.contains(state) {
                return Err(WorkflowError::InvalidDefinition(format!(
                    "terminal state `{state}` is not used by any transition"
                )));
            }
            if transitions.keys().any(|(from, _)| from == state) {
                return Err(WorkflowError::InvalidDefinition(format!(
                    "terminal state `{state}` has outgoing transitions"
                )));
            }
        }
        Ok(WorkflowDefinition {
            name: self.name,
            initial: self.initial,
            states,
            transitions,
        })
    }
}

/// An immutable workflow graph.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkflowDefinition {
    name: String,
    initial: String,
    states: BTreeSet<String>,
    transitions: BTreeMap<(String, String), String>,
}

impl WorkflowDefinition {
    pub fn builder(name: impl Into<String>, initial: impl Into<String>) -> WorkflowBuilder {
        WorkflowBuilder::new(name, initial)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn initial(&self) -> &str {
        &self.initial
    }

    pub fn states(&self) -> impl Iterator<Item = &str> {
        self.states.iter().map(String::as_str)
    }

    pub fn is_state(&self, state: &str) -> bool {
        self.states.contains(state)
    }

    /// States with no outgoing transitions.
    pub fn terminal_states(&self) -> impl Iterator<Item = &str> {
        self.states
            .iter()
            .filter(|state| !self.transitions.keys().any(|(from, _)| from == *state))
            .map(String::as_str)
    }

    pub fn is_terminal(&self, state: &str) -> bool {
        self.is_state(state) && !self.transitions.keys().any(|(from, _)| from == state)
    }

    /// Events accepted from `state`.
    pub fn events_from(&self, state: &str) -> Vec<&str> {
        self.transitions
            .keys()
            .filter(|(from, _)| from == state)
            .map(|(_, event)| event.as_str())
            .collect()
    }

    fn target(&self, state: &str, event: &str) -> Option<&String> {
        self.transitions.get(&(state.to_owned(), event.to_owned()))
    }

    pub fn start(&self) -> WorkflowInstance {
        WorkflowInstance {
            definition: self.clone(),
            current: self.initial.clone(),
            history: Vec::new(),
        }
    }
}

/// One applied transition.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub event: String,
    pub from: String,
    pub to: String,
    pub at: Timestamp,
}

/// A live instance of a workflow definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkflowInstance {
    definition: WorkflowDefinition,
    current: String,
    history: Vec<HistoryEntry>,
}

impl WorkflowInstance {
    pub fn current(&self) -> &str {
        &self.current
    }

    pub fn history(&self) -> &[HistoryEntry] {
        &self.history
    }

    pub fn definition(&self) -> &WorkflowDefinition {
        &self.definition
    }

    pub fn is_terminal(&self) -> bool {
        self.definition.is_terminal(&self.current)
    }

    pub fn available_events(&self) -> Vec<&str> {
        self.definition.events_from(&self.current)
    }

    /// Applies an event, returning the new state. Invalid events leave the
    /// instance untouched.
    pub fn apply(&mut self, event: &str) -> Result<&str, WorkflowError> {
        if self.is_terminal() {
            return Err(WorkflowError::Terminal(self.current.clone()));
        }
        let Some(target) = self.definition.target(&self.current, event) else {
            return Err(WorkflowError::InvalidTransition {
                from: self.current.clone(),
                event: event.to_owned(),
            });
        };
        let target = target.clone();
        self.history.push(HistoryEntry {
            event: event.to_owned(),
            from: self.current.clone(),
            to: target.clone(),
            at: Timestamp::now(),
        });
        self.current = target;
        Ok(&self.current)
    }
}

/// Workflow failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum WorkflowError {
    #[error("invalid workflow definition: {0}")]
    InvalidDefinition(String),
    #[error("event `{event}` is not allowed from state `{from}`")]
    InvalidTransition { from: String, event: String },
    #[error("state `{0}` is terminal")]
    Terminal(String),
}

#[cfg(test)]
mod tests {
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
}
