use crate::Locale;

/// Maximum `Accept-Language` ranges considered during negotiation.
///
/// Extra comma-separated ranges beyond this limit are ignored so a hostile
/// header cannot force unbounded allocation while parsing preferences.
pub const MAX_ACCEPT_LANGUAGE_RANGES: usize = 32;

/// The best supported locale for an `Accept-Language` header.
///
/// Ranges are ordered by descending quality and then by their position in the
/// header. `*` matches the first supported locale. Returns `None` when nothing
/// matches. At most [`MAX_ACCEPT_LANGUAGE_RANGES`] ranges are considered.
pub fn negotiate(header: &str, supported: &[Locale]) -> Option<Locale> {
    if supported.is_empty() {
        return None;
    }
    let mut ranges: Vec<(usize, f32, Option<Locale>)> =
        Vec::with_capacity(MAX_ACCEPT_LANGUAGE_RANGES);
    for (order, part) in header.split(',').enumerate() {
        if ranges.len() >= MAX_ACCEPT_LANGUAGE_RANGES {
            break;
        }
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let mut segments = part.split(';');
        let tag = segments.next().unwrap_or_default().trim();
        let mut quality = 1.0f32;
        for parameter in segments {
            let parameter = parameter.trim();
            if let Some(raw) = parameter.strip_prefix("q=") {
                // RFC 9110 restricts weights to `0..=1`; NaN or out-of-range
                // values must not outrank valid ranges.
                quality = raw
                    .parse::<f32>()
                    .ok()
                    .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
                    .unwrap_or(0.0);
            }
        }
        if quality <= 0.0 {
            continue;
        }
        if tag == "*" {
            ranges.push((order, quality, None));
        } else if let Ok(locale) = tag.parse::<Locale>() {
            ranges.push((order, quality, Some(locale)));
        }
    }
    ranges.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    for (_, _, locale) in ranges {
        match locale {
            None => return supported.first().cloned(),
            Some(requested) => {
                if let Some(matched) = best_match(&requested, supported) {
                    return Some(matched.clone());
                }
            }
        }
    }
    None
}

fn best_match<'a>(requested: &Locale, supported: &'a [Locale]) -> Option<&'a Locale> {
    if let Some(exact) = supported.iter().find(|candidate| *candidate == requested) {
        return Some(exact);
    }
    let same_language: Vec<&Locale> = supported
        .iter()
        .filter(|candidate| candidate.language == requested.language)
        .collect();
    same_language
        .iter()
        .copied()
        .find(|candidate| candidate.region.is_none())
        .or_else(|| same_language.first().copied())
}
