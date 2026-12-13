//! RFC 3339 times of the old engine, of any offset (cross-check 7b).

#[test]
fn rfc3339_times_of_any_offset() {
    let t = super::rfc3339_millis;
    assert_eq!(
        t("2026-12-11T12:02:53.311463824+00:00"),
        Some(1_796_990_573_311)
    );
    assert_eq!(t("2026-12-11T09:02:53.3-03:00"), Some(1_796_990_573_300));
    assert_eq!(t("2026-12-11T12:02:53Z"), Some(1_796_990_573_000));
    assert_eq!(t("2026-12-11T12:02:53"), None);
    assert_eq!(t("2026-12-11T12:02:53*00:00"), None);
}
