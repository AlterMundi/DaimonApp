use super::{UsageWindow, newer};

/// A reading that does not say how much is used never hides one that does,
/// until its window starts again.
#[test]
fn a_reading_without_its_use_leaves_the_one_that_has_it() {
    let read = |minutes, used_percent, resets_at, seen_at| UsageWindow {
        minutes,
        used_percent,
        resets_at,
        seen_at,
    };
    let mut usage = vec![];
    newer(
        &mut usage,
        vec![read(10_080, None, 900, 1), read(300, Some(40.0), 500, 1)],
    );
    assert_eq!(
        usage,
        [read(300, Some(40.0), 500, 1), read(10_080, None, 900, 1)]
    );
    newer(
        &mut usage,
        vec![read(300, None, 500, 2), read(10_080, Some(7.0), 900, 2)],
    );
    let known = [
        read(300, Some(40.0), 500, 1),
        read(10_080, Some(7.0), 900, 2),
    ];
    assert_eq!(usage, known);
    newer(&mut usage, vec![read(300, None, 800, 3)]);
    assert_eq!(usage[0], read(300, None, 800, 3), "it started again");
}
