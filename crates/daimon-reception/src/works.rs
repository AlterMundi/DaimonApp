//! What this door has in hand: things that it took and that go on to their end,
//! also when the app that asked is gone. A door that ends begins no other, and
//! waits for these: each has a time of its own, and who comes next does not know
//! of them.

use tokio::sync::watch;

/// All of them: how many, and whether no other begins.
#[derive(Clone)]
pub(crate) struct Works(watch::Sender<(usize, bool)>);

/// One, until it is dropped.
pub(crate) struct Work(watch::Sender<(usize, bool)>);

impl Default for Works {
    fn default() -> Self {
        Self(watch::channel((0, false)).0)
    }
}

impl Works {
    /// One begins. None once the door ends.
    pub(crate) fn begin(&self) -> Option<Work> {
        let begun = self.0.send_if_modified(|(now, over)| {
            *now += usize::from(!*over);
            !*over
        });
        begun.then(|| Work(self.0.clone()))
    }

    /// No other begins, and these end.
    pub(crate) async fn end(&self) {
        self.0.send_modify(|(_, over)| *over = true);
        let _ = self.0.subscribe().wait_for(|(now, _)| *now == 0).await;
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.0.send_modify(|(now, _)| *now -= 1);
    }
}
