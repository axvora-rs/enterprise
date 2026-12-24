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
    /// Creates a transition. `event` triggers a move from `from` to `to`.
    ///
    /// Labels are validated by [`WorkflowBuilder::build`]; blank or
    /// whitespace-padded labels are rejected there.
    ///
    /// ```
    /// use axvora_workflow::Transition;
    ///
    /// let transition = Transition::new("submit", "draft", "submitted");
    /// assert_eq!(transition.event, "submit");
    /// ```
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
    /// Starts a builder for a workflow with the given name and initial state.
    ///
    /// ```
    /// use axvora_workflow::WorkflowDefinition;
    ///
    /// let definition = WorkflowDefinition::builder("order", "draft")
    ///     .build()?;
    /// assert_eq!(definition.initial(), "draft");
    /// # Ok::<(), axvora_workflow::WorkflowError>(())
    /// ```
    pub fn new(name: impl Into<String>, initial: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            initial: initial.into(),
            transitions: Vec::new(),
            terminal: BTreeSet::new(),
        }
    }

    /// Adds a transition and returns the builder for chaining.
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

    /// Validates the graph and produces an immutable definition.
    ///
    /// Fails on a blank name or label, duplicate `(from, event)` pairs,
    /// unknown terminal states, and terminal states with outgoing transitions.
    pub fn build(self) -> Result<WorkflowDefinition, WorkflowError> {
        validate_label("workflow name", &self.name)?;
        validate_label("initial state", &self.initial)?;
        let mut states = BTreeSet::new();
        states.insert(self.initial.clone());
        let mut transitions = BTreeMap::new();
        for transition in &self.transitions {
            validate_label("event name", &transition.event)?;
            validate_label("source state", &transition.from)?;
            validate_label("target state", &transition.to)?;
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
            validate_label("terminal state", state)?;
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
    /// Returns a builder for a new workflow.
    ///
    /// ```
    /// use axvora_workflow::{Transition, WorkflowDefinition};
    ///
    /// let definition = WorkflowDefinition::builder("order", "draft")
    ///     .transition(Transition::new("submit", "draft", "submitted"))
    ///     .build()?;
    /// assert_eq!(definition.name(), "order");
    /// # Ok::<(), axvora_workflow::WorkflowError>(())
    /// ```
    pub fn builder(name: impl Into<String>, initial: impl Into<String>) -> WorkflowBuilder {
        WorkflowBuilder::new(name, initial)
    }

    /// Workflow name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// State a new instance starts in.
    pub fn initial(&self) -> &str {
        &self.initial
    }

    /// All states referenced by the workflow, in sorted order.
    pub fn states(&self) -> impl Iterator<Item = &str> {
        self.states.iter().map(String::as_str)
    }

    /// Returns `true` when `state` is part of this definition.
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

    /// Returns `true` when `state` exists and has no outgoing transitions.
    pub fn is_terminal(&self, state: &str) -> bool {
        self.is_state(state) && !self.transitions.keys().any(|(from, _)| from == state)
    }

    /// Events accepted from `state`, in sorted order.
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

    /// Creates a live instance positioned at the initial state.
    ///
    /// ```
    /// use axvora_workflow::WorkflowDefinition;
    ///
    /// let definition = WorkflowDefinition::builder("order", "draft").build()?;
    /// let instance = definition.start();
    /// assert_eq!(instance.current(), "draft");
    /// # Ok::<(), axvora_workflow::WorkflowError>(())
    /// ```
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

/// Maximum transition history retained on a live workflow instance.
///
/// Long-lived instances that keep applying events without external archival
/// would otherwise grow without bound. Callers that need durable audit trails
/// should persist history outside the in-memory instance.
pub const MAX_HISTORY_ENTRIES: usize = 10_000;

/// A live instance of a workflow definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkflowInstance {
    definition: WorkflowDefinition,
    current: String,
    history: Vec<HistoryEntry>,
}

impl WorkflowInstance {
    /// Current state.
    pub fn current(&self) -> &str {
        &self.current
    }

    /// Applied transitions in order.
    pub fn history(&self) -> &[HistoryEntry] {
        &self.history
    }

    /// Definition this instance follows.
    pub fn definition(&self) -> &WorkflowDefinition {
        &self.definition
    }

    /// Returns `true` when the current state has no outgoing transitions.
    pub fn is_terminal(&self) -> bool {
        self.definition.is_terminal(&self.current)
    }

    /// Events accepted from the current state.
    pub fn available_events(&self) -> Vec<&str> {
        self.definition.events_from(&self.current)
    }

    /// Applies an event, returning the new state. Invalid events leave the
    /// instance untouched.
    ///
    /// ```
    /// use axvora_workflow::{Transition, WorkflowDefinition};
    ///
    /// let definition = WorkflowDefinition::builder("order", "draft")
    ///     .transition(Transition::new("submit", "draft", "submitted"))
    ///     .build()?;
    /// let mut instance = definition.start();
    /// assert_eq!(instance.apply("submit")?, "submitted");
    /// assert_eq!(instance.history().len(), 1);
    /// # Ok::<(), axvora_workflow::WorkflowError>(())
    /// ```
    pub fn apply(&mut self, event: &str) -> Result<&str, WorkflowError> {
        if self.is_terminal() {
            return Err(WorkflowError::Terminal(self.current.clone()));
        }
        if self.history.len() >= MAX_HISTORY_ENTRIES {
            return Err(WorkflowError::HistoryLimit {
                max: MAX_HISTORY_ENTRIES,
            });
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
    #[error("workflow history exceeded {max} entries; archive or reset the instance")]
    HistoryLimit { max: usize },
}

/// Rejects blank labels and labels with leading or trailing whitespace, which
/// would otherwise create states or events that are impossible to target
/// reliably.
fn validate_label(kind: &str, value: &str) -> Result<(), WorkflowError> {
    if value.is_empty() || value.trim() != value {
        return Err(WorkflowError::InvalidDefinition(format!(
            "{kind} `{value}` must be non-empty and free of surrounding whitespace"
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
