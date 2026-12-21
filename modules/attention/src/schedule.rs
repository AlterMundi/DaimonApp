//! The clock source: the current slot of a schedule, in UTC, so a restart
//! after downtime offers the slot it is in and never the ones it missed.

const DAY_MS: u64 = 86_400_000;

/// Minutes after midnight of an `HH:MM` slot.
pub(crate) fn slot_minutes(slot: &str) -> Option<u64> {
    let (h, m) = slot.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (u64, u64) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// The start of the slot `now` is in: for `every_ms`, the last multiple of
/// it; for daily slots, the latest slot time at or before `now` (yesterday's
/// last one before today's first). `None` when no slot has begun yet.
pub(crate) fn current_slot(now: u64, every_ms: Option<u64>, utc_slots: &[String]) -> Option<u64> {
    if let Some(every) = every_ms.filter(|e| *e > 0) {
        return Some(now - now % every);
    }
    let day = now - now % DAY_MS;
    let mut minutes: Vec<u64> = utc_slots.iter().filter_map(|s| slot_minutes(s)).collect();
    minutes.sort_unstable();
    let today = minutes
        .iter()
        .rev()
        .map(|m| day + m * 60_000)
        .find(|t| *t <= now);
    today.or_else(|| {
        let last = *minutes.last()?;
        day.checked_sub(DAY_MS).map(|d| d + last * 60_000)
    })
}

/// A UTC instant as `YYYY-MM-DDTHH:MM:SSZ` (the slot's name in keys).
pub(crate) fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_names_instants() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_766_275_200_000), "2025-12-21T00:00:00Z");
        assert_eq!(utc(951_782_400_000 + 3_661_000), "2000-02-29T01:01:01Z");
    }

    #[test]
    fn the_current_slot_never_catches_up() {
        assert_eq!(current_slot(2_500, Some(1_000), &[]), Some(2_000));
        let slots = vec!["09:00".to_string(), "21:00".to_string()];
        let day = 20 * DAY_MS;
        assert_eq!(
            current_slot(day + 10 * 3_600_000, None, &slots),
            Some(day + 9 * 3_600_000)
        );
        // Before today's first slot: yesterday's last.
        assert_eq!(
            current_slot(day + 3_600_000, None, &slots),
            Some(day - 3 * 3_600_000)
        );
        assert_eq!(slot_minutes("24:00"), None);
        assert_eq!(slot_minutes("9:00"), None);
    }
}
