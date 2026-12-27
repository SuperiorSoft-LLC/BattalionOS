// SPDX-License-Identifier: MPL-2.0
//! OS-INBOX-1: the inbox reader never dies or hangs unseen. One pass of the reader is a few stages (the phones' answers, the
//! collections, the read of `<home>/inbox/`, one event). Each stage runs under a time limit and a panic catch, so one stuck or
//! broken stage cannot stop the next one (an agent's request is still read when the phones' answers hang), the cause goes to
//! os.log, and after repeated failures `Health` hands the loop one message for the person (once per episode).
//! Pure logic (no Tauri): tested without a window.

use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll};
use std::time::Duration;

/// How one stage ended.
#[derive(Debug, PartialEq)]
pub enum Outcome<T> {
    Done(T),
    Panicked(String),
    TimedOut,
}

/// A future that turns a panic while it runs into `Err(message)`.
struct CatchPanic<F>(Pin<Box<F>>);

impl<F: Future> Future for CatchPanic<F> {
    type Output = Result<F::Output, String>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match catch_unwind(AssertUnwindSafe(|| self.0.as_mut().poll(cx))) {
            Ok(Poll::Ready(v)) => Poll::Ready(Ok(v)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(p) => Poll::Ready(Err(panic_text(p.as_ref()))),
        }
    }
}

fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "a panic".into())
}

/// Run `fut` for at most `limit`; a panic or the limit is an outcome, never a crash of the caller. A timed-out future is dropped
/// at its next await point (work it handed to a blocking thread may finish by itself).
pub async fn run_stage<F: Future>(limit: Duration, fut: F) -> Outcome<F::Output> {
    match tokio::time::timeout(limit, CatchPanic(Box::pin(fut))).await {
        Ok(Ok(v)) => Outcome::Done(v),
        Ok(Err(m)) => Outcome::Panicked(m),
        Err(_) => Outcome::TimedOut,
    }
}

/// What the loop knows about its own health.
#[derive(Default)]
struct State {
    /// Consecutive passes with at least one failed stage.
    bad_passes: u32,
    /// The person was told about this episode.
    told: bool,
    last: String,
}

pub struct Health {
    /// Passes in a row that must fail before the person is told (a single slow pass is only logged).
    tell_after: u32,
    log: Box<dyn Fn(String) + Send + Sync>,
    st: Mutex<State>,
}

impl Health {
    pub fn new(tell_after: u32, log: impl Fn(String) + Send + Sync + 'static) -> Health {
        Health { tell_after: tell_after.max(1), log: Box::new(log), st: Mutex::new(State::default()) }
    }

    /// A stage ended: log what went wrong (always) and remember it for the pass.
    pub fn stage_result<T>(&self, name: &str, o: &Outcome<T>) -> bool {
        let why = match o {
            Outcome::Done(_) => return true,
            Outcome::Panicked(m) => format!("panicked: {m}"),
            Outcome::TimedOut => "did not finish in time (stuck)".to_string(),
        };
        (self.log)(format!("inbox: stage '{name}' {why}"));
        self.st.lock().unwrap_or_else(|p| p.into_inner()).last = format!("{name} {why}");
        false
    }

    /// A pass ended; `clean` = every stage finished. Returns the message to show the person (once when the trouble lasts
    /// `tell_after` passes) or, when the reader works again after the person was told, `Recovered`.
    pub fn pass_done(&self, clean: bool) -> Option<Report> {
        let mut s = self.st.lock().unwrap_or_else(|p| p.into_inner());
        if clean {
            s.bad_passes = 0;
            if s.told {
                s.told = false;
                (self.log)("inbox: the reader works again".into());
                return Some(Report::Recovered);
            }
            return None;
        }
        s.bad_passes += 1;
        if s.bad_passes >= self.tell_after && !s.told {
            s.told = true;
            let msg = format!("BattalionOS cannot read agents' requests right now ({}). It keeps trying; a restart of BattalionOS may help.", s.last);
            (self.log)(format!("inbox: telling the person: {msg}"));
            return Some(Report::Trouble(msg));
        }
        None
    }
}

#[derive(Debug, PartialEq)]
pub enum Report {
    Trouble(String),
    Recovered,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap()
    }

    #[test]
    fn a_stage_that_finishes_is_done() {
        assert_eq!(rt().block_on(run_stage(Duration::from_secs(1), async { 7 })), Outcome::Done(7));
    }

    #[test]
    fn a_panic_is_an_outcome_not_a_dead_thread() {
        let o = rt().block_on(run_stage(Duration::from_secs(1), async {
            if true {
                panic!("poisoned");
            }
            1
        }));
        assert_eq!(o, Outcome::Panicked("poisoned".into()));
        // the same thread runs the next stage
        assert_eq!(rt().block_on(run_stage(Duration::from_secs(1), async { 2 })), Outcome::Done(2));
    }

    #[test]
    fn a_stuck_stage_times_out_and_the_next_stage_still_runs() {
        let r = rt();
        let o = r.block_on(run_stage(Duration::from_millis(50), std::future::pending::<u8>()));
        assert_eq!(o, Outcome::TimedOut);
        assert_eq!(r.block_on(run_stage(Duration::from_millis(50), async { 3 })), Outcome::Done(3));
    }

    #[test]
    fn the_person_is_told_once_after_repeated_failures_and_when_it_recovers() {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let l2 = lines.clone();
        let h = Health::new(3, move |m| l2.lock().unwrap().push(m));
        assert!(!h.stage_result("remote_answers", &Outcome::<()>::TimedOut));
        assert_eq!(h.pass_done(false), None);
        assert_eq!(h.pass_done(false), None);
        let told = h.pass_done(false);
        assert!(matches!(&told, Some(Report::Trouble(m)) if m.contains("remote_answers") && m.contains("stuck")), "{told:?}");
        assert_eq!(h.pass_done(false), None, "once per episode");
        assert_eq!(h.pass_done(true), Some(Report::Recovered));
        assert_eq!(h.pass_done(true), None);
        let l = lines.lock().unwrap();
        assert!(l.iter().any(|x| x.contains("stage 'remote_answers'")), "every failure reaches os.log: {l:?}");
    }
}
