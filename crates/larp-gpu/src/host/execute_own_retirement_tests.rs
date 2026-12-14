use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use super::*;

static LOCK: Mutex<()> = Mutex::new(());

struct StateGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    started: u64,
    finished: u64,
    registering: u64,
    retired_contiguous: u64,
}

impl StateGuard {
    fn clear_thread_hooks() {
        ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
            let _ = slot.take();
        });
        RETIRE_ENTRY_HOOK.with(|slot| {
            let _ = slot.take();
        });
        RETIRE_AFTER_ZERO_REG_HOOK.with(|slot| {
            let _ = slot.take();
        });
    }

    fn enter(started: u64, finished: u64) -> Self {
        let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Self::clear_thread_hooks();
        let prev_started = STARTED.swap(started, Ordering::SeqCst);
        let prev_finished = FINISHED.swap(finished, Ordering::SeqCst);
        let prev_registering = REGISTERING.swap(0, Ordering::SeqCst);
        let retired_contiguous = {
            let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
            let prev = win.retired_contiguous;
            win.retired_contiguous = 0;
            win.retired_out_of_order.clear();
            win.active.clear();
            win.pending_retired.clear();
            win.pending_release.clear();
            prev
        };
        {
            let mut retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner());
            let mut release = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner());
            retired.clear();
            release.clear();
            RETIRED_QUEUED.store(0, Ordering::SeqCst);
        }
        Self {
            _lock: lock,
            started: prev_started,
            finished: prev_finished,
            registering: prev_registering,
            retired_contiguous,
        }
    }
}

impl Drop for StateGuard {
    fn drop(&mut self) {
        Self::clear_thread_hooks();
        {
            let mut retired = RETIRED.lock().unwrap_or_else(|e| e.into_inner());
            let mut release = RETIRED_RELEASE.lock().unwrap_or_else(|e| e.into_inner());
            retired.clear();
            release.clear();
            RETIRED_QUEUED.store(0, Ordering::SeqCst);
        }
        {
            let mut win = SUBMIT_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
            win.active.clear();
            win.retired_out_of_order.clear();
            win.pending_retired.clear();
            win.pending_release.clear();
            win.retired_contiguous = self.retired_contiguous;
        }
        REGISTERING.store(self.registering, Ordering::SeqCst);
        STARTED.store(self.started, Ordering::SeqCst);
        FINISHED.store(self.finished, Ordering::SeqCst);
    }
}

struct FlagOnDrop(Arc<AtomicBool>);
impl Drop for FlagOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn wait_for_flag(flag: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !flag.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::yield_now();
    }
    true
}

#[test]
fn execute_own_active_guard_defers_retire_until_submission_finishes() {
    let _state = StateGuard::enter(10, 10);

    // Idle: immediate drop when no submit/execute_own is active and STARTED <= FINISHED.
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
    let idle = Arc::new(AtomicBool::new(false));
    retire(FlagOnDrop(idle.clone()));
    assert!(idle.load(Ordering::SeqCst));

    // Simulate `execute_own` active before `STARTED` advances (`started == finished == 10`).
    let retired = Arc::new(AtomicBool::new(false));
    let retired_release = Arc::new(AtomicBool::new(false));
    let guard = enter_submit_guard();
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);

    retire(FlagOnDrop(retired.clone()));
    retire_release(64, FlagOnDrop(retired_release.clone()));
    assert!(!retired.load(Ordering::SeqCst));
    assert!(!retired_release.load(Ordering::SeqCst));

    // Advancing `STARTED` to 11 drains pending items and stamps them 11.
    assert_eq!(guard.advance_started(), 11);
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);

    // `bury(10)` must keep items stamped for submission 11; `bury(11)` drops them.
    bury(10);
    assert!(!retired.load(Ordering::SeqCst));
    assert!(!retired_release.load(Ordering::SeqCst));

    FINISHED.store(11, Ordering::SeqCst);
    bury(11);
    assert!(retired.load(Ordering::SeqCst));
    assert!(wait_for_flag(&retired_release));

    // Unwind inside guarded scope releases pending items without stranding when idle.
    let unwound = Arc::new(AtomicBool::new(false));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = enter_submit_guard();
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
        retire(FlagOnDrop(unwound.clone()));
        panic!("simulated unwind before STARTED");
    }));
    assert!(panicked.is_err());
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
    assert!(unwound.load(Ordering::SeqCst));
}

#[test]
fn execute_own_active_guard_concurrent_retire_in_pre_started_window() {
    let _state = StateGuard::enter(20, 20);
    let entered_window = Arc::new(Barrier::new(2));
    let retired_queued = Arc::new(Barrier::new(2));
    let retired = Arc::new(AtomicBool::new(false));
    let retired_release = Arc::new(AtomicBool::new(false));

    let submitter = {
        let entered_window = Arc::clone(&entered_window);
        let retired_queued = Arc::clone(&retired_queued);
        std::thread::spawn(move || {
            let guard = enter_submit_guard();
            entered_window.wait();
            retired_queued.wait();
            assert_eq!(guard.advance_started(), 21);
        })
    };

    entered_window.wait();
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
    retire(FlagOnDrop(retired.clone()));
    retire_release(128, FlagOnDrop(retired_release.clone()));
    assert!(!retired.load(Ordering::SeqCst));
    assert!(!retired_release.load(Ordering::SeqCst));
    retired_queued.wait();
    submitter.join().unwrap();

    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
    assert_eq!(STARTED.load(Ordering::SeqCst), 21);

    bury(20);
    assert!(!retired.load(Ordering::SeqCst));
    assert!(!retired_release.load(Ordering::SeqCst));

    FINISHED.store(21, Ordering::SeqCst);
    bury(21);
    assert!(retired.load(Ordering::SeqCst));
    assert!(wait_for_flag(&retired_release));
}

#[test]
fn execute_own_active_guard_covers_multiple_concurrent_submitters_and_barging() {
    let _state = StateGuard::enter(30, 30);
    let both_entered = Arc::new(Barrier::new(3));
    let release_t1 = Arc::new(Barrier::new(2));
    let release_t2 = Arc::new(Barrier::new(2));
    let retired = Arc::new(AtomicBool::new(false));
    let retired_release = Arc::new(AtomicBool::new(false));

    let t1 = {
        let both_entered = Arc::clone(&both_entered);
        let release_t1 = Arc::clone(&release_t1);
        std::thread::spawn(move || {
            let g1 = enter_submit_guard();
            both_entered.wait();
            release_t1.wait();
            assert_eq!(g1.advance_started(), 32);
        })
    };
    let t2 = {
        let both_entered = Arc::clone(&both_entered);
        let release_t2 = Arc::clone(&release_t2);
        std::thread::spawn(move || {
            let g2 = enter_submit_guard();
            both_entered.wait();
            release_t2.wait();
            assert_eq!(g2.advance_started(), 33);
        })
    };

    both_entered.wait();
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 2);
    retire(FlagOnDrop(retired.clone()));
    retire_release(128, FlagOnDrop(retired_release.clone()));
    assert!(!retired.load(Ordering::SeqCst));
    assert!(!retired_release.load(Ordering::SeqCst));

    // Third submitter enters AFTER retire and barges ahead to claim submission 31 first.
    let barger = enter_submit_guard();
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 3);
    assert_eq!(barger.advance_started(), 31);
    FINISHED.store(31, Ordering::SeqCst);
    bury(31);
    assert!(!retired.load(Ordering::SeqCst));
    assert!(!retired_release.load(Ordering::SeqCst));

    // T1 advances to 32 while T2 is still pre-STARTED; objects remain protected through 32.
    release_t1.wait();
    t1.join().unwrap();
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
    FINISHED.store(32, Ordering::SeqCst);
    bury(32);
    assert!(!retired.load(Ordering::SeqCst));
    assert!(!retired_release.load(Ordering::SeqCst));

    // T2 finally claims 33; pending items stamp at 33 and survive until 33 completes.
    release_t2.wait();
    t2.join().unwrap();
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
    assert_eq!(STARTED.load(Ordering::SeqCst), 33);
    bury(32);
    assert!(!retired.load(Ordering::SeqCst));
    assert!(!retired_release.load(Ordering::SeqCst));

    FINISHED.store(33, Ordering::SeqCst);
    bury(33);
    assert!(retired.load(Ordering::SeqCst));
    assert!(wait_for_flag(&retired_release));
}

