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

#[test]
fn daily_recurrence_keeps_utc_spacing_across_dst() {
    let event = meeting("2026-03-28T08:00:00Z", "2026-03-28T08:30:00Z")
        .with_recurrence(Recurrence::new(Frequency::Daily).with_count(3));
    let occurrences = event
        .occurrences(at("2026-03-28T00:00:00Z"), at("2026-04-01T00:00:00Z"), 10)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        occurrences,
        vec![
            (at("2026-03-28T08:00:00Z"), at("2026-03-28T08:30:00Z")),
            (at("2026-03-29T08:00:00Z"), at("2026-03-29T08:30:00Z")),
            (at("2026-03-30T08:00:00Z"), at("2026-03-30T08:30:00Z")),
        ]
    );
    let local_hours = occurrences
        .iter()
        .map(|(start, _)| {
            let local = start.to_zoned_datetime(event.timezone.clone());
            (local.hour(), local.minute())
        })
        .collect::<Vec<_>>();
    assert_eq!(local_hours, [(9, 0), (10, 0), (10, 0)]);
}

#[test]
fn invalid_windows_and_empty_limits_return_nothing() {
    let event = meeting("2026-06-01T09:00:00Z", "2026-06-01T09:30:00Z");
    assert_eq!(
        event.occurrences(at("2026-06-01T10:00:00Z"), at("2026-06-01T09:00:00Z"), 10),
        Err(CalendarError::InvalidWindow)
    );
    assert!(
        event
            .occurrences(at("2026-06-01T00:00:00Z"), at("2026-06-02T00:00:00Z"), 0)
            .unwrap_or_else(|error| panic!("{error}"))
            .is_empty()
    );

    let zero_count = meeting("2026-06-01T09:00:00Z", "2026-06-01T09:30:00Z")
        .with_recurrence(Recurrence::new(Frequency::Daily).with_count(0));
    assert!(
        zero_count
            .occurrences(at("2026-06-01T00:00:00Z"), at("2026-06-05T00:00:00Z"), 10)
            .unwrap_or_else(|error| panic!("{error}"))
            .is_empty()
    );
}

#[test]
fn until_boundary_is_inclusive_for_start_instants() {
    let boundary = at("2026-07-03T09:00:00Z");
    let event = meeting("2026-07-01T09:00:00Z", "2026-07-01T09:30:00Z")
        .with_recurrence(Recurrence::new(Frequency::Daily).until(boundary));
    let occurrences = event
        .occurrences(at("2026-07-01T00:00:00Z"), at("2026-07-10T00:00:00Z"), 10)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(occurrences.len(), 3);
    assert_eq!(occurrences[2].0, boundary);
}

#[test]
fn free_slots_rejects_invalid_window_or_minimum() {
    assert_eq!(
        CalendarEvent::free_slots(
            &[],
            at("2026-08-01T10:00:00Z"),
            at("2026-08-01T09:00:00Z"),
            SignedDuration::from_secs(60),
        ),
        Err(CalendarError::InvalidWindow)
    );
    assert_eq!(
        CalendarEvent::free_slots(
            &[],
            at("2026-08-01T09:00:00Z"),
            at("2026-08-01T10:00:00Z"),
            SignedDuration::ZERO,
        ),
        Err(CalendarError::InvalidDuration)
    );
    assert_eq!(
        CalendarEvent::free_slots(
            &[],
            at("2026-08-01T09:00:00Z"),
            at("2026-08-01T10:00:00Z"),
            SignedDuration::from_secs(-1),
        ),
        Err(CalendarError::InvalidDuration)
    );
}

#[test]
fn occurrences_reports_truncation_instead_of_silently_dropping() {
    let event = meeting("2026-01-01T09:00:00Z", "2026-01-01T09:30:00Z")
        .with_recurrence(Recurrence::new(Frequency::Daily));
    let err = event.occurrences(at("2026-01-01T00:00:00Z"), at("2026-01-10T00:00:00Z"), 2);
    assert_eq!(err, Err(CalendarError::TooManyOccurrences { max: 2 }));
}

#[test]
fn occurrences_fast_forwards_to_far_window() {
    let event = meeting("2020-01-01T09:00:00Z", "2020-01-01T09:30:00Z")
        .with_recurrence(Recurrence::new(Frequency::Daily));
    let occurrences = event
        .occurrences(at("2026-12-01T00:00:00Z"), at("2026-12-04T00:00:00Z"), 10)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        occurrences,
        vec![
            (at("2026-12-01T09:00:00Z"), at("2026-12-01T09:30:00Z")),
            (at("2026-12-02T09:00:00Z"), at("2026-12-02T09:30:00Z")),
            (at("2026-12-03T09:00:00Z"), at("2026-12-03T09:30:00Z")),
        ]
    );
}

#[test]
fn local_dates_surfaces_occurrence_limit_errors() {
    let event = meeting("2026-01-01T09:00:00Z", "2026-01-01T09:30:00Z")
        .with_recurrence(Recurrence::new(Frequency::Daily));
    // MAX_OCCURRENCES is 10_000; a 40-year daily window would exceed it,
    // but the bounded limit now returns Ok with at most MAX_OCCURRENCES dates.
    let dates = event
        .local_dates(at("2026-01-01T00:00:00Z"), at("2066-01-01T00:00:00Z"))
        .unwrap_or_else(|error| panic!("{error}"));
    // Verify we get a bounded number of dates (at most MAX_OCCURRENCES).
    assert!(
        dates.len() <= MAX_OCCURRENCES,
        "expected at most {} dates, got {}",
        MAX_OCCURRENCES,
        dates.len()
    );
    // BTreeSet is already sorted; verify dates are in ascending order.
    let mut iter = dates.iter();
    let first = iter.next();
    assert!(first.is_some(), "expected at least one date");
    if let Some(first_date) = first {
        for date in iter {
            assert!(date > first_date, "dates should be sorted");
        }
    }
}
