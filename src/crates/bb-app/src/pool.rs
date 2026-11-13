//! A small fixed pool of named threads. No async runtime: a job is a closure, results go back through
//! the app's own state and events.
//!
//! **Memory a worker allocates stays its allocator's until that worker tidies.** mimalloc gives each thread
//! its own heap, and a block another thread frees (the UI thread dropping a listing a worker built) only goes
//! back once the owning thread collects. A worker idle in `recv` never does, so pages from the last big
//! listing would stay committed for good. Hence [`set_idle_hook`]: a worker that has been idle for
//! [`IDLE_TIDY`] runs it once, and [`tidy_all`] asks every worker of every pool at once, for a measurement.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Barrier, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// What a worker runs to hand memory back; `force` asks for everything it can, not just what is cheap. The
/// host's to supply: the allocator is the staticlib's choice, and this crate's tests run without it.
pub type IdleHook = fn(force: bool);

/// How long a worker waits after its last job before running the idle hook.
pub const IDLE_TIDY: Duration = Duration::from_secs(2);

static IDLE_HOOK: OnceLock<IdleHook> = OnceLock::new();
static POOLS: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// Sets the hook a worker runs once it has gone idle. First call wins.
pub fn set_idle_hook(hook: IdleHook) {
    let _ = IDLE_HOOK.set(hook);
}

fn run_hook(force: bool) {
    if let Some(hook) = IDLE_HOOK.get() {
        hook(force);
    }
}

struct Shared {
    sender: Mutex<Option<Sender<Job>>>,
    count: usize,
}

impl Shared {
    fn send(&self, job: Job) -> bool {
        match self
            .sender
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            Some(sender) => sender.send(job).is_ok(),
            None => false,
        }
    }
}

pub struct WorkerPool {
    shared: Arc<Shared>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl WorkerPool {
    pub fn new(count: usize) -> WorkerPool {
        let count = count.max(1);
        let (sender, receiver) = channel::<Job>();
        let receiver: Arc<Mutex<Receiver<Job>>> = Arc::new(Mutex::new(receiver));
        let threads = (0..count)
            .filter_map(|i| {
                let receiver = receiver.clone();
                std::thread::Builder::new()
                    .name(format!("bb-worker-{i}"))
                    .spawn(move || work(&receiver))
                    .ok()
            })
            .collect::<Vec<_>>();
        let shared = Arc::new(Shared {
            sender: Mutex::new(Some(sender)),
            // The threads that did start: a barrier over more than there are would never open.
            count: threads.len(),
        });
        let mut pools = POOLS.lock().unwrap_or_else(|p| p.into_inner());
        pools.retain(|p| p.strong_count() > 0);
        pools.push(Arc::downgrade(&shared));
        WorkerPool {
            shared,
            threads: Mutex::new(threads),
        }
    }

    pub fn execute(&self, job: impl FnOnce() + Send + 'static) {
        self.shared.send(Box::new(job));
    }

    /// Stops accepting jobs and waits for the queue to drain.
    pub fn shutdown(&self) {
        self.shared
            .sender
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let threads = std::mem::take(&mut *self.threads.lock().unwrap_or_else(|p| p.into_inner()));
        for thread in threads {
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

fn work(receiver: &Mutex<Receiver<Job>>) {
    // Tidy once per idle spell: after a job, not on every timeout of a worker with nothing to do.
    let mut tidied = true;
    loop {
        let job = {
            let guard = receiver.lock().unwrap_or_else(|p| p.into_inner());
            if tidied {
                guard.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                guard.recv_timeout(IDLE_TIDY)
            }
        };
        match job {
            Ok(job) => {
                // A panicking job must not take the worker with it.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                tidied = false;
            }
            Err(RecvTimeoutError::Timeout) => {
                run_hook(false);
                tidied = true;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Has every worker of every live pool run the idle hook with `force`, and waits up to `timeout` for them. A
/// measurement's, so that what workers hold for others' frees is handed back before memory is read. Each
/// worker takes exactly one of the jobs, because each job holds its worker at the barrier until all have one.
/// False when some worker was busy past the timeout. A pool that has shut down is passed over.
pub fn tidy_all(timeout: Duration) -> bool {
    let pools: Vec<Arc<Shared>> = POOLS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    let mut all = true;
    for pool in pools {
        let (done, finished) = channel::<()>();
        {
            // All of a pool's jobs or none: a barrier short of one job would hold its workers for good.
            let sender = pool.sender.lock().unwrap_or_else(|p| p.into_inner());
            let Some(sender) = sender.as_ref().filter(|_| pool.count > 0) else {
                continue;
            };
            let barrier = Arc::new(Barrier::new(pool.count));
            for _ in 0..pool.count {
                let barrier = barrier.clone();
                let done = done.clone();
                let _ = sender.send(Box::new(move || {
                    barrier.wait();
                    run_hook(true);
                    let _ = done.send(());
                }));
            }
        }
        drop(done);
        let deadline = std::time::Instant::now() + timeout;
        for _ in 0..pool.count {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if finished.recv_timeout(left).is_err() {
                all = false;
                break;
            }
        }
    }
    all
}
