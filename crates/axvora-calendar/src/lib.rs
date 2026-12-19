//! Calendar events, simple recurrence, and availability computation.
//!
//! Instants are stored in UTC and rendered in the event's timezone, which keeps
//! comparisons unambiguous across daylight-saving changes. Recurrence supports
//! fixed daily and weekly intervals with an optional count or end date; it is
//! intentionally smaller than full iCalendar RRULE and does not attempt
//! month-length or business-day logic.
//!
//! Availability ignores recurrence when comparing two events directly; use
//! [`CalendarEvent::occurrences`] when recurrence must be considered.

use std::collections::BTreeSet;

use jiff::{SignedDuration, Timestamp, ZonedDateTime, tz::TimeZone};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A half-open UTC interval `[start, end)`.
pub type Interval = (Timestamp, Timestamp);

/// Recurrence interval.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Frequency {
    /// Repeats every 24 hours of UTC time.
    Daily,
    /// Repeats every 7 days of UTC time.
    Weekly,
}

impl Frequency {
    fn step(self) -> SignedDuration {
        match self {
            Self::Daily => SignedDuration::from_secs(86_400),
            Self::Weekly => SignedDuration::from_secs(604_800),
        }
    }
}

/// How an event repeats.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Recurrence {
    pub frequency: Frequency,
    /// Total occurrences including the first. `None` means unbounded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// No occurrence starts after this instant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
}

impl Recurrence {
    /// Starts an unbounded recurrence with the given frequency.
    pub fn new(frequency: Frequency) -> Self {
        Self {
            frequency,
            count: None,
            until: None,
        }
    }

    /// Limits the recurrence to `count` total occurrences including the first.
    pub fn with_count(mut self, count: u32) -> Self {
        self.count = Some(count);
        self
    }

    /// Stops recurrence once an occurrence would start after `until`.
    pub fn until(mut self, until: Timestamp) -> Self {
        self.until = Some(until);
        self
    }
}

/// A calendar event occurrence definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalendarEvent {
    /// Stable event identifier.
    pub id: String,
    /// Human-readable event title.
    pub title: String,
    /// Start instant in UTC.
    pub start: Timestamp,
    /// Exclusive end instant in UTC.
    pub end: Timestamp,
    /// Timezone used for local rendering.
    pub timezone: TimeZone,
    /// Optional repetition rule.
    pub recurrence: Option<Recurrence>,
}

