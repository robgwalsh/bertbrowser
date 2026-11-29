//! A thread that owns one WPD connection and runs jobs on it, most urgent first.
//!
//! MTP does one thing at a time anyway; a queue of our own decides *which* thing. **A listing, a
//! preview or an operation never waits behind thumbnails**: those go in the `Later` lane, and the
//! `Now` lane is always emptied first. The thread joins the multithreaded apartment: WPD's
//! `PortableDeviceFTM` is free-threaded and calls its bulk-read callback on a thread of its own, which
//! an STA would have to pump messages to hear.

use std::collections::VecDeque;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use super::connection::Connection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    Now,
    Later,
}

type Job = Box<dyn FnOnce(&Result<Connection, io::Error>) + Send>;

#[derive(Default)]
struct Queues {
    now: VecDeque<Job>,
    later: VecDeque<Job>,
    closed: bool,
}

struct Shared {
    queues: Mutex<Queues>,
    wake: Condvar,
}

pub(super) struct Actor {
    shared: Arc<Shared>,
}

impl Actor {
    /// `changed`, when given, is told whenever the device reports an object added, removed or
    /// changed: one connection per device listens, so a change is heard once.
    pub(super) fn start(
        name: &str,
        pnp_id: &str,
        changed: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> io::Result<Actor> {
        let shared = Arc::new(Shared {
            queues: Mutex::new(Queues::default()),
            wake: Condvar::new(),
        });
        let worker = shared.clone();
        let pnp_id = pnp_id.to_string();
        std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || run(&worker, &pnp_id, changed))?;
        Ok(Actor { shared })
    }

    fn submit(&self, lane: Lane, job: Job) {
        let mut q = self.shared.queues.lock().unwrap_or_else(|e| e.into_inner());
        match lane {
            Lane::Now => q.now.push_back(job),
            Lane::Later => q.later.push_back(job),
        }
        drop(q);
        self.shared.wake.notify_one();
    }

    /// Runs `f` on the connection and waits up to `deadline` for its answer. A deadline that passes
    /// is `TimedOut`; the job still runs when its turn comes, and its answer goes nowhere.
    pub(super) fn call<T: Send + 'static>(
        &self,
        lane: Lane,
        deadline: Duration,
        f: impl FnOnce(&Connection) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.submit(
            lane,
            Box::new(move |connection| {
                let answer = match connection {
                    Ok(c) => f(c),
                    Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
                };
                let _ = tx.send(answer);
            }),
        );
        match rx.recv_timeout(deadline) {
            Ok(answer) => answer,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The device took too long to answer.",
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("The device connection failed."))
            }
        }
    }

    /// Queues `f` without waiting for it: a job that streams its own answers back.
    pub(super) fn spawn(
        &self,
        lane: Lane,
        f: impl FnOnce(&Result<Connection, io::Error>) + Send + 'static,
    ) {
        self.submit(lane, Box::new(f));
    }
}

impl Drop for Actor {
    /// Closes the queue: the thread finishes what it holds, closes the connection and ends.
    fn drop(&mut self) {
        self.shared
            .queues
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed = true;
        self.shared.wake.notify_all();
    }
}

fn run(shared: &Shared, pnp_id: &str, changed: Option<Arc<dyn Fn() + Send + Sync>>) {
    // SAFETY: balanced by CoUninitialize below, on this thread.
    let joined = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let mut connection = Connection::open(pnp_id);
    if let (Ok(c), Some(changed)) = (&mut connection, changed) {
        c.listen(changed);
    }
    loop {
        let job = {
            let mut q = shared.queues.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = q.now.pop_front().or_else(|| q.later.pop_front()) {
                    break Some(job);
                }
                if q.closed {
                    break None;
                }
                q = shared.wake.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(job) = job else { break };
        // A job that panics loses its own answer (the caller sees the channel close), not the thread.
        let _ = catch_unwind(AssertUnwindSafe(|| job(&connection)));
    }
    if let Ok(c) = &connection {
        c.close();
    }
    drop(connection);
    if joined {
        // SAFETY: balances the CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
}