#[test]
fn execute_own_retire_synchronizes_with_mid_registration_guard_entry() {
    fn check_mid_registration_window(
        base: u64,
        stage: GuardHookStage,
        do_retire: impl FnOnce(FlagOnDrop),
    ) {
        let _state = StateGuard::enter(base, base);
        let guard_paused = Arc::new(Barrier::new(2));
        let retire_entered = Arc::new(Barrier::new(2));
        let guard_ready = Arc::new(Barrier::new(2));
        let before_advance = Arc::new(Barrier::new(2));
        let dropped = Arc::new(AtomicBool::new(false));

        let submitter = {
            let guard_paused = Arc::clone(&guard_paused);
            let retire_entered = Arc::clone(&retire_entered);
            let guard_ready = Arc::clone(&guard_ready);
            let before_advance = Arc::clone(&before_advance);
            std::thread::spawn(move || {
                ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
                    slot.set(Some((
                        stage,
                        Box::new(move || {
                            assert_eq!(registering_count(), 1);
                            if stage == GuardHookStage::BeforeLock {
                                assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
                            }
                            guard_paused.wait();
                            retire_entered.wait();
                            for _ in 0..64 {
                                std::thread::yield_now();
                            }
                        }),
                    )));
                });
                let guard = enter_submit_guard();
                guard_ready.wait();
                before_advance.wait();
                assert_eq!(guard.advance_started(), base + 1);
            })
        };

        guard_paused.wait();
        assert!(try_enter_idle_retire_gate().is_none());
        RETIRE_ENTRY_HOOK.with(|slot| {
            slot.set(Some(Box::new(move || {
                assert!(try_enter_idle_retire_gate().is_none());
                retire_entered.wait();
            })));
        });

        do_retire(FlagOnDrop(Arc::clone(&dropped)));
        assert!(!dropped.load(Ordering::SeqCst));
        guard_ready.wait();
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
        assert_eq!(retired_waiting(), 1);

        before_advance.wait();
        submitter.join().unwrap();

        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
        assert_eq!(STARTED.load(Ordering::SeqCst), base + 1);
        bury(base);
        assert!(!dropped.load(Ordering::SeqCst));

        FINISHED.store(base + 1, Ordering::SeqCst);
        bury(base + 1);
        assert!(wait_for_flag(&dropped));
        assert_eq!(retired_waiting(), 0);
    }

    for (i, stage) in [
        GuardHookStage::BeforeLock,
        GuardHookStage::AfterLock,
        GuardHookStage::AfterActivePush,
    ]
    .into_iter()
    .enumerate()
    {
        let base = 40 + (i as u64) * 20;
        check_mid_registration_window(base, stage, retire);
        check_mid_registration_window(base + 10, stage, |item| retire_release(128, item));
    }
}

#[test]
fn idle_fast_path_is_genuinely_lock_free_when_mutexes_are_held() {
    let _state = StateGuard::enter(120, 120);
    {
        let gate = try_enter_idle_retire_gate();
        assert!(gate.is_some());
        assert_eq!(retire_gate_depth(), 1);
    }
    assert_eq!(retire_gate_depth(), 0);
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);

    let all_locked = Arc::new(Barrier::new(2));
    let release_all_locks = Arc::new(Barrier::new(2));

    let holder = {
        let all_locked = Arc::clone(&all_locked);
        let release_all_locks = Arc::clone(&release_all_locks);
        std::thread::spawn(move || {
            let win = SUBMIT_WINDOW.lock().unwrap();
            let retired = RETIRED.lock().unwrap();
            let release = RETIRED_RELEASE.lock().unwrap();
            all_locked.wait();
            release_all_locks.wait();
            drop((release, retired, win));
        })
    };

    all_locked.wait();

    // `retire`, `retire_release`, and `retired_waiting` must all complete
    // without locking `SUBMIT_WINDOW`, `RETIRED`, or `RETIRED_RELEASE` when
    // truly idle (all three mutexes are currently held by `holder`).
    let dropped_retired = Arc::new(AtomicBool::new(false));
    let dropped_release = Arc::new(AtomicBool::new(false));
    retire(FlagOnDrop(Arc::clone(&dropped_retired)));
    retire_release(64, FlagOnDrop(Arc::clone(&dropped_release)));
    assert!(dropped_retired.load(Ordering::SeqCst));
    assert!(dropped_release.load(Ordering::SeqCst));
    assert_eq!(retire_gate_depth(), 0);
    assert_eq!(retired_waiting(), 0);
    {
        // Holding an idle retire gate must not cause `retired_waiting()` to
        // fall back to locking `SUBMIT_WINDOW` / `RETIRED` / `RETIRED_RELEASE`.
        let _gate = try_enter_idle_retire_gate().expect("idle gate should enter");
        assert_eq!(retire_gate_depth(), 1);
        assert_eq!(retired_waiting(), 0);
    }
    assert_eq!(retire_gate_depth(), 0);

    release_all_locks.wait();
    holder.join().unwrap();

    // When an item IS queued in `RETIRED` (not truly idle) while no submitter
    // is registering, `retired_waiting` must NOT falsely return `0` and must
    // still avoid locking `SUBMIT_WINDOW`.
    STARTED.store(121, Ordering::SeqCst);
    let queued = Arc::new(AtomicBool::new(false));
    retire(FlagOnDrop(Arc::clone(&queued)));
    assert!(!queued.load(Ordering::SeqCst));

    let win_locked = Arc::new(Barrier::new(2));
    let release_win = Arc::new(Barrier::new(2));
    let win_holder = {
        let win_locked = Arc::clone(&win_locked);
        let release_win = Arc::clone(&release_win);
        std::thread::spawn(move || {
            let _win = SUBMIT_WINDOW.lock().unwrap();
            win_locked.wait();
            release_win.wait();
        })
    };
    win_locked.wait();
    assert_eq!(retired_waiting(), 1);
    release_win.wait();
    win_holder.join().unwrap();

    FINISHED.store(121, Ordering::SeqCst);
    bury(121);
    assert!(queued.load(Ordering::SeqCst));
    assert_eq!(retired_waiting(), 0);
}

