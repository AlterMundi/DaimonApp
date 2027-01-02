use super::*;

fn of(there: &[i64]) -> impl Fn(i64, usize) -> Result<Vec<i64>, &'static str> + '_ {
    |after, limit| {
        let some = there.iter().copied().filter(|n| *n > after);
        Ok(some.take(limit).collect())
    }
}

/// With 7 and 9 there, and 8 still to come, the door starts again.
#[test]
fn a_hole_is_waited_for_by_the_next_process_too() {
    let dir = tempfile::tempdir().unwrap();
    let open = |newest| Kept::open(dir.path(), "one", newest).unwrap();
    let after = |s| Instant::now() + Duration::from_secs(s);
    let (mut kept, mut tail) = open(7);
    assert_eq!(tail.until(after(0), of(&[7, 9])), Ok(7));
    kept.keep(&tail).unwrap();
    drop((kept, tail));
    // it is not passed over, and is told once it comes
    let (_, mut tail) = open(9);
    assert_eq!(tail.told(), 7);
    assert_eq!(tail.until(after(0), of(&[7, 9])), Ok(7));
    assert_eq!(tail.until(after(1), of(&[7, 8, 9])), Ok(9));
    // or it never comes in time, and the next process knows of it
    let (mut kept, mut tail) = open(9);
    assert_eq!(tail.until(after(11), of(&[7, 9])), Ok(9));
    kept.keep(&tail).unwrap();
    let (mut kept, mut tail) = open(9);
    assert_eq!((tail.counted().holes, tail.counted().late), (1, 0));
    // a look that fails loses none
    assert_eq!(tail.missed(|_, _| Err("busy")), Err("busy"));
    tail.missed(of(&[7, 8, 9])).unwrap();
    assert_eq!((tail.counted().holes, tail.counted().late), (1, 1));
    kept.keep(&tail).unwrap();
    // the many that came while nobody looked wait together
    let (_, mut tail) = open(20);
    let many = [7, 8, 9, 11, 13, 15, 20];
    assert_eq!(tail.until(after(1), of(&many)), Ok(9));
    assert_eq!(tail.until(after(11), of(&many)), Ok(20));
    assert_eq!(tail.counted().holes, 5);
    // and another index has other numbers
    let (_, tail) = Kept::open(dir.path(), "two", 3).unwrap();
    assert_eq!((tail.told(), tail.counted()), (3, Missed::default()));
    std::fs::write(dir.path().join("told.json"), "{").unwrap();
    assert!(Kept::open(dir.path(), "two", 3).is_err());
}

#[test]
fn what_comes_after_a_hole_waits_until_it_is_filled_or_old() {
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let mut tail = Tail::from(7);
    let told = |tail: &mut Tail, now, there: &[i64]| {
        let next = |after: i64, limit: usize| {
            let some = there.iter().copied().filter(|n| *n > after);
            Ok::<_, ()>(some.take(limit).collect())
        };
        tail.until(now, next)
    };
    // what was there as it started is told, with its holes
    assert_eq!(told(&mut tail, at(0), &[3, 7]), Ok(7));
    assert_eq!(told(&mut tail, at(1), &[3, 7, 8, 10]), Ok(8));
    assert!(tail.waits());
    // a look that fails leaves it waiting
    assert_eq!(tail.until(at(1), |_, _| Err("busy")), Err("busy"));
    assert!(tail.waits());
    // it is filled
    assert_eq!(told(&mut tail, at(2), &[3, 7, 8, 9, 10]), Ok(10));
    assert!(!tail.waits());
    // another is not, and a second one has its own time
    assert_eq!(told(&mut tail, at(3), &[10, 12, 14]), Ok(10));
    assert_eq!(told(&mut tail, at(12), &[10, 12, 14]), Ok(10));
    assert_eq!(told(&mut tail, at(13), &[10, 12, 14]), Ok(12));
    assert_eq!(told(&mut tail, at(22), &[10, 12, 14]), Ok(12));
    assert_eq!(told(&mut tail, at(23), &[10, 12, 14]), Ok(14));
    // what was left behind is counted, and what comes into it later
    let missed = |tail: &mut Tail, there: &[i64]| {
        let next = |after: i64, limit: usize| {
            let some = there.iter().copied().filter(|n| *n > after);
            Ok::<_, ()>(some.take(limit).collect())
        };
        let counted = |tail: &Tail| (tail.counted().holes, tail.counted().late);
        tail.missed(next).map(|()| counted(tail))
    };
    assert_eq!(missed(&mut tail, &[10, 12, 14]), Ok((2, 0)));
    assert_eq!(missed(&mut tail, &[10, 12, 13, 14]), Ok((2, 1)));
    assert_eq!(missed(&mut tail, &[10, 12, 13, 14]), Ok((2, 1)));
    assert_eq!(missed(&mut tail, &[10, 11, 12, 13, 14]), Ok((2, 2)));
    // more than what is looked at once
    let many: Vec<_> = (15..2600).collect();
    assert_eq!(told(&mut tail, at(24), &many), Ok(2599));
}
