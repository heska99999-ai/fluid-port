//! Persistent 3-worker pool for `make_ahead` and `Host::send_shared`,
//! eliminating per-call `std::thread::scope` OS thread creation
//! (`LdrpLoaderLock` / `DLL_THREAD_ATTACH` stutter on the submission thread).

use std::any::Any;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const SUBMIT_POOL_WORKERS: usize = 3;

type ErasedJob = Box<dyn FnOnce() + Send + 'static>;

struct SubmitPoolState {
    /// Queued jobs for the active scoped batch. Each closure may borrow data
    /// from the caller's stack frame; soundness is guaranteed by
    /// [`SubmitPoolGuard`] blocking until `active == 0` on both normal return
    /// and unwind.
    queue: VecDeque<ErasedJob>,
    /// Number of queued plus currently executing jobs in the active batch.
    active: usize,
    /// First panic payload caught on a worker during the active batch.
    panic: Option<Box<dyn Any + Send>>,
    /// Set on [`Drop`] so worker threads exit cleanly.
    shutdown: bool,
}

struct SubmitPoolInner {
    state: Mutex<SubmitPoolState>,
    work_cv: Condvar,
    done_cv: Condvar,
}

pub(super) struct SubmitPool {
    dispatch: Mutex<()>,
    inner: Arc<SubmitPoolInner>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

struct SubmitPoolGuard<'a> {
    inner: &'a SubmitPoolInner,
}

impl SubmitPoolGuard<'_> {
    fn drain_and_wait(&self) -> Option<Box<dyn Any + Send>> {
        loop {
            let next_job = {
                let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(job) = state.queue.pop_front() {
                    Some(job)
                } else {
                    while state.active > 0 {
                        state = self.inner.done_cv.wait(state).unwrap_or_else(|e| e.into_inner());
                    }
                    return state.panic.take();
                }
            };
            if let Some(job) = next_job {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(payload) = res
                    && state.panic.is_none()
                {
                    state.panic = Some(payload);
                }
                state.active -= 1;
                if state.active == 0 {
                    self.inner.done_cv.notify_all();
                }
            }
        }
    }
}

impl Drop for SubmitPoolGuard<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // Unwinding (e.g. `local()` panicked): drop unstarted jobs outside
            // the lock, then wait for all in-flight workers to finish before
            // releasing the caller's stack frame. Never double-panic.
            let discarded = {
                let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let jobs = std::mem::take(&mut state.queue);
                state.active -= jobs.len();
                jobs
            };
            drop(discarded);
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            while state.active > 0 {
                state = self.inner.done_cv.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.panic = None;
        } else if let Some(payload) = self.drain_and_wait() {
            std::panic::resume_unwind(payload);
        }
    }
}

impl SubmitPool {
    fn new(workers: usize, init_frame_thread: bool) -> Self {
        let inner = Arc::new(SubmitPoolInner {
            state: Mutex::new(SubmitPoolState {
                queue: VecDeque::with_capacity(workers.max(1)),
                active: 0,
                panic: None,
                shutdown: false,
            }),
            work_cv: Condvar::new(),
            done_cv: Condvar::new(),
        });
        let mut handles = Vec::with_capacity(workers);
        for i in 0..workers {
            let shared = inner.clone();
            let name = format!("larp-submit-pool-{i}");
            match std::thread::Builder::new().name(name).spawn(move || {
                if init_frame_thread {
                    super::frame_thread();
                }
                loop {
                    let job = {
                        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(job) = state.queue.pop_front() {
                                break job;
                            }
                            if state.shutdown {
                                return;
                            }
                            state = shared.work_cv.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(payload) = res
                        && state.panic.is_none()
                    {
                        state.panic = Some(payload);
                    }
                    state.active -= 1;
                    if state.active == 0 {
                        shared.done_cv.notify_all();
                    }
                }
            }) {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    tracing::warn!(%error, worker = i, "submit pool worker could not be started");
                    break;
                }
            }
        }
        Self {
            dispatch: Mutex::new(()),
            inner,
            handles,
        }
    }

