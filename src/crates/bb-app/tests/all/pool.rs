//! The worker pool hands memory back: a worker gone idle runs the idle hook once, and `tidy_all` has every
//! worker run it at once. Other tests in this binary run pools of their own beside these, so the counts are
//! lower bounds.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::common::{Fixture, eventually};

static IDLE: AtomicUsize = AtomicUsize::new(0);
static FORCED: AtomicUsize = AtomicUsize::new(0);

fn count(force: bool) {
    if force { &FORCED } else { &IDLE }.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn every_worker_tidies_when_a_measurement_asks() {
    bb_app::set_idle_hook(count);
    let f = Fixture::new();
    let before = FORCED.load(Ordering::SeqCst);
    // Not asserted: another test's pool may be busy past the timeout, which says nothing about this one's.
    let _ = bb_app::tidy_all(Duration::from_secs(10));
    let workers = bb_app::AppConfig::harness(&f.data).workers.max(1);
    assert!(FORCED.load(Ordering::SeqCst) >= before + workers);
    // The pool still works afterwards: no worker is left waiting at the barrier.
    f.app.refresh(f.tab).unwrap();
    f.settle();
    assert!(!f.names().is_empty());
}

#[test]
fn a_worker_tidies_once_it_has_been_idle_a_while() {
    bb_app::set_idle_hook(count);
    let f = Fixture::new();
    let before = IDLE.load(Ordering::SeqCst);
    // Listing the folder ran a job; the worker that ran it tidies once the pool has been quiet for IDLE_TIDY.
    f.app.refresh(f.tab).unwrap();
    f.settle();
    let wait = bb_app::IDLE_TIDY + Duration::from_secs(5);
    assert!(eventually(wait.as_millis() as u64, || IDLE
        .load(Ordering::SeqCst)
        > before));
}