#[test]
fn concurrent_submit_registration_and_retire_stress_never_drops_early() {
    const MAX_RETIRES: usize = 6000;

    struct DropClearsAlive {
        idx: usize,
        alive: Arc<Vec<AtomicBool>>,
    }
    impl Drop for DropClearsAlive {
        fn drop(&mut self) {
            self.alive[self.idx].store(false, Ordering::SeqCst);
        }
    }

    let _state = StateGuard::enter(200, 200);
    let premature = Arc::new(AtomicBool::new(false));
    let alive = Arc::new(
        (0..=MAX_RETIRES)
            .map(|_| AtomicBool::new(true))
            .collect::<Vec<_>>(),
    );
    let current_slot = Arc::new(AtomicUsize::new(0));
    let start = Arc::new(Barrier::new(4));
    let done = Arc::new(AtomicBool::new(false));
    let completions = Arc::new(Mutex::new((200u64, BTreeSet::<u64>::new())));

    let mut handles = Vec::new();
    for s in 0..2usize {
        let start = Arc::clone(&start);
        let alive = Arc::clone(&alive);
        let current_slot = Arc::clone(&current_slot);
        let premature = Arc::clone(&premature);
        let completions = Arc::clone(&completions);
        handles.push(std::thread::spawn(move || {
            start.wait();
            for step in 0..1200u32 {
                let early_observed = Arc::new(AtomicUsize::new(MAX_RETIRES));
                let mode = (step as usize + s) & 3;
                if mode == 1 || mode == 2 {
                    let stage = if mode == 1 {
                        GuardHookStage::BeforeLock
                    } else {
                        GuardHookStage::AfterLock
                    };
                    let current_slot = Arc::clone(&current_slot);
                    let early_observed = Arc::clone(&early_observed);
                    ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
                        slot.set(Some((
                            stage,
                            Box::new(move || {
                                early_observed
                                    .store(current_slot.load(Ordering::SeqCst), Ordering::SeqCst);
                                std::thread::yield_now();
                            }),
                        )));
                    });
                }

                let guard = enter_submit_guard();
                let early_idx = early_observed.load(Ordering::SeqCst);
                let pre_started_idx = current_slot.load(Ordering::SeqCst);
                if !alive[early_idx].load(Ordering::SeqCst)
                    || !alive[pre_started_idx].load(Ordering::SeqCst)
                {
                    premature.store(true, Ordering::SeqCst);
                }
                if step & 7 == 0 {
                    std::thread::yield_now();
                }
                if !alive[early_idx].load(Ordering::SeqCst)
                    || !alive[pre_started_idx].load(Ordering::SeqCst)
                {
                    premature.store(true, Ordering::SeqCst);
                }

                let number = guard.advance_started();
                if step & 3 == 0 {
                    std::thread::yield_now();
                }

                {
                    let mut comp = completions.lock().unwrap();
                    // `number` has not been marked completed yet, so `FINISHED < number`
                    // holds strictly here; neither `early_idx` nor `pre_started_idx`
                    // may have been dropped yet.
                    assert!(FINISHED.load(Ordering::SeqCst) < number);
                    if !alive[early_idx].load(Ordering::SeqCst)
                        || !alive[pre_started_idx].load(Ordering::SeqCst)
                    {
                        premature.store(true, Ordering::SeqCst);
                    }
                    let (settled, pending_set) = &mut *comp;
                    pending_set.insert(number);
                    loop {
                        let next = *settled + 1;
                        if !pending_set.remove(&next) {
                            break;
                        }
                        *settled = next;
                        FINISHED.store(next, Ordering::SeqCst);
                        bury(next);
                    }
                }

                // Periodically pause briefly when caught up so `try_enter_idle_retire_gate`
                // and `retired_waiting` exercise the idle lock-free path under contention.
                if step & 15 == 0 {
                    std::thread::yield_now();
                }
            }
        }));
    }

    for r in 0..2usize {
        let start = Arc::clone(&start);
        let done = Arc::clone(&done);
        let alive = Arc::clone(&alive);
        let current_slot = Arc::clone(&current_slot);
        handles.push(std::thread::spawn(move || {
            start.wait();
            let mut iter = 0u64;
            loop {
                let claimed =
                    current_slot.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                        if cur < MAX_RETIRES && (!done.load(Ordering::Relaxed) || cur < 400) {
                            Some(cur + 1)
                        } else {
                            None
                        }
                    });
                let Ok(idx) = claimed else {
                    if done.load(Ordering::Relaxed) || current_slot.load(Ordering::Relaxed) >= MAX_RETIRES {
                        break;
                    }
                    std::thread::yield_now();
                    continue;
                };
                let item = DropClearsAlive {
                    idx,
                    alive: Arc::clone(&alive),
                };
                if (iter + r as u64) & 1 == 0 {
                    retire(item);
                } else {
                    retire_release(32, item);
                }
                if iter & 15 == 0 {
                    let _ = retired_waiting();
                }
                iter += 1;
            }
        }));
    }

    for h in handles.drain(..2) {
        h.join().unwrap();
    }
    done.store(true, Ordering::SeqCst);
    for h in handles {
        h.join().unwrap();
    }

    let final_started = STARTED.load(Ordering::SeqCst);
    FINISHED.store(final_started, Ordering::SeqCst);
    bury(final_started);

    let retired_total = current_slot.load(Ordering::SeqCst);
    assert!(retired_total >= 400);
    for flag in alive.iter().take(retired_total) {
        assert!(wait_for_cleared(flag), "retired object remained stranded after final bury");
    }
    assert!(alive[MAX_RETIRES].load(Ordering::SeqCst));

    assert!(
        !premature.load(Ordering::SeqCst),
        "retired object dropped before concurrent submission finished"
    );
    assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);
    assert_eq!(registering_count(), 0);
    assert_eq!(retire_gate_depth(), 0);
    assert_eq!(retired_waiting(), 0);
}

#[test]
fn retire_defers_when_submitter_enters_after_zero_registering_observation() {
    fn check_after_zero_reg_race(
        base: u64,
        do_retire: impl FnOnce(FlagOnDrop) + Send + 'static,
    ) {
        let _state = StateGuard::enter(base, base);
        let zero_reg_observed = Arc::new(Barrier::new(2));
        let submitter_registered = Arc::new(Barrier::new(2));
        let before_advance = Arc::new(Barrier::new(2));
        let dropped = Arc::new(AtomicBool::new(false));

        let retirer = {
            let zero_reg_observed = Arc::clone(&zero_reg_observed);
            let submitter_registered = Arc::clone(&submitter_registered);
            let dropped = Arc::clone(&dropped);
            std::thread::spawn(move || {
                RETIRE_AFTER_ZERO_REG_HOOK.with(|slot| {
                    slot.set(Some(Box::new(move || {
                        assert_eq!(registering_count(), 0);
                        assert_eq!(retire_gate_depth(), 0);
                        zero_reg_observed.wait();
                        submitter_registered.wait();
                    })));
                });
                do_retire(FlagOnDrop(dropped));
            })
        };

        // Pause retiring thread strictly after observing `reg_count == 0` and before its CAS.
        zero_reg_observed.wait();

        let submitter = {
            let submitter_registered = Arc::clone(&submitter_registered);
            let before_advance = Arc::clone(&before_advance);
            std::thread::spawn(move || {
                let guard = enter_submit_guard();
                assert_eq!(registering_count(), 1);
                assert_eq!(retire_gate_depth(), 0);
                submitter_registered.wait();
                before_advance.wait();
                assert_eq!(guard.advance_started(), base + 1);
            })
        };

        // Retirer resumes, loses its gate CAS against the new submitter, and defers.
        retirer.join().unwrap();
        assert!(!dropped.load(Ordering::SeqCst));
        assert_eq!(retire_gate_depth(), 0);
        assert_eq!(registering_count(), 1);
        assert_eq!(STARTED.load(Ordering::SeqCst), base);
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 1);
        assert_eq!(retired_waiting(), 1);

        before_advance.wait();
        submitter.join().unwrap();

        assert_eq!(STARTED.load(Ordering::SeqCst), base + 1);
        assert_eq!(registering_count(), 0);
        assert_eq!(retire_gate_depth(), 0);
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().active.len(), 0);

        bury(base);
        assert!(!dropped.load(Ordering::SeqCst));
        assert_eq!(retired_waiting(), 1);

        FINISHED.store(base + 1, Ordering::SeqCst);
        bury(base + 1);
        assert!(wait_for_flag(&dropped));
        assert_eq!(retired_waiting(), 0);
    }

    check_after_zero_reg_race(300, retire);
    check_after_zero_reg_race(310, |item| retire_release(128, item));

    // Also cover the case where the racing submitter completes `advance_started()`
    // (`reg_count` returns to 0 while `STARTED > FINISHED`) before the paused
    // retirer retries its gate CAS: the post-CAS `STARTED <= FINISHED` check must
    // roll back `IdleRetireGateGuard` and defer until `FINISHED` catches up.
    fn check_after_zero_reg_completed_submit_race(
        base: u64,
        do_retire: impl FnOnce(FlagOnDrop) + Send + 'static,
    ) {
        let _state = StateGuard::enter(base, base);
        let zero_reg_observed = Arc::new(Barrier::new(2));
        let submit_started = Arc::new(Barrier::new(2));
        let dropped = Arc::new(AtomicBool::new(false));

        let retirer = {
            let zero_reg_observed = Arc::clone(&zero_reg_observed);
            let submit_started = Arc::clone(&submit_started);
            let dropped = Arc::clone(&dropped);
            std::thread::spawn(move || {
                RETIRE_AFTER_ZERO_REG_HOOK.with(|slot| {
                    slot.set(Some(Box::new(move || {
                        assert_eq!(registering_count(), 0);
                        assert_eq!(retire_gate_depth(), 0);
                        zero_reg_observed.wait();
                        submit_started.wait();
                    })));
                });
                do_retire(FlagOnDrop(dropped));
            })
        };

        zero_reg_observed.wait();

        let guard = enter_submit_guard();
        assert_eq!(guard.advance_started(), base + 1);
        assert_eq!(registering_count(), 0);
        assert_eq!(FINISHED.load(Ordering::SeqCst), base);

        submit_started.wait();
        retirer.join().unwrap();

        assert!(!dropped.load(Ordering::SeqCst));
        assert_eq!(retire_gate_depth(), 0);
        assert_eq!(registering_count(), 0);
        assert_eq!(retired_waiting(), 1);

        bury(base);
        assert!(!dropped.load(Ordering::SeqCst));

        FINISHED.store(base + 1, Ordering::SeqCst);
        bury(base + 1);
        assert!(wait_for_flag(&dropped));
        assert_eq!(retired_waiting(), 0);
    }

    check_after_zero_reg_completed_submit_race(312, retire);
    check_after_zero_reg_completed_submit_race(316, |item| retire_release(128, item));
}

