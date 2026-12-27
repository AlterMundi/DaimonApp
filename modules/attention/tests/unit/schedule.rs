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
