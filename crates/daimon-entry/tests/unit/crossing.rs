use super::*;

fn record(stage: Stage) -> Record {
    Record {
        stage,
        why: "two did not start: no".into(),
        ..Record::leaving("one", "two", "two@1")
    }
}

fn stage(step: Step) -> (&'static str, Option<Stage>) {
    match step {
        Step::Start(record) => ("start", record.map(|r| r.stage)),
        Step::GoBack(record) => ("back", Some(record.stage)),
        Step::Stop(record) => ("stop", Some(record.stage)),
    }
}

/// Each start tries one release at most, and no release is tried twice for
/// the same question.
#[test]
fn a_start_that_fails_goes_back_once_and_then_nothing_is_tried() {
    let next = |of| stage(step("two", "two", "two@1", record(of)));
    assert_eq!(next(Stage::Leaving), ("start", Some(Stage::Starting)));
    assert_eq!(next(Stage::Starting), ("back", Some(Stage::Returning)));
    assert_eq!(next(Stage::Back), ("back", Some(Stage::Returning)));
    assert_eq!(next(Stage::Returning), ("stop", Some(Stage::Neither)));
    assert_eq!(next(Stage::Neither), ("stop", Some(Stage::Neither)));
    // The release that left, in the place of the other.
    let one = step("one", "two", "two@1", record(Stage::Returning));
    assert_eq!(stage(one), ("start", Some(Stage::Returning)));
}

/// `current` named anew, also the same release, is another question; the one
/// to go back to stays the last that served. Back at that one, it is over.
#[test]
fn a_new_question_is_tried_whatever_became_of_the_last() {
    for was in [Stage::Back, Stage::Returning, Stage::Neither] {
        for (current, asked) in [("two", "two@2"), ("three", "three@1")] {
            let Step::Start(Some(now)) = step(current, current, asked, record(was)) else {
                panic!("{was:?} {asked}");
            };
            assert_eq!((now.from.as_str(), now.to.as_str()), ("one", current));
            assert_eq!((now.stage, now.asked.as_str()), (Stage::Starting, asked));
        }
        assert_eq!(step("one", "one", "one@2", record(was)), Step::Start(None));
    }
}
