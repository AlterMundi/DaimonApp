use super::*;

#[test]
fn a_clock_set_back_in_the_middle_gives_it_no_more_time() {
    let (at, length) = (1_000_000_000, 900_000);
    let row = Pause {
        id: "tg:1".into(),
        person: "100".into(),
        at,
        until: at + length,
        ended: None,
        since: at,
    };
    let (mut seen, start) = (Seen::default(), Instant::now());
    let after = |ms| start + Duration::from_millis(ms);
    assert!(seen.holds(&row, at, start));
    // Ten minutes in, the clock goes nine back.
    assert!(seen.holds(&row, at + 60_000, after(600_000)));
    assert!(!seen.holds(&row, at + 360_001, after(length + 1)));
    // Another order has its own time.
    let other = Pause {
        id: "tg:2".into(),
        ..row
    };
    assert!(seen.holds(&other, at + 360_001, after(length + 1)));
}