#[test]
fn submitter_honors_retire_gate_until_idle_drop_completes() {
    struct PauseInDrop {
        in_drop: Arc<Barrier>,
        release_drop: Arc<Barrier>,
        drop_done: Arc<AtomicBool>,
    }

    impl Drop for PauseInDrop {
        fn drop(&mut self) {
            assert_eq!(retire_gate_depth(), 1);
            self.in_drop.wait();
            self.release_drop.wait();
            self.drop_done.store(true, Ordering::SeqCst);
        }
    }

    fn check_gate_blocks_submitter(
        base: u64,
        do_retire: impl FnOnce(PauseInDrop) + Send + 'static,
    ) {
        let _state = StateGuard::enter(base, base);
        let in_drop = Arc::new(Barrier::new(2));
        let release_drop = Arc::new(Barrier::new(2));
        let blocked_on_gate = Arc::new(AtomicBool::new(false));
        let drop_done = Arc::new(AtomicBool::new(false));
        let submit_entered = Arc::new(AtomicBool::new(false));

        let retirer = {
            let in_drop = Arc::clone(&in_drop);
            let release_drop = Arc::clone(&release_drop);
            let drop_done = Arc::clone(&drop_done);
            std::thread::spawn(move || {
                do_retire(PauseInDrop {
                    in_drop,
                    release_drop,
                    drop_done,
                });
            })
        };

        in_drop.wait();
        assert_eq!(retire_gate_depth(), 1);
        assert!(!drop_done.load(Ordering::SeqCst));

        let submitter = {
            let blocked_on_gate = Arc::clone(&blocked_on_gate);
            let drop_done = Arc::clone(&drop_done);
            let submit_entered = Arc::clone(&submit_entered);
            std::thread::spawn(move || {
                ENTER_SUBMIT_GUARD_HOOK.with(|slot| {
                    slot.set(Some((
                        GuardHookStage::BlockedOnRetireGate,
                        Box::new(move || {
                            blocked_on_gate.store(true, Ordering::SeqCst);
                        }),
                    )));
                });
                let guard = enter_submit_guard();
                let saw_drop_done = drop_done.load(Ordering::SeqCst);
                submit_entered.store(true, Ordering::SeqCst);
                assert!(
                    saw_drop_done,
                    "enter_submit_guard returned before idle drop completed"
                );
                assert_eq!(retire_gate_depth(), 0);
                assert_eq!(guard.advance_started(), base + 1);
            })
        };

        let deadline = Instant::now() + Duration::from_secs(2);
        while !blocked_on_gate.load(Ordering::SeqCst)
            && !submit_entered.load(Ordering::SeqCst)
        {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for submitter to reach retire gate"
            );
            std::thread::yield_now();
        }
        for _ in 0..128 {
            std::thread::yield_now();
        }
        let saw_blocked = blocked_on_gate.load(Ordering::SeqCst);
        let entered_early = submit_entered.load(Ordering::SeqCst);
        let drop_finished_early = drop_done.load(Ordering::SeqCst);
        let mid_reg_count = registering_count();
        let mid_gate_depth = retire_gate_depth();

        release_drop.wait();
        retirer.join().unwrap();
        submitter.join().unwrap();

        assert!(saw_blocked, "submitter did not observe active retire gate");
        assert!(!entered_early, "submitter entered while retire gate was held");
        assert!(!drop_finished_early);
        assert_eq!(mid_reg_count, 0);
        assert_eq!(mid_gate_depth, 1);

        assert!(drop_done.load(Ordering::SeqCst));
        assert!(submit_entered.load(Ordering::SeqCst));
        assert_eq!(STARTED.load(Ordering::SeqCst), base + 1);
        assert_eq!(registering_count(), 0);
        assert_eq!(retire_gate_depth(), 0);

        FINISHED.store(base + 1, Ordering::SeqCst);
        bury(base + 1);
        assert_eq!(retired_waiting(), 0);
    }

    check_gate_blocks_submitter(320, retire);
    check_gate_blocks_submitter(330, |item| retire_release(128, item));
}

#[test]
fn reentrant_idle_retire_inside_drop_does_not_deadlock() {
    struct Leaf {
        expected_depth: usize,
        dropped: Arc<AtomicBool>,
    }

    impl Drop for Leaf {
        fn drop(&mut self) {
            assert_eq!(retire_gate_depth(), self.expected_depth);
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    struct InnerRetiresLeaf {
        inner_dropped: Arc<AtomicBool>,
        leaf_dropped: Arc<AtomicBool>,
    }

    impl Drop for InnerRetiresLeaf {
        fn drop(&mut self) {
            assert_eq!(retire_gate_depth(), 2);
            retire(Leaf {
                expected_depth: 3,
                dropped: Arc::clone(&self.leaf_dropped),
            });
            assert!(self.leaf_dropped.load(Ordering::SeqCst));
            assert_eq!(retire_gate_depth(), 2);
            self.inner_dropped.store(true, Ordering::SeqCst);
        }
    }

    struct OuterRetiresInner {
        outer_dropped: Arc<AtomicBool>,
        inner_dropped: Arc<AtomicBool>,
        leaf_dropped: Arc<AtomicBool>,
        release_leaf_dropped: Arc<AtomicBool>,
    }

    impl Drop for OuterRetiresInner {
        fn drop(&mut self) {
            assert_eq!(retire_gate_depth(), 1);
            retire(InnerRetiresLeaf {
                inner_dropped: Arc::clone(&self.inner_dropped),
                leaf_dropped: Arc::clone(&self.leaf_dropped),
            });
            assert!(self.inner_dropped.load(Ordering::SeqCst));
            assert_eq!(retire_gate_depth(), 1);

            retire_release(
                64,
                Leaf {
                    expected_depth: 2,
                    dropped: Arc::clone(&self.release_leaf_dropped),
                },
            );
            assert!(self.release_leaf_dropped.load(Ordering::SeqCst));
            assert_eq!(retire_gate_depth(), 1);
            self.outer_dropped.store(true, Ordering::SeqCst);
        }
    }

    let _state = StateGuard::enter(340, 340);
    let all_locked = Arc::new(Barrier::new(2));
    let release_all_locks = Arc::new(Barrier::new(2));
    let holder = {
        let all_locked = Arc::clone(&all_locked);
        let release_all_locks = Arc::clone(&release_all_locks);
        std::thread::spawn(move || {
            let win = SUBMIT_WINDOW.lock().unwrap();
            let retired = RETIRED.lock().unwrap();
            let release = RETIRED_RELEASE.lock().unwrap();
            all_locked.wait();
            release_all_locks.wait();
            drop((release, retired, win));
        })
    };
    all_locked.wait();

    let outer_dropped = Arc::new(AtomicBool::new(false));
    let inner_dropped = Arc::new(AtomicBool::new(false));
    let leaf_dropped = Arc::new(AtomicBool::new(false));
    let release_leaf_dropped = Arc::new(AtomicBool::new(false));

    retire(OuterRetiresInner {
        outer_dropped: Arc::clone(&outer_dropped),
        inner_dropped: Arc::clone(&inner_dropped),
        leaf_dropped: Arc::clone(&leaf_dropped),
        release_leaf_dropped: Arc::clone(&release_leaf_dropped),
    });

    assert!(outer_dropped.load(Ordering::SeqCst));
    assert!(inner_dropped.load(Ordering::SeqCst));
    assert!(leaf_dropped.load(Ordering::SeqCst));
    assert!(release_leaf_dropped.load(Ordering::SeqCst));
    assert_eq!(retire_gate_depth(), 0);
    assert_eq!(registering_count(), 0);
    assert_eq!(retired_waiting(), 0);

    release_all_locks.wait();
    holder.join().unwrap();

    // Panic inside an idle `Drop::drop` must still unwind `IdleRetireGateGuard`
    // so `retire_gate_depth` returns to 0 and subsequent submitters do not hang.
    struct PanicInDrop;
    impl Drop for PanicInDrop {
        fn drop(&mut self) {
            assert_eq!(retire_gate_depth(), 1);
            panic!("simulated panic in idle drop");
        }
    }
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        retire(PanicInDrop);
    }));
    assert!(unwound.is_err());
    assert_eq!(retire_gate_depth(), 0);

    let guard = enter_submit_guard();
    assert_eq!(guard.advance_started(), 341);
    FINISHED.store(341, Ordering::SeqCst);
    bury(341);
    assert_eq!(retire_gate_depth(), 0);
    assert_eq!(registering_count(), 0);
}

