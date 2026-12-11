//! The submit path's zones in the profiler (builds that are its client,
//! `larp_tracy::ON`; nothing otherwise): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use larp_tracy::Zone;

/// A place or stage that has a zone.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    TextureSend,
    SmallSend,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
}

fn of(place: Place) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::SmallSend => at!("submit: small_send"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::FrameWait => at!("frame event wait"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes.
#[must_use]
pub(crate) struct Opened {
    zone: Option<Zone>,
    outer: Option<Zone>,
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None };
    }
    let zone = of(place);
    let outer = STAGE.with(|s| s.take());
    Opened { zone: Some(zone), outer }
}

/// `Host::submit` until the guard goes: its first stage is the lock.
pub(crate) fn submission() -> Opened {
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None };
    }
    let zone = larp_tracy::zone!("submission");
    let outer = STAGE.with(|s| s.replace(Some(of(Place::Lock))));
    Opened { zone: Some(zone), outer }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if !larp_tracy::ON {
            return;
        }
        // Its last stage, then itself, then the stage it interrupted
        // goes on: zones end in the order they began.
        drop(STAGE.with(|s| s.take()));
        drop(self.zone.take());
        let outer = self.outer.take();
        STAGE.with(|s| *s.borrow_mut() = outer);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    if !larp_tracy::ON {
        return;
    }
    drop(STAGE.with(|s| s.take()));
    let next = of(place);
    STAGE.with(|s| *s.borrow_mut() = Some(next));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    f()
}

/// Parts of the `texture_send` stage timed with `LARP_CARD_TIMES`
/// ([`texture_part`]): the mip handles' copies, the texture events' drain,
/// the slots made again that were due, the slots of released textures
/// made null.
pub(crate) const TEXTURE_MIPS: usize = 0;
pub(crate) const TEXTURE_DRAIN: usize = 1;
pub(crate) const TEXTURE_DUE: usize = 2;
pub(crate) const TEXTURE_LINGERED: usize = 3;
/// Of the mip handles' part: the store's look at the card's memory
/// (`crate::mips::submission`).
pub(crate) const TEXTURE_LOOK: usize = 4;
/// Of the mip handles' part: the graphics queue's sends ahead of their list;
/// recording their list (with the host textures made for it); the lists'
/// textures and ops let go; the slots showing their handles made again.
pub(crate) const TEXTURE_MIPS_AHEAD: usize = 5;
pub(crate) const TEXTURE_MIPS_RECORD: usize = 6;
pub(crate) const TEXTURE_MIPS_DROP: usize = 7;
pub(crate) const TEXTURE_MIPS_REMAKE: usize = 8;
/// Of recording the mip handles' list: its close and `ExecuteCommandLists`.
pub(crate) const TEXTURE_MIPS_EXECUTE: usize = 9;
/// Of recording the mip handles' list: working out its commands (the
/// textures' states, and the host textures not made yet).
pub(crate) const TEXTURE_MIPS_PLAN: usize = 10;
const TEXTURE_PARTS: usize = 11;

/// The mip handles' copies recorded since the last line (`Host::mips_send`).
pub(crate) static MIPS_COPIES: AtomicU64 = AtomicU64::new(0);
/// Of them, the card copies of levels a change keeps.
pub(crate) static MIPS_CARD_COPIES: AtomicU64 = AtomicU64::new(0);
/// Of them, the copies the recorder had recorded ahead of the submission.
pub(crate) static MIPS_AHEAD_COPIES: AtomicU64 = AtomicU64::new(0);
/// The host textures the mip handles' list made, not made before it.
pub(crate) static MIPS_MADE: AtomicU64 = AtomicU64::new(0);
/// The texture events' drain: the host textures it made, not made before it,
/// and its copies.
pub(crate) static DRAIN_MADE: AtomicU64 = AtomicU64::new(0);
pub(crate) static DRAIN_COPIES: AtomicU64 = AtomicU64::new(0);
/// The drain's slots kept on released textures (lingering), and its slots
/// mirrored: each counted, and microseconds.
pub(crate) static DRAIN_LINGER: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
pub(crate) static DRAIN_MIRRORS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Microseconds the submission waited for the slots made aside
/// (`crate::host` `mirrors_made`).
pub(crate) static DRAIN_MIRRORS_WAITED: AtomicU64 = AtomicU64::new(0);

/// Microseconds in each part of `texture_send` since the last line.
static TEXTURE_US: [AtomicU64; TEXTURE_PARTS] = [const { AtomicU64::new(0) }; TEXTURE_PARTS];

/// With `LARP_CARD_TIMES`: part `part` of `texture_send` took the time
/// since `since`.
pub(crate) fn texture_part(part: usize, since: std::time::Instant) {
    if crate::cardzones::times() && part < TEXTURE_PARTS {
        TEXTURE_US[part].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// With `LARP_CARD_TIMES`, behind the card-times report: the parts of
/// `texture_send` per frame since the last report.
pub(crate) fn report(frames: f64) {
    if !crate::cardzones::times() {
        return;
    }
    let frames = frames.max(1.0);
    let t: [f64; TEXTURE_PARTS] =
        std::array::from_fn(|i| TEXTURE_US[i].swap(0, Ordering::Relaxed) as f64 / 1e3 / frames);
    tracing::info!(
        "texture_send by part (LARP_CARD_TIMES), ms per frame: the mip handles' copies {:.2} (of it the store's \
         look {:.2}; the sends ahead {:.2}, recording {:.2} (working out its commands {:.2} with {:.1} host \
         textures made, its close and execute {:.2}, {:.0} copies a frame, {:.0} of them card copies, {:.0} \
         recorded ahead), letting go {:.2}, slots made again {:.2}), the texture events' drain {:.2} ({:.1} host \
         textures made, {:.0} copies a frame; {:.0} slots kept on released textures, {:.2} ms; {:.0} slots \
         mirrored, {:.2} ms, aside, waited for {:.2} ms), slots made again that were due {:.2}, slots of released \
         textures made null {:.2}",
        t[TEXTURE_MIPS],
        t[TEXTURE_LOOK],
        t[TEXTURE_MIPS_AHEAD],
        t[TEXTURE_MIPS_RECORD],
        t[TEXTURE_MIPS_PLAN],
        MIPS_MADE.swap(0, Ordering::Relaxed) as f64 / frames,
        t[TEXTURE_MIPS_EXECUTE],
        MIPS_COPIES.swap(0, Ordering::Relaxed) as f64 / frames,
        MIPS_CARD_COPIES.swap(0, Ordering::Relaxed) as f64 / frames,
        MIPS_AHEAD_COPIES.swap(0, Ordering::Relaxed) as f64 / frames,
        t[TEXTURE_MIPS_DROP],
        t[TEXTURE_MIPS_REMAKE],
        t[TEXTURE_DRAIN],
        DRAIN_MADE.swap(0, Ordering::Relaxed) as f64 / frames,
        DRAIN_COPIES.swap(0, Ordering::Relaxed) as f64 / frames,
        DRAIN_LINGER[0].swap(0, Ordering::Relaxed) as f64 / frames,
        DRAIN_LINGER[1].swap(0, Ordering::Relaxed) as f64 / 1e3 / frames,
        DRAIN_MIRRORS[0].swap(0, Ordering::Relaxed) as f64 / frames,
        DRAIN_MIRRORS[1].swap(0, Ordering::Relaxed) as f64 / 1e3 / frames,
        DRAIN_MIRRORS_WAITED.swap(0, Ordering::Relaxed) as f64 / 1e3 / frames,
        t[TEXTURE_DUE],
        t[TEXTURE_LINGERED]
    );
}
