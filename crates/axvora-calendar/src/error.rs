//! Calendar error types and timestamp helpers.

use jiff::{SignedDuration, Timestamp};
use thiserror::Error;

/// Maximum occurrences expanded per event when computing free slots or local dates.
pub const MAX_OCCURRENCES: usize = 10_000;

pub(crate) fn timestamp_oor<E>(_: E) -> CalendarError {
    // jiff range failures carry no tenant/secret data; CalendarError stays
    // `Eq` for deterministic tests, so the source is intentionally classified
    // rather than chained.
    CalendarError::TimestampOutOfRange
}

pub(crate) fn checked_timestamp_add(
    start: Timestamp,
    duration: SignedDuration,
) -> Result<Timestamp, CalendarError> {
    start.checked_add(duration).map_err(timestamp_oor)
}

/// Calendar failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum CalendarError {
    #[error("invalid event: {0}")]
    InvalidEvent(String),
    #[error("event end must be after its start")]
    InvalidRange,
    #[error("window end must be after its start")]
    InvalidWindow,
    #[error("minimum duration must be positive")]
    InvalidDuration,
    #[error("event recurrence exceeds the supported timestamp range")]
    TimestampOutOfRange,
    #[error(
        "event recurrence produced more than {max} occurrences; narrow the window or raise the limit"
    )]
    TooManyOccurrences { max: usize },
}