fn wait_for_cleared(flag: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while flag.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::yield_now();
    }
    true
}

#[test]
fn execute_own_texture_chain_and_sweep_cadence() {
    let shown_key = 0x1000usize;
    let empty_over: [usize; 0] = [];
    let single: Vec<usize> = std::iter::once(shown_key)
        .chain(empty_over.iter().copied())
        .collect();
    assert_eq!(single, vec![0x1000]);

    let multi_over = [0x2000usize, 0x3000usize];
    let chained: Vec<usize> = std::iter::once(shown_key)
        .chain(multi_over.iter().copied())
        .collect();
    assert_eq!(chained, vec![0x1000, 0x2000, 0x3000]);

    // Present-only or drained frames (`behind == false`) always sweep;
    // frames behind active flights sweep only after `SWEEP_SETTLE_MS`.
    assert!(should_sweep_before_submit(false, 100, 100));
    assert!(!should_sweep_before_submit(true, 100 + SWEEP_SETTLE_MS, 100));
    assert!(should_sweep_before_submit(true, 100 + SWEEP_SETTLE_MS + 1, 100));
}

#[test]
fn coalesce_sends_defaults_on_and_honors_disable_values() {
    assert!(parse_coalesce_sends(None));
    assert!(parse_coalesce_sends(Some("")));
    assert!(parse_coalesce_sends(Some("1")));
    assert!(parse_coalesce_sends(Some("on")));
    assert!(parse_coalesce_sends(Some("TRUE")));
    assert!(!parse_coalesce_sends(Some("0")));
    assert!(!parse_coalesce_sends(Some(" 0 ")));
    assert!(!parse_coalesce_sends(Some("off")));
    assert!(!parse_coalesce_sends(Some("FALSE")));
    assert!(!parse_coalesce_sends(Some(" no ")));
}

#[test]
fn sweep_guard_rejects_concurrent_reentry_and_unwinds_cleanly() {
    let flag = AtomicBool::new(false);
    {
        let first = try_enter_sweep(&flag);
        assert!(first.is_some());
        assert!(flag.load(Ordering::Acquire));
        // Concurrent second sweep skips non-blocking rather than stalling.
        assert!(try_enter_sweep(&flag).is_none());
    }
    assert!(!flag.load(Ordering::Acquire));

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = try_enter_sweep(&flag).expect("flag should be free");
        panic!("simulated panic in sweep");
    }));
    assert!(panicked.is_err());
    assert!(!flag.load(Ordering::Acquire));
    assert!(try_enter_sweep(&flag).is_some());
}

#[test]
fn stamp_ready_retirements_drops_immediately_when_finished_already_caught_up() {
    let _state = StateGuard::enter(80, 80);
    let dropped_retired = Arc::new(AtomicBool::new(false));
    let dropped_release = Arc::new(AtomicBool::new(false));

    // Simulate `FINISHED` having already caught up to (and buried) `stamp`
    // before a preempted thread reaches `stamp_ready_retirements`.
    stamp_ready_retirements(
        80,
        vec![Retired(Box::new(FlagOnDrop(Arc::clone(&dropped_retired))))],
        vec![ReleaseEntry {
            at: 0,
            entries: 1,
            bytes: 64,
            object: Box::new([FlagOnDrop(Arc::clone(&dropped_release))]),
        }],
    );

    assert!(dropped_retired.load(Ordering::SeqCst));
    assert!(dropped_release.load(Ordering::SeqCst));
    assert_eq!(retired_waiting(), 0);
}

fn wait_for_reaper_drained() {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let stats = reaper_stats();
        if stats.queued_entries == 0 && stats.accounted_bytes == 0 {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for larp-reaper drain: {stats:?}"
        );
        std::thread::yield_now();
    }
}

fn reset_reaper_peaks_for_test() {
    REAPER_PEAK_BYTES.store(0, Ordering::SeqCst);
    REAPER_PEAK_ENTRIES.store(0, Ordering::SeqCst);
    REAPER_OLDEST_AGE_MS.store(0, Ordering::SeqCst);
}

struct CountDrop(Arc<AtomicUsize>);
impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct GateDrop {
    entered: Arc<Barrier>,
    release: Arc<Barrier>,
}
impl Drop for GateDrop {
    fn drop(&mut self) {
        self.entered.wait();
        self.release.wait();
    }
}

