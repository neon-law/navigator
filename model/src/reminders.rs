//! Reminders on deadlines and tasks (Waleed, 2026-12-05): the quick picks, how a reminder reads, and the limits Google
//! Calendar sets. Shared by the store, which saves and mirrors them, and the drawer, which offers them.

/// The longest reminder Google accepts: four weeks before.
pub const MAX_MINUTES: i64 = 40_320;
/// The most reminders one item carries (Google's own limit).
pub const MAX_COUNT: usize = 5;

/// The quick picks, longest first: 1 week, 4 days, 1 day and 5 hours before.
pub const QUICK_PICKS: [i64; 4] = [10_080, 5_760, 1_440, 300];

/// A list of reminders as stored: each within reach, no duplicates, longest first, at most five.
///
/// # Errors
/// A reminder outside 0 to four weeks before, or more than five.
pub fn clean(minutes: &[i64]) -> Result<Vec<i64>, &'static str> {
    if minutes.iter().any(|m| !(0..=MAX_MINUTES).contains(m)) {
        return Err("a reminder is between the moment itself and four weeks before");
    }
    let mut list = minutes.to_vec();
    list.sort_unstable_by(|a, b| b.cmp(a));
    list.dedup();
    if list.len() > MAX_COUNT {
        return Err("an item carries at most five reminders");
    }
    Ok(list)
}

/// A reminder as read: "1 week", "4 days", "5 hours", "30 minutes", "At the time".
#[must_use]
pub fn label(minutes: i64) -> String {
    let plural = |n: i64, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    match minutes {
        0 => "At the time".into(),
        m if m % 10_080 == 0 => plural(m / 10_080, "week"),
        m if m % 1_440 == 0 => plural(m / 1_440, "day"),
        m if m % 60 == 0 => plural(m / 60, "hour"),
        m => plural(m, "minute"),
    }
}

/// Minutes from a custom amount and unit ("minutes", "hours", "days", "weeks").
#[must_use]
pub fn from_amount(amount: i64, unit: &str) -> Option<i64> {
    let per = match unit {
        "minutes" => 1,
        "hours" => 60,
        "days" => 1_440,
        "weeks" => 10_080,
        _ => return None,
    };
    amount.checked_mul(per)
}

/// A reminder list as an event records it: within Google's four weeks, largest first, no repeats, comma-separated.
#[must_use]
pub fn recorded(minutes: &[i64]) -> String {
    let mut list: Vec<i64> = minutes
        .iter()
        .copied()
        .filter(|m| (0..=MAX_MINUTES).contains(m))
        .collect();
    list.sort_unstable_by(|a, b| b.cmp(a));
    list.dedup();
    list.iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// Reminders as read in a sentence: "1 week, 4 days and 1 day before", "At the time", or "None".
#[must_use]
pub fn text(minutes: &[i64]) -> String {
    let labels: Vec<String> = minutes.iter().map(|m| label(*m)).collect();
    let before = |list: String| {
        if minutes == [0] {
            list
        } else {
            format!("{list} before")
        }
    };
    match labels.as_slice() {
        [] => "None".into(),
        [one] => before(one.clone()),
        [rest @ .., last] => before(format!("{} and {last}", rest.join(", "))),
    }
}

/// What a reminder picker offers: the quick picks, the item's own and its default, longest first, each with its label
/// and whether the item carries it.
#[must_use]
pub fn choices(current: &[i64], defaults: &[i64]) -> Vec<(i64, String, bool)> {
    let mut all: Vec<i64> = QUICK_PICKS
        .iter()
        .chain(current)
        .chain(defaults)
        .copied()
        .filter(|m| (0..=MAX_MINUTES).contains(m))
        .collect();
    all.sort_unstable_by(|a, b| b.cmp(a));
    all.dedup();
    all.into_iter()
        .map(|m| (m, label(m), current.contains(&m)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminders_read_as_a_sentence_and_offer_the_quick_picks() {
        assert_eq!(
            text(&[10_080, 5_760, 1_440]),
            "1 week, 4 days and 1 day before"
        );
        assert_eq!(text(&[120]), "2 hours before");
        assert_eq!(text(&[0]), "At the time");
        assert_eq!(text(&[]), "None");
        let offered = choices(&[120], &[10_080]);
        assert_eq!(
            offered
                .iter()
                .map(|(m, _, on)| (*m, *on))
                .collect::<Vec<_>>(),
            vec![
                (10_080, false),
                (5_760, false),
                (1_440, false),
                (300, false),
                (120, true)
            ]
        );
        assert_eq!(recorded(&[1_440, 50_000, 120, 1_440]), "1440,120");
    }
}