impl CalendarEvent {
    /// Builds a validated single event.
    ///
    /// The identifier and title must not be blank, and `end` must be after
    /// `start`.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        start: Timestamp,
        end: Timestamp,
        timezone: TimeZone,
    ) -> Result<Self, CalendarError> {
        let id = id.into();
        let title = title.into();
        if id.trim().is_empty() {
            return Err(CalendarError::InvalidEvent("event id is empty".to_owned()));
        }
        if title.trim().is_empty() {
            return Err(CalendarError::InvalidEvent(
                "event title is empty".to_owned(),
            ));
        }
        if end <= start {
            return Err(CalendarError::InvalidRange);
        }
        Ok(Self {
            id,
            title,
            start,
            end,
            timezone,
            recurrence: None,
        })
    }

    /// Attaches a recurrence rule, replacing any previous rule.
    pub fn with_recurrence(mut self, recurrence: Recurrence) -> Self {
        self.recurrence = Some(recurrence);
        self
    }

    /// Length of one occurrence.
    pub fn duration(&self) -> SignedDuration {
        self.end - self.start
    }

    /// Start instant in the event's local timezone.
    pub fn local_start(&self) -> ZonedDateTime {
        self.start.to_zoned_datetime(self.timezone.clone())
    }

    /// Whether two single occurrences overlap. Touching endpoints do not
    /// overlap.
    pub fn overlaps(&self, other: &Self) -> bool {
        self.start < other.end && self.end > other.start
    }

    /// Occurrences that intersect `[window_start, window_end)`, capped at
    /// `max` results. Recurrence counts and `until` bounds are honoured.
    ///
    /// Recurrence steps advance by fixed UTC durations, so a daily local
    /// meeting shifts by one hour of wall-clock time across a daylight-saving
    /// transition. Callers that need local-time recurrence should expand and
    /// adjust occurrences themselves.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::InvalidWindow`] for an empty/inverted window,
    /// [`CalendarError::TooManyOccurrences`] when more than `max` matching
    /// occurrences exist, or [`CalendarError::TimestampOutOfRange`] when
    /// recurrence arithmetic exceeds the supported timestamp range.
    pub fn occurrences(
        &self,
        window_start: Timestamp,
        window_end: Timestamp,
        max: usize,
    ) -> Result<Vec<Interval>, CalendarError> {
        if window_end <= window_start {
            return Err(CalendarError::InvalidWindow);
        }
        if max == 0 {
            return Ok(Vec::new());
        }
        let duration = self.duration();
        let Some(recurrence) = &self.recurrence else {
            if self.end > window_start && self.start < window_end {
                return Ok(vec![(self.start, self.end)]);
            }
            return Ok(Vec::new());
        };

        let limit = u64::from(recurrence.count.unwrap_or(u32::MAX));
        let step = recurrence.frequency.step();
        let step_secs = step.as_secs();
        if step_secs <= 0 {
            return Err(CalendarError::InvalidEvent(
                "recurrence step must be positive".to_owned(),
            ));
        }

        // Fast-forward: first candidate is the occurrence whose end could intersect window_start.
        let mut index = 0u64;
        let mut start = self.start;
        let earliest_start_secs = window_start
            .as_second()
            .saturating_sub(duration.as_secs().max(0));
        let start_secs = start.as_second();
        if start_secs < earliest_start_secs {
            let delta = i128::from(earliest_start_secs) - i128::from(start_secs);
            let skip = (delta / i128::from(step_secs)).min(i128::from(limit)) as u64;
            if skip > 0 {
                // Advance by skip steps using whole-second arithmetic (step is whole seconds).
                let advance_secs = (skip as i64).saturating_mul(step_secs);
                let new_secs = start_secs.saturating_add(advance_secs);
                start = Timestamp::new(new_secs, start.subsec_nanosecond())
                    .map_err(|_| CalendarError::TimestampOutOfRange)?;
                index = skip;
            }
            // Fix integer-division rounding so we don't miss the first intersecting occurrence.
            while index < limit {
                let end = start
                    .checked_add(duration)
                    .map_err(|_| CalendarError::TimestampOutOfRange)?;
                if end > window_start || start >= window_start {
                    // Step back once if previous still intersects (handles boundary).
                    break;
                }
                start = start
                    .checked_add(step)
                    .map_err(|_| CalendarError::TimestampOutOfRange)?;
                index += 1;
            }
            while index > 0 {
                let prev = start
                    .checked_sub(step)
                    .map_err(|_| CalendarError::TimestampOutOfRange)?;
                let prev_end = prev
                    .checked_add(duration)
                    .map_err(|_| CalendarError::TimestampOutOfRange)?;
                if prev_end <= window_start {
                    break;
                }
                if let Some(until) = recurrence.until
                    && prev > until
                {
                    break;
                }
                start = prev;
                index -= 1;
            }
        }

        let mut occurrences = Vec::new();
        while index < limit {
            if let Some(until) = recurrence.until
                && start > until
            {
                break;
            }
            if start >= window_end {
                break;
            }
            let end = start
                .checked_add(duration)
                .map_err(|_| CalendarError::TimestampOutOfRange)?;
            if end > window_start {
                if occurrences.len() >= max {
                    return Err(CalendarError::TooManyOccurrences { max });
                }
                occurrences.push((start, end));
            }
            start = start
                .checked_add(step)
                .map_err(|_| CalendarError::TimestampOutOfRange)?;
            index += 1;
        }
        Ok(occurrences)
    }

    /// Free intervals inside `[window_start, window_end)` after subtracting all
    /// busy occurrences, keeping only gaps of at least `minimum`.
    ///
    /// Overlapping and touching occupied intervals are merged before gaps are
    /// measured.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::InvalidWindow`] when the window is empty or
    /// inverted, [`CalendarError::InvalidDuration`] when `minimum` is not
    /// positive, [`CalendarError::TooManyOccurrences`] when an event has more
    /// than [`MAX_OCCURRENCES`] matches in the window, or any other
    /// occurrence-expansion error from the supplied events.
    pub fn free_slots(
        busy: &[Self],
        window_start: Timestamp,
        window_end: Timestamp,
        minimum: SignedDuration,
    ) -> Result<Vec<Interval>, CalendarError> {
        if window_end <= window_start {
            return Err(CalendarError::InvalidWindow);
        }
        if minimum <= SignedDuration::ZERO {
            return Err(CalendarError::InvalidDuration);
        }
        let mut intervals = Vec::new();
        for event in busy {
            for (start, end) in event.occurrences(window_start, window_end, MAX_OCCURRENCES)? {
                let start = start.max(window_start);
                let end = end.min(window_end);
                if start < end {
                    intervals.push((start, end));
                }
            }
        }
        intervals.sort_by_key(|(start, _)| *start);
        let mut merged: Vec<(Timestamp, Timestamp)> = Vec::new();
        for (start, end) in intervals {
            match merged.last_mut() {
                Some(last) if start <= last.1 => {
                    if end > last.1 {
                        last.1 = end;
                    }
                }
                _ => merged.push((start, end)),
            }
        }
        let mut slots = Vec::new();
        let mut cursor = window_start;
        for (start, end) in merged {
            if start > cursor && start - cursor >= minimum {
                slots.push((cursor, start));
            }
            if end > cursor {
                cursor = end;
            }
        }
        if window_end > cursor && window_end - cursor >= minimum {
            slots.push((cursor, window_end));
        }
        Ok(slots)
    }

    /// Distinct local dates touched by an occurrence set.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::InvalidWindow`], [`CalendarError::TooManyOccurrences`]
    /// when the window intersects more than [`MAX_OCCURRENCES`] occurrences,
    /// or [`CalendarError::TimestampOutOfRange`] from occurrence expansion.
    pub fn local_dates(
        &self,
        window_start: Timestamp,
        window_end: Timestamp,
    ) -> Result<BTreeSet<String>, CalendarError> {
        let mut dates = BTreeSet::new();
        for (start, _) in self.occurrences(window_start, window_end, MAX_OCCURRENCES)? {
            dates.insert(
                start
                    .to_zoned_datetime(self.timezone.clone())
                    .date()
                    .to_string(),
            );
        }
        Ok(dates)
    }
}

/// Maximum occurrences expanded per event when computing free slots or local dates.
pub const MAX_OCCURRENCES: usize = 10_000;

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

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