#[test]
fn bury_retains_in_place_and_preserves_queue_capacity() {
    let _state = StateGuard::enter(400, 400);

    // Verify `drain_ready_in_place` preserves backing pointer/capacity across partial drains.
    let mut list: Vec<(u64, usize)> = Vec::with_capacity(64);
    let orig_ptr = list.as_ptr();
    let orig_cap = list.capacity();
    list.extend([(10, 1), (20, 2), (12, 3), (30, 4), (15, 5)]);
    let mut keep = Vec::new();
    let mut done = Vec::new();

    // No item ready -> untouched, zero moves.
    drain_ready_in_place(&mut list, &mut keep, &mut done, |&(at, _)| at <= 5);
    assert!(done.is_empty());
    assert_eq!(list, vec![(10, 1), (20, 2), (12, 3), (30, 4), (15, 5)]);
    assert_eq!(list.as_ptr(), orig_ptr);
    assert_eq!(list.capacity(), orig_cap);

    // Partial drain (`at <= 15`) keeps unready items in order and preserves buffer capacity.
    drain_ready_in_place(&mut list, &mut keep, &mut done, |&(at, _)| at <= 15);
    assert_eq!(done, vec![(10, 1), (12, 3), (15, 5)]);
    assert_eq!(list, vec![(20, 2), (30, 4)]);
    assert!(keep.is_empty());
    assert_eq!(list.as_ptr(), orig_ptr);
    assert_eq!(list.capacity(), orig_cap);

    // End-to-end `bury()` preserves capacity on both `RETIRED` and `RETIRED_RELEASE`.
    let r_cap = {
        let mut r = RETIRED.lock().unwrap();
        r.reserve(64);
        r.capacity()
    };
    let rr_cap = {
        let mut rr = RETIRED_RELEASE.lock().unwrap();
        rr.reserve(64);
        rr.capacity()
    };

    STARTED.store(402, Ordering::SeqCst);
    let drop_401 = Arc::new(AtomicBool::new(false));
    let drop_402 = Arc::new(AtomicBool::new(false));
    let rel_401 = Arc::new(AtomicBool::new(false));
    let rel_402 = Arc::new(AtomicBool::new(false));
    {
        let mut r = RETIRED.lock().unwrap();
        r.push((401, Retired(Box::new(FlagOnDrop(Arc::clone(&drop_401))))));
        r.push((402, Retired(Box::new(FlagOnDrop(Arc::clone(&drop_402))))));
    }
    {
        let mut rr = RETIRED_RELEASE.lock().unwrap();
        rr.push(ReleaseEntry {
            at: 401,
            entries: 1,
            bytes: 64,
            object: Box::new([FlagOnDrop(Arc::clone(&rel_401))]),
        });
        rr.push(ReleaseEntry {
            at: 402,
            entries: 1,
            bytes: 64,
            object: Box::new([FlagOnDrop(Arc::clone(&rel_402))]),
        });
    }
    RETIRED_QUEUED.store(4, Ordering::SeqCst);

    FINISHED.store(401, Ordering::SeqCst);
    bury(401);
    assert!(drop_401.load(Ordering::SeqCst));
    assert!(!drop_402.load(Ordering::SeqCst));
    assert!(wait_for_flag(&rel_401));
    assert!(!rel_402.load(Ordering::SeqCst));
    assert_eq!(retired_waiting(), 2);
    assert_eq!(RETIRED.lock().unwrap().capacity(), r_cap);
    assert_eq!(RETIRED_RELEASE.lock().unwrap().capacity(), rr_cap);

    FINISHED.store(402, Ordering::SeqCst);
    bury(402);
    assert!(drop_402.load(Ordering::SeqCst));
    assert!(wait_for_flag(&rel_402));
    assert_eq!(retired_waiting(), 0);
    assert_eq!(RETIRED.lock().unwrap().capacity(), r_cap);
    assert_eq!(RETIRED_RELEASE.lock().unwrap().capacity(), rr_cap);
}

#[test]
fn reaper_mixed_prefix_crosses_collection_boundaries() {
    let drops = [(); 4].map(|_| Arc::new(AtomicUsize::new(0)));
    let item = |i: usize| CountDrop(drops[i].clone());
    let mut group = (
        vec![item(0)].into_iter(),
        vec![item(1), item(2)].into_iter(),
        vec![item(3)].into_iter(),
    );
    let prefix = group.take_prefix(2).unwrap();
    drop(group);
    assert_eq!(drops.each_ref().map(|n| n.load(Ordering::SeqCst)), [0, 0, 1, 1]);
    drop(prefix);
    assert_eq!(drops.each_ref().map(|n| n.load(Ordering::SeqCst)), [1; 4]);
}

