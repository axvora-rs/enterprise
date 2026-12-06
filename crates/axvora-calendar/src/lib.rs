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
    Daily,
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
    pub fn new(frequency: Frequency) -> Self {
        Self {
            frequency,
            count: None,
            until: None,
        }
    }

    pub fn with_count(mut self, count: u32) -> Self {
        self.count = Some(count);
        self
    }

    pub fn until(mut self, until: Timestamp) -> Self {
        self.until = Some(until);
        self
    }
}

/// A calendar event occurrence definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalendarEvent {
    pub id: String,
    pub title: String,
    pub start: Timestamp,
    pub end: Timestamp,
    pub timezone: TimeZone,
    pub recurrence: Option<Recurrence>,
}

impl CalendarEvent {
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

    pub fn with_recurrence(mut self, recurrence: Recurrence) -> Self {
        self.recurrence = Some(recurrence);
        self
    }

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
        let limit = recurrence.count.unwrap_or(u32::MAX);
        let mut start = self.start;
        let mut index = 0u32;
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
                occurrences.push((start, end));
                if occurrences.len() >= max {
                    break;
                }
            }
            start = start
                .checked_add(recurrence.frequency.step())
                .map_err(|_| CalendarError::TimestampOutOfRange)?;
            index += 1;
        }
        Ok(occurrences)
    }

    /// Free intervals inside `[window_start, window_end)` after subtracting all
    /// busy occurrences, keeping only gaps of at least `minimum`.
    pub fn free_slots(
        busy: &[Self],
        window_start: Timestamp,
        window_end: Timestamp,
        minimum: SignedDuration,
    ) -> Result<Vec<Interval>, CalendarError> {
        if window_end <= window_start {
            return Err(CalendarError::InvalidWindow);
        }
        let mut intervals = Vec::new();
        for event in busy {
            for (start, end) in event.occurrences(window_start, window_end, 10_000)? {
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
    pub fn local_dates(
        &self,
        window_start: Timestamp,
        window_end: Timestamp,
    ) -> Result<BTreeSet<String>, CalendarError> {
        let mut dates = BTreeSet::new();
        for (start, _) in self.occurrences(window_start, window_end, 10_000)? {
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

/// Calendar failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum CalendarError {
    #[error("invalid event: {0}")]
    InvalidEvent(String),
    #[error("event end must be after its start")]
    InvalidRange,
    #[error("window end must be after its start")]
    InvalidWindow,
    #[error("event recurrence exceeds the supported timestamp range")]
    TimestampOutOfRange,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> Timestamp {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }

    fn berlin() -> TimeZone {
        TimeZone::get("Europe/Berlin").unwrap_or_else(|error| panic!("{error}"))
    }

    fn meeting(start: &str, end: &str) -> CalendarEvent {
        CalendarEvent::new("e1", "Standup", at(start), at(end), berlin())
            .unwrap_or_else(|error| panic!("{error}"))
    }

    #[test]
    fn rejects_inverted_ranges() {
        assert_eq!(
            CalendarEvent::new(
                "e",
                "Bad",
                at("2026-01-01T10:00:00Z"),
                at("2026-01-01T09:00:00Z"),
                TimeZone::get("UTC").unwrap_or_else(|error| panic!("{error}"))
            ),
            Err(CalendarError::InvalidRange)
        );
    }

    #[test]
    fn converts_to_local_timezone() {
        let event = meeting("2026-01-15T09:00:00Z", "2026-01-15T10:00:00Z");
        let local = event.local_start();
        assert_eq!(local.date().to_string(), "2026-01-15");
        assert_eq!((local.hour(), local.minute()), (10, 0));
    }

    #[test]
    fn timezone_rules_apply_daylight_saving_offsets() {
        let event = meeting("2026-03-29T00:30:00Z", "2026-03-29T01:30:00Z");
        let local_start = event.local_start();
        let local_end = event.end.to_zoned_datetime(event.timezone.clone());

        assert_eq!((local_start.hour(), local_start.minute()), (1, 30));
        assert_eq!((local_end.hour(), local_end.minute()), (3, 30));
        assert_eq!(event.duration(), SignedDuration::from_secs(60 * 60));
    }

    #[test]
    fn weekly_recurrence_respects_count_and_window() {
        let event = meeting("2026-01-05T09:00:00Z", "2026-01-05T09:30:00Z")
            .with_recurrence(Recurrence::new(Frequency::Weekly).with_count(3));
        let occurrences = event
            .occurrences(at("2026-01-01T00:00:00Z"), at("2026-02-01T00:00:00Z"), 10)
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(occurrences.len(), 3);
        assert_eq!(occurrences[2].0, at("2026-01-19T09:00:00Z"));
    }

    #[test]
    fn until_bounds_daily_recurrence() {
        let event = meeting("2026-01-01T08:00:00Z", "2026-01-01T09:00:00Z")
            .with_recurrence(Recurrence::new(Frequency::Daily).until(at("2026-01-03T23:59:59Z")));
        let occurrences = event
            .occurrences(at("2026-01-01T00:00:00Z"), at("2026-02-01T00:00:00Z"), 100)
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(occurrences.len(), 3);
    }

    #[test]
    fn overlap_ignores_touching_endpoints() {
        let first = meeting("2026-03-01T09:00:00Z", "2026-03-01T10:00:00Z");
        let touching = meeting("2026-03-01T10:00:00Z", "2026-03-01T11:00:00Z");
        let overlapping = meeting("2026-03-01T09:30:00Z", "2026-03-01T10:30:00Z");
        assert!(!first.overlaps(&touching));
        assert!(first.overlaps(&overlapping));
    }

    #[test]
    fn free_slots_subtract_and_merge_busy_events() {
        let busy = [
            meeting("2026-04-01T09:00:00Z", "2026-04-01T10:00:00Z"),
            meeting("2026-04-01T09:30:00Z", "2026-04-01T11:00:00Z"),
            meeting("2026-04-01T13:00:00Z", "2026-04-01T14:00:00Z"),
        ];
        let slots = CalendarEvent::free_slots(
            &busy,
            at("2026-04-01T08:00:00Z"),
            at("2026-04-01T17:00:00Z"),
            SignedDuration::from_secs(30 * 60),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            slots,
            vec![
                (at("2026-04-01T08:00:00Z"), at("2026-04-01T09:00:00Z")),
                (at("2026-04-01T11:00:00Z"), at("2026-04-01T13:00:00Z")),
                (at("2026-04-01T14:00:00Z"), at("2026-04-01T17:00:00Z")),
            ]
        );
    }

    #[test]
    fn local_dates_use_event_timezone() {
        let event = meeting("2026-05-01T22:30:00Z", "2026-05-01T23:30:00Z");
        let dates = event
            .local_dates(at("2026-05-01T00:00:00Z"), at("2026-05-02T00:00:00Z"))
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(dates.contains("2026-05-02"));
        assert!(!dates.contains("2026-05-01"));
    }
}
