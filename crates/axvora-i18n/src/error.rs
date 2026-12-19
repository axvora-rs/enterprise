use thiserror::Error;

/// Localization failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum I18nError {
    #[error("invalid locale `{0}`")]
    InvalidLocale(String),
    #[error("message key `{0}` does not exist")]
    MissingKey(String),
    #[error("message placeholder `{{{0}}}` has no value")]
    MissingArgument(String),
    #[error("message contains an unterminated placeholder starting at `{0}`")]
    UnterminatedPlaceholder(String),
}
