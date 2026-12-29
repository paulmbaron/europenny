//! What was typed in a client without hooks until just now, taken in before
//! a lookup is answered ([`europenny_sessions::Watch`]). Nothing runs while
//! nobody asks.

use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use europenny_sessions::Watch;

/// The tools whose answer rests on the chats.
const LOOKUPS: [&str; 6] = [
    "search",
    "decisions",
    "recent_work",
    "session_queue",
    "project",
    "overview",
];

/// Whether the call `tool` is a lookup that shows what the chats hold.
pub(crate) fn is_lookup(tool: &str) -> bool {
    LOOKUPS.contains(&tool)
}

/// The least time between the starts of two looks of one server: for the
/// calls an assistant makes in one go. Nobody types in one chat and asks in
/// another within it.
const LOOK_EVERY: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_secs(1)
};
/// The most a look may add to an answer.
const LOOK_TIME: Duration = if cfg!(test) {
    Duration::from_secs(20)
} else {
    Duration::from_millis(500)
};

const STILL_LOOKING: &str = "what was typed just now in other chats is still being read and may be missing here; ask again in a moment";
const FAILED: &str =
    "what was typed just now in other chats could not be looked for and may be missing here";

/// What the last look left open, for the answer's scope line.
fn left(waiting: usize) -> Option<String> {
    (waiting > 0).then(|| {
        format!("{waiting} chat(s) hold words typed just now that are not in this answer yet; ask again in a moment")
    })
}

#[derive(Debug, Default)]
struct Inner {
    watch: Watch,
    /// What the last look that ended left open.
    note: Option<String>,
}

/// One server's looks.
#[derive(Debug, Default)]
pub(crate) struct Fresh {
    started: Mutex<Option<Instant>>,
    /// Held by a look for as long as it runs.
    inner: Arc<Mutex<Inner>>,
}

impl Fresh {
    /// Look now, unless one began less than [`LOOK_EVERY`] ago or still
    /// runs, and wait at most [`LOOK_TIME`] for it. What the answer has to
    /// say about words it may miss.
    pub(crate) fn look(&self, data: &std::path::Path) -> Option<String> {
        let data = data.to_path_buf();
        self.look_with(LOOK_EVERY, LOOK_TIME, move |w, until| {
            w.look(&data, &europenny_sessions::now_text(), until)
                .map_err(|_| ())
        })
    }

    /// A look that is late ends on its own thread, and the next answer has
    /// what it took in; one that fails or panics is said.
    fn look_with(
        &self,
        every: Duration,
        time: Duration,
        f: impl FnOnce(&mut Watch, Instant) -> Result<usize, ()> + Send + 'static,
    ) -> Option<String> {
        let now = Instant::now();
        {
            let mut started = self.started.lock().unwrap_or_else(PoisonError::into_inner);
            if started.is_some_and(|t| now < t + every) {
                drop(started);
                return self.last();
            }
            if self.runs() {
                return Some(STILL_LOOKING.into());
            }
            *started = Some(now);
        }
        let inner = Arc::clone(&self.inner);
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new().name("look".into());
        let spawned = thread.spawn(move || {
            let mut i = inner.lock().unwrap_or_else(PoisonError::into_inner);
            // Stands if the look panics.
            i.note = Some(FAILED.into());
            let mut watch = std::mem::take(&mut i.watch);
            let r = f(&mut watch, now + time);
            i.watch = watch;
            i.note = r.map_or(Some(FAILED.into()), left);
            drop(i);
            let _ = tx.send(());
        });
        if spawned.is_err() {
            return Some(FAILED.into());
        }
        match rx.recv_timeout(time) {
            Err(RecvTimeoutError::Timeout) => Some(STILL_LOOKING.into()),
            _ => self.last(),
        }
    }

    fn runs(&self) -> bool {
        matches!(
            self.inner.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }

    /// What the last look left open, without waiting for one that runs.
    fn last(&self) -> Option<String> {
        match self.inner.try_lock() {
            Ok(i) => i.note.clone(),
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().note.clone(),
            Err(std::sync::TryLockError::WouldBlock) => Some(STILL_LOOKING.into()),
        }
    }
}

/// The answer with `note` as its last scope line, or as `not_covered_yet`
/// in a JSON object.
pub(crate) fn say(text: String, note: &str) -> String {
    if let Ok(serde_json::Value::Object(mut o)) = serde_json::from_str(&text) {
        o.insert("not_covered_yet".into(), note.into());
        return serde_json::to_string_pretty(&o).unwrap_or(text);
    }
    format!("{}\nscope: {note}\n", text.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_slow_look_holds_an_answer_no_longer_than_its_bound() {
        let f = Fresh::default();
        let (go, wait) = channel::<()>();
        let start = Instant::now();
        let note = f.look_with(Duration::ZERO, 100 * MS, move |_, _| {
            let _ = wait.recv();
            Ok(0)
        });
        assert_eq!(note.as_deref(), Some(STILL_LOOKING));
        // On a busy machine its thread may not have begun yet.
        while !f.runs() {
            std::thread::sleep(MS);
        }
        // No second one beside it, and no waiting for it.
        let again = f.look_with(Duration::ZERO, 60_000 * MS, |_, _| Ok(0));
        assert_eq!(again.as_deref(), Some(STILL_LOOKING));
        assert!(start.elapsed() < 30_000 * MS);
        go.send(()).unwrap();
        while f.runs() {
            std::thread::sleep(MS);
        }
        // It ended by itself: the next answer is whole.
        assert_eq!(f.look_with(60_000 * MS, MS, |_, _| Ok(9)), None);
    }

    #[test]
    fn a_look_comes_at_most_once_in_the_time_and_keeps_what_it_left() {
        let f = Fresh::default();
        let long = 60_000 * MS;
        let note = f.look_with(long, long, |_, _| Ok(2)).unwrap();
        assert!(note.contains("2 chat(s)"), "{note}");
        assert_eq!(
            f.look_with(long, long, |_, _| panic!("a second look")),
            Some(note)
        );
        assert_eq!(f.look_with(Duration::ZERO, long, |_, _| Ok(0)), None);
    }

    #[test]
    fn a_look_that_fails_or_panics_is_said_and_the_next_one_works() {
        let f = Fresh::default();
        let long = 60_000 * MS;
        for _ in 0..2 {
            let note = f.look_with(Duration::ZERO, long, |_, _| panic!("a test"));
            assert_eq!(note.as_deref(), Some(FAILED));
        }
        let note = f.look_with(Duration::ZERO, long, |_, _| Err(()));
        assert_eq!(note.as_deref(), Some(FAILED));
        assert_eq!(f.look_with(Duration::ZERO, long, |_, _| Ok(0)), None);
    }

    #[test]
    fn the_note_goes_into_text_and_json() {
        assert_eq!(say("a\n".into(), "n"), "a\nscope: n\n");
        let v: serde_json::Value = serde_json::from_str(&say("{\"a\":1}".into(), "n")).unwrap();
        assert_eq!(v, serde_json::json!({"a": 1, "not_covered_yet": "n"}));
        assert!(is_lookup("search") && !is_lookup("session_note"));
    }
}