    pub(super) fn run_scoped<'scope, F, L>(&self, jobs: impl IntoIterator<Item = F>, local: L)
    where
        F: FnOnce() + Send + 'scope,
        L: FnOnce(),
    {
        let mut iter = jobs.into_iter().peekable();
        if iter.peek().is_none() || self.handles.is_empty() {
            local();
            for job in iter {
                job();
            }
            return;
        }
        let erased_jobs: Vec<ErasedJob> = iter
            .map(|job| {
                let boxed: Box<dyn FnOnce() + Send + 'scope> = Box::new(job);
                // SAFETY: `SubmitPoolGuard` below blocks until `state.active == 0`
                // (every queued and running job has finished and been dropped)
                // before `run_scoped` returns or unwinds, so all `'scope` borrows
                // remain valid for the entire lifetime of every erased job.
                unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'scope>, ErasedJob>(boxed) }
            })
            .collect();
        let queued = erased_jobs.len();
        let _dispatch = self.dispatch.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.active = queued;
            state.panic = None;
            state.queue.extend(erased_jobs);
        }
        let _guard = SubmitPoolGuard { inner: &self.inner };
        if queued == 1 {
            self.inner.work_cv.notify_one();
        } else {
            self.inner.work_cv.notify_all();
        }
        local();
    }
}

impl Drop for SubmitPool {
    fn drop(&mut self) {
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
        }
        self.inner.work_cv.notify_all();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

pub(super) fn submit_pool() -> &'static SubmitPool {
    static POOL: OnceLock<SubmitPool> = OnceLock::new();
    POOL.get_or_init(|| SubmitPool::new(SUBMIT_POOL_WORKERS, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn reuses_persistent_workers_for_scoped_borrows_and_shuts_down_cleanly() {
        let pool = SubmitPool::new(SUBMIT_POOL_WORKERS, false);
        let worker_ids = Mutex::new(std::collections::HashSet::new());
        for round in 0..4usize {
            let data = [round + 1, round + 2, round + 3, round + 4];
            let sum = AtomicUsize::new(0);
            pool.run_scoped(
                data[1..].iter().map(|&v| {
                    let sum = &sum;
                    let worker_ids = &worker_ids;
                    move || {
                        worker_ids.lock().unwrap().insert(std::thread::current().id());
                        sum.fetch_add(v, Ordering::Relaxed);
                    }
                }),
                || {
                    sum.fetch_add(data[0], Ordering::Relaxed);
                },
            );
            assert_eq!(sum.load(Ordering::Relaxed), data.iter().sum::<usize>());
        }
        assert!(worker_ids.lock().unwrap().len() <= SUBMIT_POOL_WORKERS);
        drop(pool);
    }

    #[test]
    fn propagates_worker_panic_and_remains_healthy_afterward() {
        let pool = SubmitPool::new(SUBMIT_POOL_WORKERS, false);
        let ran = AtomicUsize::new(0);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pool.run_scoped(
                [false, true, false].into_iter().map(|boom| {
                    let ran = &ran;
                    move || {
                        if boom {
                            panic!("worker boom");
                        }
                        ran.fetch_add(1, Ordering::Relaxed);
                    }
                }),
                || {
                    ran.fetch_add(10, Ordering::Relaxed);
                },
            );
        }));
        assert!(result.is_err());
        assert_eq!(ran.load(Ordering::Relaxed), 12);

        // Pool remains fully usable after a worker panic.
        let after = AtomicUsize::new(0);
        pool.run_scoped(
            (0..3).map(|_| {
                let after = &after;
                move || {
                    after.fetch_add(1, Ordering::Relaxed);
                }
            }),
            || {
                after.fetch_add(1, Ordering::Relaxed);
            },
        );
        assert_eq!(after.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn unwinds_local_panic_after_inflight_workers_finish_and_supports_zero_workers() {
        let pool = SubmitPool::new(2, false);
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = AtomicUsize::new(0);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let started_w = started.clone();
            let finished_ref = &finished;
            pool.run_scoped(
                std::iter::once(move || {
                    {
                        let mut flag = started_w.0.lock().unwrap();
                        *flag = true;
                        started_w.1.notify_one();
                    }
                    finished_ref.fetch_add(1, Ordering::Release);
                }),
                || {
                    let mut flag = started.0.lock().unwrap();
                    while !*flag {
                        flag = started.1.wait(flag).unwrap();
                    }
                    panic!("local boom");
                },
            );
        }));
        assert!(res.is_err());
        assert_eq!(finished.load(Ordering::Acquire), 1);

        // Zero-worker pool falls back inline cleanly.
        let inline = SubmitPool::new(0, false);
        let mut total = 0usize;
        let acc = AtomicUsize::new(0);
        inline.run_scoped(
            [2usize, 3, 5].into_iter().map(|v| {
                let acc = &acc;
                move || {
                    acc.fetch_add(v, Ordering::Relaxed);
                }
            }),
            || {
                total += 1;
            },
        );
        assert_eq!(total + acc.load(Ordering::Relaxed), 11);
    }
}