#[test]
fn reaper_tuple_split_preserves_completion_and_drops_tail_outside_lock() {
    struct Probe(Arc<AtomicUsize>, Arc<AtomicUsize>);
    impl Drop for Probe {
        fn drop(&mut self) {
            if REAPER_PENDING_TIMESTAMPS.try_lock().is_ok() {
                self.1.fetch_add(1, Ordering::SeqCst);
            }
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let _state = StateGuard::enter(470, 470);
    wait_for_reaper_drained();
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    reap_now(REAPER_BYTE_BUDGET - 2 * UNKNOWN_ENTRY_BYTES, vec![GateDrop {
        entered: entered.clone(),
        release: release.clone(),
    }]);
    entered.wait();

    let drops = [(); 4].map(|_| Arc::new(AtomicUsize::new(0)));
    let unlocked = Arc::new(AtomicUsize::new(0));
    let item = |i: usize| Probe(drops[i].clone(), unlocked.clone());
    let counts = || drops.each_ref().map(|n| n.load(Ordering::SeqCst));
    STARTED.store(471, Ordering::SeqCst);
    REAPER_SPLIT_STAMPS.set(None);
    retire_release_payload(4, 0, (
        vec![item(0)].into_iter(),
        vec![item(1), item(2)].into_iter(),
        vec![item(3)].into_iter(),
    ));
    bury(470);
    let before = counts();
    FINISHED.store(471, Ordering::SeqCst);
    bury(471);
    let stamps = REAPER_SPLIT_STAMPS.take();
    let inline = counts();
    let unlocked_tail = unlocked.load(Ordering::SeqCst);
    let stats = reaper_stats();
    release.wait();
    wait_for_reaper_drained();

    assert_eq!(before, [0; 4]);
    assert_eq!(stamps, Some((471, 471)));
    assert_eq!(inline, [0, 0, 1, 1]);
    assert_eq!(unlocked_tail, 2);
    assert_eq!(stats.queued_entries, 3);
    assert_eq!(stats.accounted_bytes, REAPER_BYTE_BUDGET);
    assert_eq!(counts(), [1; 4]);
}

#[test]
fn reaper_grouped_unknown_releases_only_excess_inline_after_completion() {
    struct Probe(Arc<AtomicUsize>, Arc<AtomicBool>);
    impl Drop for Probe {
        fn drop(&mut self) {
            self.1.store(REAPER_PENDING_TIMESTAMPS.try_lock().is_ok(), Ordering::SeqCst);
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let _state = StateGuard::enter(470, 470);
    wait_for_reaper_drained();
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    reap_now(63 * 1024 * 1024, vec![GateDrop {
        entered: entered.clone(),
        release: release.clone(),
    }]);
    entered.wait();

    let first = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(AtomicUsize::new(0));
    let counts = || (first.load(Ordering::SeqCst), last.load(Ordering::SeqCst));
    STARTED.store(471, Ordering::SeqCst);
    let unlocked = Arc::new(AtomicBool::new(false));
    retire_release_many(2, 0, vec![
        Probe(first.clone(), unlocked.clone()),
        Probe(last.clone(), unlocked.clone()),
    ]);
    bury(470);
    let before = counts();
    FINISHED.store(471, Ordering::SeqCst);
    bury(471);
    let inline = counts();
    let outside_lock = unlocked.load(Ordering::SeqCst);
    let stats = reaper_stats();
    release.wait();
    wait_for_reaper_drained();

    assert_eq!(before, (0, 0));
    assert_eq!(inline, (0, 1));
    assert!(outside_lock);
    assert_eq!(stats.queued_entries, 2);
    assert_eq!(stats.accounted_bytes, REAPER_BYTE_BUDGET);
    assert_eq!(counts(), (1, 1));
}

#[test]
fn reaper_immediate_burst_queues_only_the_fitting_prefix() {
    let _state = StateGuard::enter(480, 480);
    wait_for_reaper_drained();
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    reap_now(0, vec![GateDrop {
        entered: entered.clone(),
        release: release.clone(),
    }]);
    entered.wait();

    // One in flight and 32 queued leave room for 31 of the next 32.
    let first = Arc::new(AtomicUsize::new(0));
    reap_now(0, (0..32).map(|_| CountDrop(first.clone())).collect());
    let prefix = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(AtomicUsize::new(0));
    let mut burst: Vec<_> = (0..31).map(|_| CountDrop(prefix.clone())).collect();
    burst.push(CountDrop(last.clone()));
    reap_now(0, burst);
    let stats = reaper_stats();
    let inline = (
        first.load(Ordering::SeqCst),
        prefix.load(Ordering::SeqCst),
        last.load(Ordering::SeqCst),
    );
    release.wait();
    wait_for_reaper_drained();

    assert_eq!(inline, (0, 0, 1));
    assert_eq!(stats.queued_entries, 64);
    assert_eq!(stats.accounted_bytes, REAPER_BYTE_BUDGET);
    assert_eq!(first.load(Ordering::SeqCst), 32);
    assert_eq!(prefix.load(Ordering::SeqCst), 31);
    assert_eq!(last.load(Ordering::SeqCst), 1);
    assert_eq!(reaper_stats().accounted_bytes, 0);
}

#[test]
fn reaper_unknown_batches_offload_until_shared_allowance_is_full() {
    let _state = StateGuard::enter(490, 490);
    wait_for_reaper_drained();
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    STARTED.store(491, Ordering::SeqCst);
    retire_release(
        1,
        GateDrop {
            entered: entered.clone(),
            release: release.clone(),
        },
    );
    FINISHED.store(491, Ordering::SeqCst);
    bury(491);
    entered.wait();

    // The in-flight gate leaves room for 63 unknown items. Capture all
    // observations before unblocking the worker, then assert after drain.
    let burst = Arc::new(AtomicUsize::new(0));
    reap_now(0, (0..32).map(|_| CountDrop(burst.clone())).collect());
    let fenced = Arc::new(AtomicUsize::new(0));
    STARTED.store(492, Ordering::SeqCst);
    for _ in 0..32 {
        retire_release(0, CountDrop(fenced.clone()));
    }
    let before_fence = fenced.load(Ordering::SeqCst);
    FINISHED.store(492, Ordering::SeqCst);
    bury(492);
    let overflow = Arc::new(AtomicUsize::new(0));
    reap_now(0, vec![CountDrop(overflow.clone())]);
    let stats = reaper_stats();
    let inline = (
        burst.load(Ordering::SeqCst),
        fenced.load(Ordering::SeqCst),
        overflow.load(Ordering::SeqCst),
    );
    release.wait();
    wait_for_reaper_drained();

    assert_eq!(before_fence, 0);
    assert_eq!(inline, (0, 1, 1));
    assert_eq!(stats.queued_entries, 64);
    assert_eq!(stats.accounted_bytes, MIN_ENTRY_BYTES + 63 * UNKNOWN_ENTRY_BYTES);
    assert_eq!(burst.load(Ordering::SeqCst), 32);
    assert_eq!(fenced.load(Ordering::SeqCst), 32);
    assert_eq!(reaper_stats().accounted_bytes, 0);
}

#[test]
fn reaper_zero_byte_batches_enforce_entry_and_byte_bounds() {
    let _state = StateGuard::enter(500, 500);
    wait_for_reaper_drained();
    reset_reaper_peaks_for_test();

    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    STARTED.store(501, Ordering::SeqCst);
    retire_release(
        1,
        GateDrop {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        },
    );
    FINISHED.store(501, Ordering::SeqCst);
    bury(501);
    entered.wait();

    let stats_gate = reaper_stats();
    assert_eq!(stats_gate.queued_entries, 1);
    assert_eq!(stats_gate.accounted_bytes, MIN_ENTRY_BYTES);

    // 1. Large batch of individually sized wrappers: only
    //    `REAPER_ENTRY_BUDGET - 1` entries offload; overflow drops inline immediately.
    const BATCH: usize = REAPER_ENTRY_BUDGET + 905;
    let dropped = Arc::new(AtomicUsize::new(0));
    STARTED.store(503, Ordering::SeqCst);
    for _ in 0..BATCH {
        retire_release(1, CountDrop(Arc::clone(&dropped)));
    }
    FINISHED.store(503, Ordering::SeqCst);
    bury(503);

    let stats_full = reaper_stats();
    assert_eq!(stats_full.queued_entries, REAPER_ENTRY_BUDGET);
    assert_eq!(
        stats_full.accounted_bytes,
        REAPER_ENTRY_BUDGET * MIN_ENTRY_BYTES
    );
    assert!(stats_full.accounted_bytes <= REAPER_BYTE_BUDGET);
    assert_eq!(dropped.load(Ordering::SeqCst), BATCH - (REAPER_ENTRY_BUDGET - 1));

    // 2. Single large zero-byte `Vec` via `retire_release_many` exceeding `REAPER_ENTRY_BUDGET`
    //    must also drop inline immediately without sneaking past the entry cap.
    let vec_dropped = Arc::new(AtomicUsize::new(0));
    let big_vec: Vec<CountDrop> = (0..REAPER_ENTRY_BUDGET + 100)
        .map(|_| CountDrop(Arc::clone(&vec_dropped)))
        .collect();
    STARTED.store(504, Ordering::SeqCst);
    retire_release_many(big_vec.len(), 0, big_vec);
    FINISHED.store(504, Ordering::SeqCst);
    bury(504);

    assert_eq!(vec_dropped.load(Ordering::SeqCst), REAPER_ENTRY_BUDGET + 100);
    let stats_after_vec = reaper_stats();
    assert_eq!(stats_after_vec.queued_entries, REAPER_ENTRY_BUDGET);
    assert_eq!(
        stats_after_vec.accounted_bytes,
        REAPER_ENTRY_BUDGET * MIN_ENTRY_BYTES
    );

    release.wait();
    wait_for_reaper_drained();
    assert_eq!(dropped.load(Ordering::SeqCst), BATCH);

    // 3. Byte-budget bound: 24 MiB chunks stop at 64 MiB even when entry count is tiny.
    let entered2 = Arc::new(Barrier::new(2));
    let release2 = Arc::new(Barrier::new(2));
    STARTED.store(505, Ordering::SeqCst);
    retire_release(
        1,
        GateDrop {
            entered: Arc::clone(&entered2),
            release: Arc::clone(&release2),
        },
    );
    FINISHED.store(505, Ordering::SeqCst);
    bury(505);
    entered2.wait();

    let big_dropped = Arc::new(AtomicUsize::new(0));
    STARTED.store(506, Ordering::SeqCst);
    for _ in 0..3 {
        retire_release(24 * 1024 * 1024, CountDrop(Arc::clone(&big_dropped)));
    }
    FINISHED.store(506, Ordering::SeqCst);
    bury(506);

    let stats_bytes = reaper_stats();
    assert_eq!(stats_bytes.queued_entries, 3);
    assert_eq!(stats_bytes.accounted_bytes, 48 * 1024 * 1024 + MIN_ENTRY_BYTES);
    assert!(stats_bytes.accounted_bytes <= REAPER_BYTE_BUDGET);
    assert_eq!(big_dropped.load(Ordering::SeqCst), 1);

    release2.wait();
    wait_for_reaper_drained();
    assert_eq!(big_dropped.load(Ordering::SeqCst), 3);
}

#[test]
fn reaper_tracks_peak_entries_bytes_and_oldest_age() {
    let _state = StateGuard::enter(520, 520);
    wait_for_reaper_drained();
    reset_reaper_peaks_for_test();

    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    STARTED.store(521, Ordering::SeqCst);
    retire_release(
        1,
        GateDrop {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        },
    );
    FINISHED.store(521, Ordering::SeqCst);
    bury(521);
    entered.wait();

    // Sleep briefly while the gate batch sits in `larp-reaper`, then enqueue another batch.
    std::thread::sleep(Duration::from_millis(25));
    let dropped = Arc::new(AtomicUsize::new(0));
    STARTED.store(522, Ordering::SeqCst);
    for _ in 0..4 {
        retire_release(2 * 1024 * 1024, CountDrop(Arc::clone(&dropped)));
    }
    retire_release(1, CountDrop(Arc::clone(&dropped)));
    FINISHED.store(522, Ordering::SeqCst);
    bury(522);

    let mid = reaper_stats();
    assert_eq!(mid.queued_entries, 6);
    assert_eq!(mid.accounted_bytes, 8 * 1024 * 1024 + 2 * MIN_ENTRY_BYTES);
    assert_eq!(mid.peak_entries, 6);
    assert_eq!(mid.peak_bytes, 8 * 1024 * 1024 + 2 * MIN_ENTRY_BYTES);
    assert!(mid.oldest_age_ms >= 20, "expected oldest_age_ms >= 20, got {}", mid.oldest_age_ms);
    assert!(mid.peak_oldest_age_ms >= mid.oldest_age_ms);

    release.wait();
    wait_for_reaper_drained();
    assert_eq!(dropped.load(Ordering::SeqCst), 5);

    let after = reaper_stats();
    assert_eq!(after.queued_entries, 0);
    assert_eq!(after.accounted_bytes, 0);
    assert_eq!(after.oldest_age_ms, 0);
    assert_eq!(after.peak_entries, 6);
    assert_eq!(after.peak_bytes, 8 * 1024 * 1024 + 2 * MIN_ENTRY_BYTES);
    assert!(after.peak_oldest_age_ms >= 20);
}

#[test]
fn reaper_channel_full_and_disconnected_rollback_bytes_and_entries() {
    let _state = StateGuard::enter(540, 540);
    wait_for_reaper_drained();
    reset_reaper_peaks_for_test();

    let dummy_batch = || ReaperBatch {
        seq: 0,
        entries: 0,
        bytes: 0,
        enqueued_at: Instant::now(),
        items: Vec::new(),
    };

    // 1. Whole-batch fast path hitting `TrySendError::Full`.
    let (full_tx, _full_rx) = std::sync::mpsc::sync_channel::<ReaperBatch>(1);
    full_tx.try_send(dummy_batch()).unwrap();

    let dropped_full = Arc::new(AtomicUsize::new(0));
    let batch_full: Vec<ReleaseEntry> = (0..4)
        .map(|i| ReleaseEntry {
            at: 540,
            entries: 1,
            bytes: if i == 0 { 1 } else { 1024 * 1024 },
            object: Box::new([CountDrop(Arc::clone(&dropped_full))]),
        })
        .collect();
    let recycled = bury_release_with(&full_tx, batch_full);
    assert!(recycled.is_empty());
    assert_eq!(dropped_full.load(Ordering::SeqCst), 4);
    assert_eq!(REAPER_ENTRIES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_BYTES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_PEAK_ENTRIES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_PEAK_BYTES.load(Ordering::SeqCst), 0);
    assert!(REAPER_PENDING_TIMESTAMPS.lock().unwrap().is_empty());

    // 2. Partial-admission path hitting `TrySendError::Full`.
    let dropped_partial = Arc::new(AtomicUsize::new(0));
    let batch_partial: Vec<ReleaseEntry> = (0..REAPER_ENTRY_BUDGET + 5)
        .map(|_| ReleaseEntry {
            at: 540,
            entries: 1,
            bytes: 1,
            object: Box::new([CountDrop(Arc::clone(&dropped_partial))]),
        })
        .collect();
    let _ = bury_release_with(&full_tx, batch_partial);
    assert_eq!(dropped_partial.load(Ordering::SeqCst), REAPER_ENTRY_BUDGET + 5);
    assert_eq!(REAPER_ENTRIES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_BYTES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_PEAK_ENTRIES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_PEAK_BYTES.load(Ordering::SeqCst), 0);
    assert!(REAPER_PENDING_TIMESTAMPS.lock().unwrap().is_empty());

    // 3. `TrySendError::Disconnected`.
    let (disc_tx, disc_rx) = std::sync::mpsc::sync_channel::<ReaperBatch>(1);
    drop(disc_rx);
    let dropped_disc = Arc::new(AtomicUsize::new(0));
    let batch_disc: Vec<ReleaseEntry> = (0..3)
        .map(|_| ReleaseEntry {
            at: 540,
            entries: 2,
            bytes: 512 * 1024,
            object: Box::new([CountDrop(Arc::clone(&dropped_disc))]),
        })
        .collect();
    let _ = bury_release_with(&disc_tx, batch_disc);
    assert_eq!(dropped_disc.load(Ordering::SeqCst), 3);
    assert_eq!(REAPER_ENTRIES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_BYTES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_PEAK_ENTRIES.load(Ordering::SeqCst), 0);
    assert_eq!(REAPER_PEAK_BYTES.load(Ordering::SeqCst), 0);
    assert!(REAPER_PENDING_TIMESTAMPS.lock().unwrap().is_empty());
}

#[test]
fn grouped_submit_guard_pins_retirements_until_last_group_finishes() {
    let _state = StateGuard::enter(400, 400);
    let mut active = enter_submit_guard();
    assert_eq!(registering_count(), 1);
    assert!(try_enter_idle_retire_gate().is_none());

    // Group 0 advances STARTED without completing the ActiveGuard token.
    assert_eq!(active.advance_started_keep(), 401);
    assert_eq!(registering_count(), 1);
    assert!(try_enter_idle_retire_gate().is_none());

    // Concurrent retirement during Group 0 -> Group 1 must stay pinned
    // until the FINAL group finishes, even if Group 0 lands early!
    let during_g0 = Arc::new(AtomicBool::new(false));
    let during_g0_rel = Arc::new(AtomicBool::new(false));
    retire(FlagOnDrop(Arc::clone(&during_g0)));
    retire_release(1024, FlagOnDrop(Arc::clone(&during_g0_rel)));
    assert!(!during_g0.load(Ordering::SeqCst));
    assert!(!during_g0_rel.load(Ordering::SeqCst));

    // Simulate Group 0 finishing on the GPU before Group 1/2 are submitted.
    FINISHED.store(401, Ordering::SeqCst);
    bury(401);
    assert!(
        !during_g0.load(Ordering::SeqCst),
        "object retired during split group must not drop when group 0 lands"
    );
    assert!(!during_g0_rel.load(Ordering::SeqCst));

    // Group 1 advances STARTED, still keeping the guard active.
    assert_eq!(active.advance_started_keep(), 402);
    assert_eq!(registering_count(), 1);

    let during_g1 = Arc::new(AtomicBool::new(false));
    retire(FlagOnDrop(Arc::clone(&during_g1)));
    FINISHED.store(402, Ordering::SeqCst);
    bury(402);
    assert!(!during_g0.load(Ordering::SeqCst));
    assert!(!during_g1.load(Ordering::SeqCst));

    // Final group (Group 2) consumes ActiveGuard, stamps everything with 403.
    assert_eq!(active.advance_started(), 403);
    assert_eq!(registering_count(), 0);
    assert!(!during_g0.load(Ordering::SeqCst));
    assert!(!during_g0_rel.load(Ordering::SeqCst));
    assert!(!during_g1.load(Ordering::SeqCst));

    // Burying up to 402 still holds all items stamped at 403.
    bury(402);
    assert!(!during_g0.load(Ordering::SeqCst));
    assert!(!during_g1.load(Ordering::SeqCst));

    // Only once the final group (403) lands are the retired objects freed.
    // (`retire_release` may drop asynchronously on `larp-reaper`.)
    FINISHED.store(403, Ordering::SeqCst);
    bury(403);
    assert!(during_g0.load(Ordering::SeqCst));
    assert!(during_g1.load(Ordering::SeqCst));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !during_g0_rel.load(Ordering::SeqCst) {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for larp-reaper to drop release-only item"
        );
        std::thread::yield_now();
    }
    assert_eq!(retired_waiting(), 0);
}

#[test]
fn grouped_submit_guard_drop_after_partial_groups_does_not_strand() {
    let _state = StateGuard::enter(500, 500);
    let dropped = Arc::new(AtomicBool::new(false));
    {
        let mut active = enter_submit_guard();
        assert_eq!(active.advance_started_keep(), 501);
        retire(FlagOnDrop(Arc::clone(&dropped)));
        // Drop without calling `advance_started` (e.g. empty final group or unwind).
    }
    assert_eq!(registering_count(), 0);
    assert!(!dropped.load(Ordering::SeqCst));
    FINISHED.store(501, Ordering::SeqCst);
    bury(501);
    assert!(dropped.load(Ordering::SeqCst));
    assert_eq!(retired_waiting(), 0);
}
