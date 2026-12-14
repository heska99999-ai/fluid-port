//! Clean-up of a finished module before it is written: the lowering emits
//! one instruction after another as the console code names them, and
//! nothing stands between it and the driver's compiler. Every pass here is
//! exact: the module computes the same values and has the same effects for
//! every input.
//!
//! - [`DEAD`]: instructions without an effect whose result nothing reads
//!   are left out (the lowering computes every dword of every register a
//!   console instruction writes; a guarded write reads the register's old
//!   value whether anything reads the new one or not).
//! - [`FOLD`]: integer arithmetic on constants is done here, and identities
//!   (`x + 0`, `x & -1`, a select between a value and itself, a cast there
//!   and back, a join of one value) give their operand. Float arithmetic is
//!   left alone: `x + 0.0` and `x * 1.0` are not `x` for every `x`.
//! - [`REUSE`]: an instruction without an effect whose operands are those
//!   of an earlier one that every path to it has run gives that one's
//!   result (a descriptor handle made again in each block, an index clamped
//!   again, a register read as a float again).
//! - [`FACTS`]: in the blocks only one side of a branch leads to, the
//!   branch's condition is that side's constant, and so is what the
//!   condition was made of (both terms of an `and` that held, the opposite
//!   comparison). The lowering branches on a lane's condition and then
//!   guards each instruction behind the branch with the same condition.
//! - [`LOADS`]: within a block, a read of the same place as an earlier read
//!   gives that one's result while no store, atomic, barrier or other call
//!   with an effect stands between them (another thread's unsynchronised
//!   store may fall between any two reads or before both: the title's code
//!   cannot tell which).
//! - [`FIXED`]: a read of a buffer the program cannot change gives the
//!   result of the same read in a block above it (one every path to it has
//!   run), as a value without an effect does: in a program that stores to
//!   no buffer, every buffer read; in any program, the reads of the host's
//!   own tables (the lists of view slots, the views' shifts and strides).
//!   The handles and bounds made from a slot so read are then one value
//!   for [`REUSE`]. A read whose first place is inside a branch or a loop
//!   stays there. Not by the view's kind alone: a program can hold a
//!   writable view of memory its read-only views lie in (one of the whole
//!   graphics heap, where its constants are).
//! - [`HOIST`] is not a pass of this module: after them, `bitcode::hoist`
//!   moves a grouped mesh program's common work out of its pass loop.
//! - [`LICM`]: an instruction of a natural loop whose operands are all
//!   computed before the loop is computed once, in a block run just before
//!   the loop's header (opt-in).
//! - [`HANDLE_HOIST`]: a `dx.op.createHandleFromHeap` of a uniform index, its
//!   `dx.op.annotateHandle`, and the pure instructions that cannot trap
//!   its index is made from move up to a block that dominates them (opt-in).
//!
//! Which passes run is `emit::shader_opt()` (`LARP_SHADER_OPT`), part of
//! the translation and so of the shader cache's key.

use std::collections::{BTreeMap, HashSet};
use std::hash::{Hash, Hasher};

mod guarded;
mod guarded_facts;

use super::{
    Attr, Bin, Cast, Const, Func, FxHashMap, FxHasher, Inst, MdDef, Module, Op, Term, Ty, TypeDef,
    V, for_each_operand, pred, successors,
};
use crate::emit::shader::{
    CONSTANTS_REACH, ROOT_CBV_SPACE, SLOT_MEMORY, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES,
};

/// Dead-code elimination.
pub const DEAD: u32 = 1;
/// Constants folded, identities removed.
pub const FOLD: u32 = 2;
/// One instruction for one value.
pub const REUSE: u32 = 4;
/// What a branch taken says about its condition.
pub const FACTS: u32 = 8;
/// One read for one place within a block, while nothing is stored.
pub const LOADS: u32 = 16;
/// One read for one place of a buffer the program cannot change, over the
/// blocks above it.
pub const FIXED: u32 = 64;
/// Loop-invariant instructions computed once, before their natural loop (opt-in).
pub const LICM: u32 = 256;
/// Uniform heap handles, and the pure instructions their index is made
/// from, made once in a block above the loops and branches that use them (opt-in).
pub const HANDLE_HOIST: u32 = 512;
/// Not a pass over the module: the lowering of a first-lane read in a
/// wave64 program run as two host waves skips the exchange that asks which
/// half has a lane where every lane is in EXEC (`lower.rs`,
/// `v_readfirstlane_b32`).
pub const FIRST: u32 = 32;
/// After the passes over the module, in a mesh program run in passes of a
/// smaller host group (`lower.rs`, `mesh_group_of`): the work every thread of
/// the group does alike moves out of the pass loop (`bitcode::hoist`; not in a
/// program that writes memory, and no wave operation whose result depends on
/// the lanes that run it).
pub const HOIST: u32 = 128;
/// The passes over the module (including opt-in [`LICM`] and [`HANDLE_HOIST`]).
pub const MODULE: u32 = DEAD | FOLD | REUSE | FACTS | LOADS | FIXED | LICM | HANDLE_HOIST;
/// The passes enabled by default (everything except opt-in [`LICM`] and [`HANDLE_HOIST`]).
pub const DEFAULT: u32 = DEAD | FOLD | REUSE | FACTS | LOADS | FIXED | FIRST | HOIST;
/// Every recognized pass bit, including opt-in [`LICM`] and [`HANDLE_HOIST`].
pub const ALL: u32 = MODULE | FIRST | HOIST;

fn env_switch_default_on(name: &str) -> bool {
    !std::env::var(name).is_ok_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    })
}

/// `LARP_AUTO_OPT_PROFILE` (default on; `0`, `off`, `false`, `no` turns it off):
/// selects per-shader optimization profiles (`by_hash::PROFILES` and liveness-gated
/// `LICM`/`HANDLE_HOIST`/`WideLoads`/`SinkRemat`) for real title programs (`hash != 0`).
pub(crate) fn auto_opt_profile() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_switch_default_on("LARP_AUTO_OPT_PROFILE"))
}

/// `LARP_ABI_WIDE_LOADS` (default on; `0`, `off`, `false`, `no` turns it off):
/// widens contiguous raw-buffer SRV loads across writes that cannot change a buffer
/// (texture/output stores, local stores) and across up to two unread dwords (8-byte hole).
pub(crate) fn abi_wide_loads() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_switch_default_on("LARP_ABI_WIDE_LOADS"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CseScope {
    AllCrossBlock,
    NoFixedCrossBlock,
    LocalPressureOps,
    AllBlockLocal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LicmMode {
    Full,
    CappedHeader12,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SinkRematMode {
    None,
    CrossBlockAndRemat,
    CrossBlockRematAndIntraBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OptConfig {
    cse: CseScope,
    handle_hoist: bool,
    licm: LicmMode,
    sink_remat: SinkRematMode,
    wide_loads: bool,
    wide_shifted_loads: bool,
}

impl OptConfig {
    fn from_passes(passes: u32) -> Self {
        Self {
            cse: CseScope::AllCrossBlock,
            handle_hoist: passes & HANDLE_HOIST != 0,
            licm: if passes & LICM != 0 {
                LicmMode::Full
            } else {
                LicmMode::None
            },
            sink_remat: SinkRematMode::None,
            wide_loads: false,
            wide_shifted_loads: false,
        }
    }
}

/// [`Module::heap_index_kinds`]: the index of a heap handle that is not marked non-uniform.
const UNIFORM_INDEX: u8 = 1;
/// [`Module::heap_index_kinds`]: the index of a heap handle marked non-uniform.
const NON_UNIFORM_INDEX: u8 = 2;

/// What the instructions a module writes use, of the features a shader
/// declares by flag (the validator's "flags must match usage").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    /// A wave or quad operation.
    pub wave_ops: bool,
    /// A 64-bit integer, as a result or an operand.
    pub int64: bool,
    /// A native 16-bit value (`half` or `i16`), as a result or an operand.
    pub native_low_precision: bool,
    /// A typed load of several components from a UAV.
    pub typed_uav_loads: bool,
    /// A handle from the view heap.
    pub heap_views: bool,
    /// A handle from the sampler heap.
    pub heap_samplers: bool,
    /// A 64-bit atomic.
    pub atomic64: bool,
}

const EMPTY_SLOT: u32 = u32::MAX;

/// Per-instruction budget multiplier for intra-block backward walks in
/// [`Module::elide_masked_selects`]. Ties total work within any basic block
/// linearly to `blk.body.len()` so pathological interleaved predicate chains
/// (`c0..c(N-1), c0..c(N-1)`) cannot cause `O(N^2)` work.
const ELIDE_SELECT_WALK_BUDGET_PER_INST: usize = 32;
/// Minimum per-block walk budget so small blocks with a handful of selects are
/// never throttled.
const ELIDE_SELECT_MIN_BLOCK_BUDGET: usize = 64;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ElideSelectStats {
    changed: bool,
    walk_steps: usize,
    resolve_steps: usize,
    budget_exhausted_blocks: usize,
}

/// Result of looking up (and inserting on miss) an instruction in [`InstSet`].
#[derive(Debug)]
enum Lookup {
    /// Identical earlier instruction already present in the set.
    Hit(V),
    /// Newly inserted with this hash (pass `(hash, inst_idx)` to [`InstSet::remove`]).
    Inserted(u64),
    /// Instruction kind is not value-numbered (Phi, Store, AtomicRmw, CmpXchg).
    Unkeyable,
}

/// Open-addressed hash set of instruction indices (`u32`) keyed by structural
/// value-numbering equality over `insts` and `types`, with backward-shift
/// deletion (zero tombstones, zero `Key`/`Vec<V>` heap allocations).
#[derive(Default)]
struct InstSet {
    slots: Vec<(u64, u32)>,
    len: usize,
}

#[inline]
fn inst_key_hash(insts: &[Inst], types: &[TypeDef], i: u32) -> Option<u64> {
    let inst = &insts[i as usize];
    let mut h = FxHasher::default();
    match &inst.op {
        Op::Bin(op, a, b) => {
            // Integer sums, products and bit operations whichever way round;
            // float ones as written (which NaN an operation of two NaNs gives
            // is the hardware's choice by operand).
            let commutes = matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                && matches!(types[inst.ty.0 as usize], TypeDef::Int(_));
            let (a, b) = if commutes && b < a { (*b, *a) } else { (*a, *b) };
            h.add(0);
            h.add(u64::from(*op as u8));
            a.hash(&mut h);
            b.hash(&mut h);
        }
        Op::Cast(op, v) => {
            h.add(1);
            h.add(u64::from(*op as u8));
            h.add(u64::from(inst.ty.0));
            v.hash(&mut h);
        }
        Op::Cmp(p, a, b) => {
            let (p, a, b) = canonical_cmp(*p, *a, *b);
            h.add(2);
            h.add(u64::from(p));
            a.hash(&mut h);
            b.hash(&mut h);
        }
        Op::Select(c, t, f) => {
            h.add(3);
            c.hash(&mut h);
            t.hash(&mut h);
            f.hash(&mut h);
        }
        Op::Extract(a, n) => {
            h.add(4);
            a.hash(&mut h);
            h.add(u64::from(*n));
        }
        Op::Call(f, args) => {
            h.add(5);
            h.add(u64::from(*f));
            h.add(args.len() as u64);
            for a in args {
                a.hash(&mut h);
            }
        }
        Op::Gep(ty, p, idx) => {
            h.add(6);
            h.add(u64::from(ty.0));
            p.hash(&mut h);
            h.add(idx.len() as u64);
            for x in idx {
                x.hash(&mut h);
            }
        }
        Op::Load(p) => {
            h.add(7);
            p.hash(&mut h);
        }
        _ => return None,
    }
    Some(h.finish())
}

#[inline]
fn inst_key_eq(insts: &[Inst], types: &[TypeDef], a_idx: u32, b_idx: u32) -> bool {
    let ia = &insts[a_idx as usize];
    let ib = &insts[b_idx as usize];
    match (&ia.op, &ib.op) {
        (Op::Bin(op1, x1, y1), Op::Bin(op2, x2, y2)) => {
            if op1 != op2 {
                return false;
            }
            let c1 = matches!(op1, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                && matches!(types[ia.ty.0 as usize], TypeDef::Int(_));
            let c2 = matches!(op2, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                && matches!(types[ib.ty.0 as usize], TypeDef::Int(_));
            let (x1, y1) = if c1 && y1 < x1 { (*y1, *x1) } else { (*x1, *y1) };
            let (x2, y2) = if c2 && y2 < x2 { (*y2, *x2) } else { (*x2, *y2) };
            x1 == x2 && y1 == y2
        }
        (Op::Cast(op1, v1), Op::Cast(op2, v2)) => op1 == op2 && ia.ty == ib.ty && v1 == v2,
        (Op::Cmp(p1, x1, y1), Op::Cmp(p2, x2, y2)) => {
            canonical_cmp(*p1, *x1, *y1) == canonical_cmp(*p2, *x2, *y2)
        }
        (Op::Select(c1, t1, f1), Op::Select(c2, t2, f2)) => c1 == c2 && t1 == t2 && f1 == f2,
        (Op::Extract(x1, n1), Op::Extract(x2, n2)) => x1 == x2 && n1 == n2,
        (Op::Call(f1, args1), Op::Call(f2, args2)) => f1 == f2 && args1 == args2,
        (Op::Gep(ty1, p1, idx1), Op::Gep(ty2, p2, idx2)) => {
            ty1 == ty2 && p1 == p2 && idx1 == idx2
        }
        (Op::Load(p1), Op::Load(p2)) => p1 == p2,
        _ => false,
    }
}

impl InstSet {
    fn grow(&mut self) {
        let new_cap = (self.slots.len() * 2).max(16);
        let mask = new_cap - 1;
        let mut next = vec![(0u64, EMPTY_SLOT); new_cap];
        for &(h, cur) in &self.slots {
            if cur == EMPTY_SLOT {
                continue;
            }
            let mut idx = (h as usize) & mask;
            while next[idx].1 != EMPTY_SLOT {
                idx = (idx + 1) & mask;
            }
            next[idx] = (h, cur);
        }
        self.slots = next;
    }

    fn get_or_insert(&mut self, insts: &[Inst], types: &[TypeDef], i: u32) -> Lookup {
        let Some(hash) = inst_key_hash(insts, types, i) else {
            return Lookup::Unkeyable;
        };
        if !self.slots.is_empty() {
            let mask = self.slots.len() - 1;
            let mut idx = (hash as usize) & mask;
            loop {
                let (h, cur) = self.slots[idx];
                if cur == EMPTY_SLOT {
                    if (self.len + 1) * 10 < self.slots.len() * 7 {
                        self.slots[idx] = (hash, i);
                        self.len += 1;
                        return Lookup::Inserted(hash);
                    }
                    break;
                }
                if h == hash && inst_key_eq(insts, types, cur, i) {
                    return Lookup::Hit(V::Inst(cur));
                }
                idx = (idx + 1) & mask;
            }
        }
        self.grow();
        let mask = self.slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        while self.slots[idx].1 != EMPTY_SLOT {
            idx = (idx + 1) & mask;
        }
        self.slots[idx] = (hash, i);
        self.len += 1;
        Lookup::Inserted(hash)
    }

    fn remove(&mut self, hash: u64, i: u32) {
        if self.slots.is_empty() {
            return;
        }
        let mask = self.slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            let cur = self.slots[idx].1;
            debug_assert_ne!(cur, EMPTY_SLOT, "InstSet::remove of absent entry");
            if cur == EMPTY_SLOT {
                return;
            }
            if cur == i {
                break;
            }
            idx = (idx + 1) & mask;
        }
        let mut hole = idx;
        let mut next = (hole + 1) & mask;
        loop {
            let (h, cur) = self.slots[next];
            if cur == EMPTY_SLOT {
                break;
            }
            let ideal = (h as usize) & mask;
            let dist_hole = hole.wrapping_sub(ideal) & mask;
            let dist_next = next.wrapping_sub(ideal) & mask;
            if dist_hole < dist_next {
                self.slots[hole] = (h, cur);
                hole = next;
            }
            next = (next + 1) & mask;
        }
        self.slots[hole] = (0, EMPTY_SLOT);
        self.len -= 1;
    }

    #[inline]
    fn clear(&mut self) {
        if self.len > 0 {
            self.slots.fill((0, EMPTY_SLOT));
            self.len = 0;
        }
    }
}

/// Precomputed per-function flags for [`Module::merge`]'s [`FIXED`] pass so
/// instruction loops compare integer IDs instead of matching `dx.op.` strings.
struct FixedFuncs {
    buf_load: Vec<bool>,
    annotate: Option<u32>,
    binding: Option<u32>,
}

/// Precomputed per-function category for [`Module::usage`].
#[derive(Clone, Copy)]
enum UsageCall {
    Other,
    Wave,
    Heap,
    Atomic64,
    TypedLoad,
}

/// The blocks reached from the entry, each after the blocks that dominate
/// it, and each block's children in the dominator tree.
struct Tree {
    order: Vec<usize>,
    children: Vec<Vec<usize>>,
    /// Per block: the reached blocks that branch to it, once per edge.
    preds: Vec<Vec<usize>>,
    /// Immediate dominator per block (`usize::MAX` if unreachable).
    idom: Vec<usize>,
    /// Depth in the dominator tree (`0` at entry).
    depth: Vec<usize>,
}

impl Tree {
    fn common(&self, mut a: usize, mut b: usize) -> usize {
        while a != b {
            if self.depth[a] >= self.depth[b] {
                a = self.idom[a];
            } else {
                b = self.idom[b];
            }
        }
        a
    }
}

pub(super) fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
    if a == usize::MAX || b == usize::MAX {
        return false;
    }
    loop {
        if b == a {
            return true;
        }
        if b == 0 {
            return false;
        }
        let d = *idom.get(b).unwrap_or(&usize::MAX);
        if d == b || d == usize::MAX {
            return false;
        }
        b = d;
    }
}

/// [`HANDLE_HOIST`]: the shape of a handle and of the instructions its index is
/// made from, so that copies in different blocks compare equal. A value
/// [`Module::hoistable_index`] does not look through stays itself
/// ([`HandleSig::Inst`]).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum HandleSig {
    Global(u32),
    Func(u32),
    Int(u32, u64),
    Const(u32),
    Inst(u32),
    Bin(u8, Ty, Box<HandleSig>, Box<HandleSig>),
    Cast(u8, Ty, Box<HandleSig>),
    Extract(Box<HandleSig>, u32),
    Call(u32, Vec<HandleSig>),
}

impl HandleSig {
    fn nodes(&self) -> usize {
        match self {
            Self::Bin(_, _, a, b) => 1 + a.nodes() + b.nodes(),
            Self::Cast(_, _, a) | Self::Extract(a, _) => 1 + a.nodes(),
            Self::Call(_, args) => 1 + args.iter().map(Self::nodes).sum::<usize>(),
            _ => 1,
        }
    }
}

/// Canonical `(pred, a, b)` for comparison equivalence: symmetric predicates
/// order operands `a <= b`, and greater-than predicates flip to less-than by
/// swapping `(a, b)`. Preserves IEEE-754 NaN semantics for every float
/// predicate (ordered stays ordered, unordered stays unordered).
fn canonical_cmp(p: u8, a: V, b: V) -> (u8, V, V) {
    match p {
        pred::EQ
        | pred::NE
        | pred::OEQ
        | pred::UEQ
        | pred::ONE
        | pred::UNE
        | pred::ORD
        | pred::UNO => {
            if b < a {
                (p, b, a)
            } else {
                (p, a, b)
            }
        }
        pred::IUGT => (pred::IULT, b, a),
        pred::IUGE => (pred::IULE, b, a),
        pred::SGT => (pred::SLT, b, a),
        pred::SGE => (pred::SLE, b, a),
        pred::OGT => (pred::OLT, b, a),
        pred::OGE => (pred::OLE, b, a),
        pred::UGT => (pred::ULT, b, a),
        pred::UGE => (pred::ULE, b, a),
        _ => (p, a, b),
    }
}

/// A natural loop: its header and the blocks that reach a back edge to it
/// without passing it.
struct NaturalLoop {
    header: usize,
    in_loop: Vec<bool>,
    size: usize,
}

/// [`LICM`]: the cheap instructions (neither calls nor loads) moved out of
/// one loop at most: each holds a register for the whole loop.
const LICM_CHEAP: usize = 32;

/// The comparison that holds exactly when `p` does not (floats 0-15,
/// integers 32-41).
fn opposite(p: u8) -> u8 {
    match p {
        0..=15 => 15 - p,
        pred::EQ => pred::NE,
        pred::NE => pred::EQ,
        pred::IUGT => pred::IULE,
        pred::IULE => pred::IUGT,
        pred::IUGE => pred::IULT,
        pred::IULT => pred::IUGE,
        pred::SGT => pred::SLE,
        pred::SLE => pred::SGT,
        pred::SGE => pred::SLT,
        pred::SLT => pred::SGE,
        _ => {
            debug_assert!(false, "unexpected icmp predicate {p}");
            pred::SGE
        }
    }
}

/// What holds in the block being walked: values that are a known bit there
/// (direct-indexed by instruction ID: `0 = unknown, 1 = false, 2 = true`), and
/// comparisons (by their operands) with a known outcome, backed by flat undo
/// stacks to avoid per-block heap allocations during the dominator-tree walk.
struct Facts {
    bits: Vec<u8>,
    bits_undo: Vec<u32>,
    compares: FxHashMap<(u8, V, V), bool>,
    compares_undo: Vec<(u8, V, V)>,
}

impl Facts {
    fn new(num_insts: usize) -> Self {
        Self {
            bits: vec![0; num_insts],
            bits_undo: Vec::new(),
            compares: FxHashMap::default(),
            compares_undo: Vec::new(),
        }
    }
}

fn mask(bits: u32) -> u64 {
    if bits >= 64 { !0 } else { (1 << bits) - 1 }
}

/// `x` of `bits` bits as a signed number.
fn signed(bits: u32, x: u64) -> i64 {
    if bits < 64 && x >> (bits - 1) & 1 != 0 {
        (x | !mask(bits)) as i64
    } else {
        x as i64
    }
}

/// What `v` stands for after the replacements so far.
fn resolve(repl: &[Option<V>], mut v: V) -> V {
    while let V::Inst(i) = v {
        match repl[i as usize] {
            Some(r) => v = r,
            None => break,
        }
    }
    v
}

/// Replaces every value `op` reads by `f` of it.
fn map_operands(op: &mut Op, mut f: impl FnMut(V) -> V) {
    match op {
        Op::Bin(_, a, b) | Op::Cmp(_, a, b) | Op::Store(a, b) | Op::AtomicRmw(_, a, b) => {
            *a = f(*a);
            *b = f(*b);
        }
        Op::Cast(_, v) | Op::Extract(v, _) | Op::Load(v) => *v = f(*v),
        Op::Select(a, b, c) | Op::CmpXchg(a, b, c) => {
            *a = f(*a);
            *b = f(*b);
            *c = f(*c);
        }
        Op::Call(_, args) => args.iter_mut().for_each(|a| *a = f(*a)),
        Op::Phi(inc) => inc.iter_mut().for_each(|x| x.0 = f(x.0)),
        Op::Gep(_, p, idx) => {
            *p = f(*p);
            idx.iter_mut().for_each(|i| *i = f(*i));
        }
    }
}

/// What a call does besides returning its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    /// Nothing, and the result depends on the arguments alone for the whole
    /// run of the shader (arithmetic, handles, inputs, constant buffers,
    /// resource sizes).
    Pure,
    /// Nothing, but the result depends on memory a store may change
    /// (buffer and texture reads).
    Reads,
    /// Nothing, but the result depends on which lanes run the instruction
    /// (wave and quad operations).
    Lanes,
    /// Stores, atomics, barriers, outputs, discards: always kept.
    Writes,
}

pub(super) fn effect(f: &Func) -> Effect {
    let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
    match f.attr {
        Some(Attr::ReadNone) => Effect::Pure,
        // A shader cannot write a constant buffer or resize a resource.
        Some(Attr::ReadOnly)
            if name.starts_with("cbufferLoadLegacy") || name.starts_with("getDimensions") =>
        {
            Effect::Pure
        }
        Some(Attr::ReadOnly) if name.starts_with("wave") => Effect::Lanes,
        Some(Attr::ReadOnly) => Effect::Reads,
        // Declared with the attribute of calls that have effects, and have
        // none: they read the other lanes' values.
        _ if name.starts_with("wave") || name.starts_with("quad") => Effect::Lanes,
        _ => Effect::Writes,
    }
}

/// [`LICM`]: whether a call with an effect may end the lane's run, so that
/// what follows it is not run on every entry into its loop: a discard, and
/// any call but a barrier, an output or a store to a resource.
fn may_end_lane(f: &Func) -> bool {
    let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
    !(name == "barrier"
        || name.starts_with("storeOutput")
        || name.starts_with("storeVertexOutput")
        || name.starts_with("storePrimitiveOutput")
        || matches!(name, "emitIndices" | "setMeshOutputCounts" | "emitStream" | "cutStream")
        || name.starts_with("bufferStore")
        || name.starts_with("rawBufferStore")
        || name.starts_with("textureStore")
        || name.starts_with("atomicBinOp")
        || name.starts_with("atomicCompareExchange"))
}

impl Module {
    /// Runs the clean-up passes named in `passes` ([`ALL`]: every one).
    pub(crate) fn optimise(&mut self, passes: u32) {
        let h = crate::emit::by_hash::current_hash();
        if h == 0 || !auto_opt_profile() {
            self.optimise_with_config(passes, OptConfig::from_passes(passes));
            return;
        }
        let profile = crate::emit::by_hash::current_opt_profile();
        let cfg = self.opt_config_for(passes, profile);
        self.optimise_with_config(passes, cfg);
    }

    fn optimise_with_config(&mut self, passes: u32, cfg: OptConfig) {
        let licm_enabled = cfg.licm != LicmMode::None;
        let run_loop = passes & (FOLD | REUSE | FACTS | LOADS | FIXED | HANDLE_HOIST | LICM) != 0
            || cfg.handle_hoist
            || licm_enabled
            || cfg.wide_loads;
        let effects = (run_loop || passes & DEAD != 0).then(|| self.effects());
        if run_loop {
            let effects = effects.as_deref().expect("effects computed");
            let merging = passes & (FOLD | REUSE | FACTS | LOADS | FIXED) != 0;
            let licm_cap = match cfg.licm {
                LicmMode::Full => LICM_CHEAP,
                LicmMode::CappedHeader12 => 12,
                LicmMode::None => 0,
            };
            // [`LICM`]: per loop header, the cheap instructions moved out of
            // it so far; `licm_loops` becomes `false` once no natural loop is
            // left unless `prune` removes an edge in a later round.
            let mut licm_loops = licm_enabled;
            let mut licm_cheap = FxHashMap::<usize, usize>::default();
            // Values merged in one round can make two joins the same in
            // the next (a loop's registers that only go round), a branch
            // that goes one way leaves blocks with one way in, and a value
            // moved out of a loop meets its copies before the loop.
            // Only prune and a new LICM preheader change CFG targets between rounds.
            let mut tree = None;
            for _ in 0..4 {
                // Handles first: the copies lifted to one block are one
                // value for this round's [`REUSE`].
                let mut changed = cfg.handle_hoist && self.hoist_handles();
                if merging {
                    changed |= self.merge_with(passes, cfg.cse, effects, &mut tree);
                }
                if passes & FOLD != 0 {
                    changed |= self.simplify_guarded_uses();
                    changed |= self.elide_masked_selects();
                    changed |= self.retype_float_phis();
                    let pruned = self.prune();
                    if pruned {
                        tree = None;
                        if licm_enabled {
                            licm_loops = true;
                        }
                    }
                    changed |= pruned;
                }
                if cfg.wide_loads {
                    if cfg.wide_shifted_loads {
                        changed |= self.reassociate_aligned_add_or();
                    }
                    changed |= self.coalesce_raw_loads(cfg.wide_shifted_loads);
                }
                if licm_loops {
                    let old_blocks = self.blocks.len();
                    match self.licm(effects, &mut licm_cheap, licm_cap) {
                        Some(moved) => {
                            if self.blocks.len() != old_blocks {
                                tree = None;
                            }
                            changed |= moved;
                        }
                        None => licm_loops = false,
                    }
                }
                if !changed {
                    break;
                }
            }
        }
        if passes & DEAD != 0 {
            self.drop_dead();
            if passes & (FOLD | REUSE) == (FOLD | REUSE) && !self.blocks.is_empty() {
                self.guard_material_work();
            }
            if passes & REUSE != 0
                && cfg.sink_remat != SinkRematMode::None
                && !self.blocks.is_empty()
            {
                self.sink_and_rematerialize(cfg.sink_remat);
                self.drop_dead();
            }
        }
    }

    fn op_of(&self, v: V) -> Option<&Op> {
        let V::Inst(i) = v else { return None };
        Some(&self.insts[i as usize].op)
    }

    fn call_args(&self, v: V, name: &str) -> Option<&[V]> {
        let V::Inst(i) = v else { return None };
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        (self.funcs[*f as usize].name == name).then_some(&args[..])
    }

    fn f32_value(&self, v: V) -> Option<f32> {
        let V::Const(c) = v else { return None };
        match self.consts[c as usize].1 {
            Const::Float(bits) => Some(f32::from_bits(bits)),
            _ => None,
        }
    }

    fn undef_value(&self, v: V) -> bool {
        matches!(v, V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef))
    }

    fn is_bound_handle(&self, id: u32) -> bool {
        let Op::Call(f, args) = &self.insts[id as usize].op else {
            return false;
        };
        match self.funcs[*f as usize].name.as_str() {
            "dx.op.createHandleFromBinding" => true,
            "dx.op.annotateHandle" => args
                .get(1)
                .is_some_and(|&h| self.call_args(h, "dx.op.createHandleFromBinding").is_some()),
            _ => false,
        }
    }

    fn singleton_binding(&self, handle: V) -> Option<(u64, u64, u64)> {
        let [_, bound, _] = self.call_args(handle, "dx.op.annotateHandle")? else {
            return None;
        };
        let [_, V::Const(bind), index, nonuniform] =
            self.call_args(*bound, "dx.op.createHandleFromBinding")?
        else {
            return None;
        };
        let Const::Aggregate(fields) = &self.consts[*bind as usize].1 else {
            return None;
        };
        let reg = |i: usize| self.int_k(V::Const(*fields.get(i)?)).map(|(_, k)| k);
        if fields.len() != 4
            || self.int_k(*nonuniform) != Some((1, 0))
            || reg(0)? != reg(1)?
            || self.int_k(*index)?.1 != reg(0)?
        {
            return None;
        }
        Some((reg(0)?, reg(2)?, reg(3)?))
    }

    fn host_table_slot(&self, handle: V) -> Option<u8> {
        let (reg, space, class) = self.singleton_binding(handle)?;
        let reg = u8::try_from(reg).ok()?;
        (matches!(reg, SLOT_TABLES | SLOT_SHIFTS | SLOT_MEMORY | SLOT_STRIDES)
            && space == u64::from(ROOT_CBV_SPACE)
            && class == 0)
            .then_some(reg)
    }

    fn host_table_dword(&self, mut v: V) -> Option<u8> {
        if let Some(&Op::Cast(Cast::Bitcast, bits)) = self.op_of(v) {
            v = bits;
        }
        let &Op::Extract(load, lane @ 0..=3) = self.op_of(v)? else {
            return None;
        };
        let [_, handle, _, unused, mask, _] = self
            .call_args(load, "dx.op.rawBufferLoad.f32")
            .or_else(|| self.call_args(load, "dx.op.rawBufferLoad.i32"))?
        else {
            return None;
        };
        if !self.undef_value(*unused) || self.int_k(*mask)?.1 & (1 << lane) == 0 {
            return None;
        }
        self.host_table_slot(*handle)
    }

    /// For a 32-bit raw-buffer SRV `dx.op.rawBufferLoad.{i32,f32}` (`ResourceProperties`
    /// kind `11`), returns `(func, args, source_handle)` from `annotateHandle`.
    fn raw_srv_load(&self, i: u32) -> Option<(u32, &[V], V)> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        if !matches!(
            self.funcs[*f as usize].name.as_str(),
            "dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32"
        ) {
            return None;
        }
        let V::Inst(handle) = *args.get(1)? else {
            return None;
        };
        let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
            return None;
        };
        if self.funcs[*annotate as usize].name != "dx.op.annotateHandle" {
            return None;
        }
        let V::Const(props) = *a.get(2)? else {
            return None;
        };
        let Const::Aggregate(words) = &self.consts[props as usize].1 else {
            return None;
        };
        // RawBuffer SRV (`11`), no UAV/coherent/ROV flags.
        let src = *a.get(1)?;
        (self.int_k(V::Const(*words.first()?)) == Some((32, 11)))
            .then_some((*f, args.as_slice(), src))
    }

    /// Host-populated read-only root SRV tables (`SLOT_TABLES`, `SLOT_SHIFTS`,
    /// `SLOT_MEMORY`, `SLOT_STRIDES`) in [`ROOT_CBV_SPACE`].
    fn is_host_table_read(&self, i: u32) -> bool {
        let Some((_, _, V::Inst(create))) = self.raw_srv_load(i) else {
            return false;
        };
        let Op::Call(f, args) = &self.insts[create as usize].op else {
            return false;
        };
        if self.funcs[*f as usize].name != "dx.op.createHandleFromBinding" {
            return false;
        }
        let Some(V::Const(bind)) = args.get(1) else {
            return false;
        };
        let Const::Aggregate(fields) = &self.consts[*bind as usize].1 else {
            return false;
        };
        let [lower, upper, space, kind] = fields.as_slice() else {
            return false;
        };
        let Some((32, slot)) = self.int_k(V::Const(*lower)) else {
            return false;
        };
        let Ok(slot_u8) = u8::try_from(slot) else {
            return false;
        };
        self.int_k(V::Const(*upper)) == Some((32, slot))
            && self.int_k(V::Const(*space)) == Some((32, u64::from(ROOT_CBV_SPACE)))
            && self.int_k(V::Const(*kind)) == Some((8, 0))
            && matches!(
                slot_u8,
                SLOT_TABLES | SLOT_SHIFTS | SLOT_MEMORY | SLOT_STRIDES
            )
    }

    fn is_const_cbuf_load(&self, i: u32) -> bool {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        self.funcs[*f as usize]
            .name
            .starts_with("dx.op.cbufferLoadLegacy.")
            && args.get(2).is_some_and(|&idx| self.int_k(idx).is_some())
    }

    fn is_pressure_local_op(&self, i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                if name == "dx.op.createHandleFromHeap" {
                    return true;
                }
                if name == "dx.op.annotateHandle" {
                    return args
                        .get(1)
                        .is_some_and(|&h| self.call_args(h, "dx.op.createHandleFromHeap").is_some());
                }
                self.is_host_table_read(i) || self.is_const_cbuf_load(i)
            }
            Op::Extract(V::Inst(src), _) => {
                self.is_host_table_read(*src) || self.is_const_cbuf_load(*src)
            }
            Op::Bin(
                Bin::Add | Bin::Sub | Bin::Or | Bin::And | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr,
                a,
                b,
            ) => self.int_k(*a).is_some() || self.int_k(*b).is_some(),
            _ => false,
        }
    }

    /// Whether write `i` can change what a buffer view reads.
    fn may_change_buffers(&self, i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Store(..) => false,
            Op::Call(f, _) => {
                let name = self.funcs[*f as usize].name.as_str();
                let name = name.strip_prefix("dx.op.").unwrap_or(name);
                let name = name.split('.').next().unwrap_or(name);
                !matches!(
                    name,
                    "textureStore"
                        | "textureStoreSample"
                        | "storeOutput"
                        | "storeVertexOutput"
                        | "storePrimitiveOutput"
                        | "emitIndices"
                        | "setMeshOutputCounts"
                        | "discard"
                )
            }
            _ => true,
        }
    }

    fn is_counted_scalar(&self, id: u32) -> bool {
        let ty = self.insts[id as usize].ty;
        match &self.types[ty.0 as usize] {
            TypeDef::Void => false,
            // Bound resource handles name root-signature slots and hold no thread VGPRs.
            TypeDef::Struct(Some(name), _) if name == "dx.types.Handle" => !self.is_bound_handle(id),
            TypeDef::Struct(..) => false,
            _ => true,
        }
    }

    fn is_sinkable_pure(&self, effects: &[Effect], id: u32) -> bool {
        if self.class(effects, id) != Effect::Pure {
            return false;
        }
        match &self.insts[id as usize].op {
            Op::Phi(..) | Op::Load(..) | Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => {
                false
            }
            Op::Extract(V::Inst(src), _) => {
                self.is_host_table_read(*src)
                    || matches!(
                        &self.insts[*src as usize].op,
                        Op::Call(f, _) if self.funcs[*f as usize].name.starts_with("dx.op.cbufferLoadLegacy.")
                    )
            }
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                if name.starts_with("dx.op.loadInput.") {
                    return false;
                }
                if name.starts_with("dx.op.unary.")
                    && args
                        .first()
                        .and_then(|&v| self.int_value(v))
                        .is_some_and(|code| matches!(code, 83..=86))
                {
                    return false;
                }
                true
            }
            _ => true,
        }
    }

    fn is_remat_zero_or_one_cycle(&self, effects: &[Effect], id: u32) -> bool {
        if !self.is_sinkable_pure(effects, id) {
            return false;
        }
        let inst = &self.insts[id as usize];
        match &inst.op {
            Op::Gep(..) => true,
            Op::Cast(
                Cast::Bitcast
                | Cast::Trunc
                | Cast::ZExt
                | Cast::SExt
                | Cast::FpToUi
                | Cast::FpToSi
                | Cast::UiToFp
                | Cast::SiToFp,
                _,
            ) => self.int_bits(inst.ty) != Some(1),
            Op::Bin(Bin::Sub, a, _)
                if matches!(self.types[inst.ty.0 as usize], TypeDef::Float)
                    && self.f32_value(*a) == Some(0.0) =>
            {
                true
            }
            Op::Bin(
                Bin::Add | Bin::Sub | Bin::Or | Bin::And | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr,
                a,
                b,
            ) if self.int_bits(inst.ty).is_some_and(|bits| bits > 1) => {
                self.int_k(*a).is_some() || self.int_k(*b).is_some()
            }
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                name == "dx.op.binary.i32"
                    && args.len() == 3
                    && args
                        .first()
                        .and_then(|&v| self.int_value(v))
                        .is_some_and(|op| matches!(op, 37..=40))
                    && (self.int_k(args[1]).is_some() || self.int_k(args[2]).is_some())
            }
            _ => false,
        }
    }

    fn is_remat_cheap(&self, effects: &[Effect], id: u32) -> bool {
        if self.is_remat_zero_or_one_cycle(effects, id) {
            return true;
        }
        if !self.is_sinkable_pure(effects, id) {
            return false;
        }
        let inst = &self.insts[id as usize];
        match &inst.op {
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, ..)
                if matches!(self.types[inst.ty.0 as usize], TypeDef::Float) =>
            {
                true
            }
            Op::Bin(
                Bin::Add | Bin::Sub | Bin::Or | Bin::And | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr,
                ..,
            ) if self.int_bits(inst.ty).is_some_and(|bits| bits > 1) => true,
            Op::Select(..) if self.int_bits(inst.ty) != Some(1) => true,
            _ => false,
        }
    }

    fn loop_depths(&self, tree: &Tree) -> Vec<u32> {
        let nb = self.blocks.len();
        let mut depth = vec![0u32; nb];
        let mut headers: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
        for &h in &tree.order {
            for &p in &tree.preds[h] {
                if dominates(&tree.idom, h, p) {
                    headers.entry(h).or_default().push(p);
                }
            }
        }
        let mut in_loop = vec![false; nb];
        let mut work = Vec::new();
        for (h, tails) in headers {
            in_loop.fill(false);
            in_loop[h] = true;
            work.clear();
            for t in tails {
                if !in_loop[t] {
                    in_loop[t] = true;
                    work.push(t);
                }
            }
            while let Some(b) = work.pop() {
                for &p in &tree.preds[b] {
                    if p < nb && !in_loop[p] {
                        in_loop[p] = true;
                        work.push(p);
                    }
                }
            }
            for b in 0..nb {
                if in_loop[b] {
                    depth[b] += 1;
                }
            }
        }
        depth
    }

    /// Computes exact cross-block `live_in`, `live_out`, per-block `peak_in_blk`,
    /// and overall peak simultaneously live scalar/handle SSA count.
    fn compute_liveness_info(
        &self,
        tree: &Tree,
    ) -> (Vec<u32>, usize, Vec<u64>, Vec<u64>, Vec<usize>, usize) {
        let nb = self.blocks.len();
        let ni = self.insts.len();
        let mut def_blk = vec![usize::MAX; ni];
        for &b in &tree.order {
            for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                if self.is_counted_scalar(id) {
                    def_blk[id as usize] = b;
                }
            }
        }
        let mut cross_idx = vec![u32::MAX; ni];
        let mut n_cross = 0u32;
        let mut mark_cross = |id: u32| {
            if def_blk[id as usize] != usize::MAX && cross_idx[id as usize] == u32::MAX {
                cross_idx[id as usize] = n_cross;
                n_cross += 1;
            }
        };
        for &b in &tree.order {
            for &p in &self.blocks[b].phis {
                mark_cross(p);
                if let Op::Phi(incoming) = &self.insts[p as usize].op {
                    for &(v, _) in incoming {
                        if let V::Inst(u) = v {
                            mark_cross(u);
                        }
                    }
                }
            }
            for &id in &self.blocks[b].body {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v
                        && def_blk[u as usize] != b
                    {
                        mark_cross(u);
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = self.blocks[b].term
                && def_blk[u as usize] != b
            {
                mark_cross(u);
            }
        }

        let words = (n_cross as usize).div_ceil(64);
        let mut blk_use = vec![0u64; nb * words];
        let mut blk_def = vec![0u64; nb * words];
        let mut blk_phi_def = vec![0u64; nb * words];
        let mut phi_edges: FxHashMap<(usize, usize), Vec<u32>> = FxHashMap::default();
        if words > 0 {
            for &b in &tree.order {
                let base = b * words;
                for &p in &self.blocks[b].phis {
                    let ci = cross_idx[p as usize];
                    if ci != u32::MAX {
                        blk_phi_def[base + (ci as usize) / 64] |= 1u64 << (ci & 63);
                    }
                    if let Op::Phi(incoming) = &self.insts[p as usize].op {
                        for &(v, from) in incoming {
                            if let V::Inst(u) = v {
                                let uci = cross_idx[u as usize];
                                if uci != u32::MAX {
                                    phi_edges.entry((from, b)).or_default().push(uci);
                                }
                            }
                        }
                    }
                }
                for &id in &self.blocks[b].body {
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            let uci = cross_idx[u as usize];
                            if uci != u32::MAX {
                                let w = (uci as usize) / 64;
                                let bit = 1u64 << (uci & 63);
                                if (blk_def[base + w] | blk_phi_def[base + w]) & bit == 0 {
                                    blk_use[base + w] |= bit;
                                }
                            }
                        }
                    });
                    let ci = cross_idx[id as usize];
                    if ci != u32::MAX {
                        blk_def[base + (ci as usize) / 64] |= 1u64 << (ci & 63);
                    }
                }
                if let Some(Term::CondBr(V::Inst(u), _, _)) = self.blocks[b].term {
                    let uci = cross_idx[u as usize];
                    if uci != u32::MAX {
                        let w = (uci as usize) / 64;
                        let bit = 1u64 << (uci & 63);
                        if (blk_def[base + w] | blk_phi_def[base + w]) & bit == 0 {
                            blk_use[base + w] |= bit;
                        }
                    }
                }
            }
        }

        let mut live_in = vec![0u64; nb * words];
        let mut live_out = vec![0u64; nb * words];
        if words > 0 {
            let mut new_out = vec![0u64; words];
            for _ in 0..16 {
                let mut changed = false;
                for &b in tree.order.iter().rev() {
                    new_out.fill(0);
                    let mut succ_buf = [0usize; 2];
                    let n_succ = match self.blocks[b].term {
                        Some(Term::Br(t)) => {
                            succ_buf[0] = t;
                            1
                        }
                        Some(Term::CondBr(_, t, f)) => {
                            succ_buf[0] = t;
                            succ_buf[1] = f;
                            if t == f { 1 } else { 2 }
                        }
                        _ => 0,
                    };
                    for &s in &succ_buf[..n_succ] {
                        let sb = s * words;
                        for w in 0..words {
                            new_out[w] |= live_in[sb + w] & !blk_phi_def[sb + w];
                        }
                        if let Some(edge_vals) = phi_edges.get(&(b, s)) {
                            for &uci in edge_vals {
                                new_out[(uci as usize) / 64] |= 1u64 << (uci & 63);
                            }
                        }
                    }
                    let bb = b * words;
                    for w in 0..words {
                        let o = new_out[w];
                        let i_val = blk_use[bb + w] | (o & !blk_def[bb + w]) | blk_phi_def[bb + w];
                        if o != live_out[bb + w] || i_val != live_in[bb + w] {
                            live_out[bb + w] = o;
                            live_in[bb + w] = i_val;
                            changed = true;
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
        }

        let effects = self.effects();
        let mut peak = 0usize;
        let mut peak_in_blk = vec![0usize; nb];
        let mut live_cross = vec![0u64; words];
        let mut live_local: HashSet<u32> = HashSet::new();
        for &b in &tree.order {
            let mut cross_cnt = 0usize;
            if words > 0 {
                let bb = b * words;
                for w in 0..words {
                    live_cross[w] = live_out[bb + w];
                    cross_cnt += live_cross[w].count_ones() as usize;
                }
            }
            live_local.clear();
            if let Some(Term::CondBr(V::Inst(u), _, _)) = self.blocks[b].term
                && def_blk[u as usize] != usize::MAX
            {
                let ci = cross_idx[u as usize];
                if ci != u32::MAX {
                    let w = (ci as usize) / 64;
                    let bit = 1u64 << (ci & 63);
                    if live_cross[w] & bit == 0 {
                        live_cross[w] |= bit;
                        cross_cnt += 1;
                    }
                } else {
                    live_local.insert(u);
                }
            }
            let mut b_peak = cross_cnt + live_local.len();
            for &id in self.blocks[b].body.iter().rev() {
                let mut was_live = false;
                if def_blk[id as usize] != usize::MAX {
                    let ci = cross_idx[id as usize];
                    if ci != u32::MAX {
                        let w = (ci as usize) / 64;
                        let bit = 1u64 << (ci & 63);
                        if live_cross[w] & bit != 0 {
                            live_cross[w] &= !bit;
                            cross_cnt -= 1;
                            was_live = true;
                        }
                    } else if live_local.remove(&id) {
                        was_live = true;
                    }
                }
                if !was_live && !self.has_effect(&effects, id) {
                    continue;
                }
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v
                        && def_blk[u as usize] != usize::MAX
                    {
                        let ci = cross_idx[u as usize];
                        if ci != u32::MAX {
                            let w = (ci as usize) / 64;
                            let bit = 1u64 << (ci & 63);
                            if live_cross[w] & bit == 0 {
                                live_cross[w] |= bit;
                                cross_cnt += 1;
                            }
                        } else {
                            live_local.insert(u);
                        }
                    }
                });
                b_peak = b_peak.max(cross_cnt + live_local.len());
            }
            peak_in_blk[b] = b_peak;
            peak = peak.max(b_peak);
        }
        (cross_idx, words, live_in, live_out, peak_in_blk, peak)
    }

    /// Estimates exact CFG peak simultaneously live scalar/handle SSA values
    /// using a compacted cross-block bitset fixpoint.
    fn peak_live_scalars(&self) -> usize {
        if self.blocks.is_empty() {
            return 0;
        }
        let tree = self.dominator_tree();
        self.compute_liveness_info(&tree).5
    }

    /// Counts distinct uniform `dx.op.createHandleFromHeap` expressions
    /// (`HandleSig`) across reachable blocks.
    fn count_invariant_heap_handles(&self) -> usize {
        if self.blocks.is_empty() {
            return 0;
        }
        let Some(heap) = self
            .funcs
            .iter()
            .position(|f| f.name == "dx.op.createHandleFromHeap")
        else {
            return 0;
        };
        let heap = heap as u32;
        let tree = self.dominator_tree();
        let mut sigs: HashSet<HandleSig> = HashSet::new();
        let mut sig_memo: Vec<Option<HandleSig>> = vec![None; self.insts.len()];
        for &b in &tree.order {
            for &i in &self.blocks[b].body {
                if let Op::Call(f, args) = &self.insts[i as usize].op
                    && *f == heap
                    && args.len() >= 4
                    && self.int_k(args[3]).is_some_and(|(_, k)| k == 0)
                    && let Some(sig) = self.inst_handle_sig(i, 16, &mut sig_memo)
                {
                    sigs.insert(sig);
                }
            }
        }
        sigs.len()
    }

    /// Register-lifetime compression:
    /// 1. Zero-cost cross-block sinking of pure ops to the LCA of their uses.
    /// 2. Selective rematerialization of cheap 1-cycle constant-operand ops
    ///    across high-pressure blocks when their base operand is already live.
    /// 3. Zero-cost intra-block sink-to-first-use across large blocks and barriers.
    fn sink_and_rematerialize(&mut self, mode: SinkRematMode) {
        if mode == SinkRematMode::None || self.blocks.is_empty() {
            return;
        }
        const SINK_THRESHOLD: usize = 48;
        const REMAT_THRESHOLD: usize = 64;
        let tree = self.dominator_tree();
        let (_, _, _, _, _, initial_peak) = self.compute_liveness_info(&tree);
        if initial_peak < SINK_THRESHOLD {
            return;
        }
        let loop_depth = self.loop_depths(&tree);
        let effects = self.effects();

        // Phase 1: Cross-block zero-cost code sinking (up to 4 passes for chains).
        for _ in 0..4 {
            let (cross_idx, words, live_in, _, peak_in_blk, _) = self.compute_liveness_info(&tree);
            let nb = self.blocks.len();
            let ni = self.insts.len();
            let mut lca = vec![usize::MAX; ni];
            let mut add_use = |v: V, ub: usize| {
                if let V::Inst(u) = v {
                    let cur = lca[u as usize];
                    lca[u as usize] = if cur == usize::MAX {
                        ub
                    } else {
                        tree.common(cur, ub)
                    };
                }
            };
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    if let Op::Phi(incoming) = &self.insts[p as usize].op {
                        for &(v, from) in incoming {
                            add_use(v, from);
                        }
                    }
                }
                for &id in &self.blocks[b].body {
                    for_each_operand(&self.insts[id as usize].op, |v| add_use(v, b));
                }
                if let Some(Term::CondBr(v, _, _)) = self.blocks[b].term {
                    add_use(v, b);
                }
            }

            let mut sunk_to = vec![usize::MAX; ni];
            let mut prefix: Vec<Vec<u32>> = vec![Vec::new(); nb];
            let mut any_sunk = false;
            for &b in &tree.order {
                for &id in &self.blocks[b].body {
                    let dst = lca[id as usize];
                    if dst == usize::MAX
                        || dst == b
                        || !dominates(&tree.idom, b, dst)
                        || !self.is_sinkable_pure(&effects, id)
                    {
                        continue;
                    }
                    let into_deeper_loop = loop_depth[dst] > loop_depth[b];
                    if into_deeper_loop
                        && !(peak_in_blk[dst] >= REMAT_THRESHOLD
                            && self.is_remat_zero_or_one_cycle(&effects, id))
                    {
                        continue;
                    }
                    let mut new_live = 0usize;
                    let mut seen = [u32::MAX; 4];
                    let mut n_seen = 0usize;
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v
                            && self.is_counted_scalar(u)
                            && !seen[..n_seen].contains(&u)
                        {
                            if n_seen < seen.len() {
                                seen[n_seen] = u;
                                n_seen += 1;
                            }
                            let already_live = if words > 0 {
                                let uci = cross_idx[u as usize];
                                uci != u32::MAX
                                    && (live_in[dst * words + (uci as usize) / 64]
                                        & (1u64 << (uci & 63)))
                                        != 0
                            } else {
                                false
                            };
                            if !already_live {
                                new_live += 1;
                            }
                        }
                    });
                    let max_new = if !self.is_counted_scalar(id) || into_deeper_loop {
                        0
                    } else {
                        1
                    };
                    if new_live <= max_new {
                        sunk_to[id as usize] = dst;
                        prefix[dst].push(id);
                        any_sunk = true;
                    }
                }
            }
            if !any_sunk {
                break;
            }
            for &b in &tree.order {
                let mut new_body = std::mem::take(&mut prefix[b]);
                for id in self.blocks[b].body.drain(..) {
                    if sunk_to[id as usize] == usize::MAX {
                        new_body.push(id);
                    }
                }
                self.blocks[b].body = new_body;
            }
        }

        // Phase 2: Selective rematerialization across high-pressure blocks.
        for _ in 0..2 {
            let (cross_idx, words, live_in, _, peak_in_blk, cur_peak) =
                self.compute_liveness_info(&tree);
            if cur_peak < REMAT_THRESHOLD || words == 0 {
                break;
            }
            let ni = self.insts.len();
            let nb = self.blocks.len();
            let mut used_in_phi = vec![false; ni];
            let mut use_blocks: Vec<Vec<usize>> = vec![Vec::new(); ni];
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    if let Op::Phi(incoming) = &self.insts[p as usize].op {
                        for &(v, _) in incoming {
                            if let V::Inst(u) = v {
                                used_in_phi[u as usize] = true;
                            }
                        }
                    }
                }
                for &id in &self.blocks[b].body {
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            let blks = &mut use_blocks[u as usize];
                            if blks.last() != Some(&b) {
                                blks.push(b);
                            }
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(u), _, _)) = self.blocks[b].term {
                    let blks = &mut use_blocks[u as usize];
                    if blks.last() != Some(&b) {
                        blks.push(b);
                    }
                }
            }

            let mut remat_prefix: Vec<Vec<u32>> = vec![Vec::new(); nb];
            let mut per_blk_repl: FxHashMap<(usize, u32), V> = FxHashMap::default();
            for &b in &tree.order {
                for &id in &self.blocks[b].body {
                    if used_in_phi[id as usize] || !self.is_remat_cheap(&effects, id) {
                        continue;
                    }
                    let uci = cross_idx[id as usize];
                    if uci == u32::MAX {
                        continue;
                    }
                    let is_tiny = self.is_remat_zero_or_one_cycle(&effects, id);
                    let max_clones = if is_tiny { 48 } else { 12 };
                    let ubs = &use_blocks[id as usize];
                    let other_ubs: Vec<usize> = ubs.iter().copied().filter(|&ub| ub != b).collect();
                    if other_ubs.is_empty() || other_ubs.len() > max_clones {
                        continue;
                    }
                    let uw = (uci as usize) / 64;
                    let ubit = 1u64 << (uci & 63);
                    let hits_high = tree
                        .order
                        .iter()
                        .any(|&x| peak_in_blk[x] >= REMAT_THRESHOLD && (live_in[x * words + uw] & ubit) != 0);
                    if !hits_high {
                        continue;
                    }
                    let ok = other_ubs.iter().all(|&ub| {
                        if loop_depth[ub] > loop_depth[b]
                            && !(is_tiny && peak_in_blk[ub] >= REMAT_THRESHOLD)
                        {
                            return false;
                        }
                        let mut ops_live = true;
                        for_each_operand(&self.insts[id as usize].op, |v| {
                            if let V::Inst(op) = v
                                && self.is_counted_scalar(op)
                            {
                                let oci = cross_idx[op as usize];
                                if oci == u32::MAX
                                    || (live_in[ub * words + (oci as usize) / 64]
                                        & (1u64 << (oci & 63)))
                                        == 0
                                {
                                    ops_live = false;
                                }
                            }
                        });
                        ops_live
                    });
                    if !ok {
                        continue;
                    }
                    let template = self.insts[id as usize].clone();
                    for ub in other_ubs {
                        let clone_id = self.insts.len() as u32;
                        self.insts.push(template.clone());
                        remat_prefix[ub].push(clone_id);
                        per_blk_repl.insert((ub, id), V::Inst(clone_id));
                    }
                }
            }
            if per_blk_repl.is_empty() {
                break;
            }
            for &b in &tree.order {
                let mut pref = std::mem::take(&mut remat_prefix[b]);
                if !pref.is_empty() {
                    for &cid in &pref {
                        map_operands(&mut self.insts[cid as usize].op, |v| {
                            if let V::Inst(u) = v
                                && let Some(&r) = per_blk_repl.get(&(b, u))
                            {
                                r
                            } else {
                                v
                            }
                        });
                    }
                    for &id in &self.blocks[b].body {
                        map_operands(&mut self.insts[id as usize].op, |v| {
                            if let V::Inst(u) = v
                                && let Some(&r) = per_blk_repl.get(&(b, u))
                            {
                                r
                            } else {
                                v
                            }
                        });
                    }
                    if let Some(Term::CondBr(V::Inst(u), t, f)) = self.blocks[b].term
                        && let Some(&r) = per_blk_repl.get(&(b, u))
                    {
                        self.blocks[b].term = Some(Term::CondBr(r, t, f));
                    }
                    pref.extend(self.blocks[b].body.drain(..));
                    self.blocks[b].body = pref;
                }
            }
        }

        // Phase 3: Zero-cost intra-block sink-to-first-use across large blocks.
        if mode != SinkRematMode::CrossBlockRematAndIntraBlock {
            return;
        }
        let (cross_idx, words, _, live_out, _, _) = self.compute_liveness_info(&tree);
        let effects = self.effects();
        for &b in &tree.order {
            if self.blocks[b].body.len() < 12 {
                continue;
            }
            let mut body = std::mem::take(&mut self.blocks[b].body);
            let term_use = match self.blocks[b].term {
                Some(Term::CondBr(V::Inst(u), _, _)) => Some(u),
                _ => None,
            };
            let mut idx = body.len();
            while idx > 0 {
                idx -= 1;
                let id = body[idx];
                if !self.is_sinkable_pure(&effects, id) {
                    continue;
                }
                let mut first_use = None;
                for (pos, &other) in body.iter().enumerate().skip(idx + 1) {
                    let mut uses_id = false;
                    for_each_operand(&self.insts[other as usize].op, |v| {
                        if v == V::Inst(id) {
                            uses_id = true;
                        }
                    });
                    if uses_id {
                        first_use = Some(pos);
                        break;
                    }
                }
                let target = match first_use {
                    Some(pos) => pos,
                    None => {
                        let used_after = term_use == Some(id)
                            || (words > 0
                                && cross_idx[id as usize] != u32::MAX
                                && (live_out[b * words + (cross_idx[id as usize] as usize) / 64]
                                    & (1u64 << (cross_idx[id as usize] & 63)))
                                    != 0);
                        if used_after {
                            body.len()
                        } else {
                            continue;
                        }
                    }
                };
                if target <= idx + 1 {
                    continue;
                }
                let mut killed = 0usize;
                let mut seen = [u32::MAX; 4];
                let mut n_seen = 0usize;
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v
                        && self.is_counted_scalar(u)
                        && !seen[..n_seen].contains(&u)
                    {
                        if n_seen < seen.len() {
                            seen[n_seen] = u;
                            n_seen += 1;
                        }
                        let live_later = term_use == Some(u)
                            || (words > 0
                                && (u as usize) < cross_idx.len()
                                && cross_idx[u as usize] != u32::MAX
                                && (live_out[b * words + (cross_idx[u as usize] as usize) / 64]
                                    & (1u64 << (cross_idx[u as usize] & 63)))
                                    != 0)
                            || body[idx + 1..].iter().any(|&other| {
                                let mut found = false;
                                for_each_operand(&self.insts[other as usize].op, |ov| {
                                    if ov == V::Inst(u) {
                                        found = true;
                                    }
                                });
                                found
                            });
                        if !live_later {
                            killed += 1;
                        }
                    }
                });
                let max_killed = if self.is_counted_scalar(id) { 1 } else { 0 };
                if killed <= max_killed {
                    let moved = body.remove(idx);
                    body.insert(target - 1, moved);
                }
            }
            self.blocks[b].body = body;
        }
    }

    fn binary_i32_operands(&self, op: &Op, opcode: i64) -> Option<(V, V)> {
        let Op::Call(f, args) = op else { return None };
        let [code, a, b] = args[..] else {
            return None;
        };
        (self.int_value(code) == Some(opcode) && self.funcs[*f as usize].name == "dx.op.binary.i32")
            .then_some((a, b))
    }

    fn umin_limit(&self, op: &Op) -> Option<(V, u64)> {
        let (a, b) = self.binary_i32_operands(op, 40)?;
        self.int_k(b)
            .map(|(_, limit)| (a, limit))
            .or_else(|| self.int_k(a).map(|(_, limit)| (b, limit)))
    }

    fn unsigned_max(&self, v: V, bits: u32, depth: u32) -> u64 {
        if let Some((_, k)) = self.int_k(v) {
            return k;
        }
        let full = mask(bits);
        let V::Inst(i) = v else { return full };
        if depth == 0 {
            return full;
        }
        let bound = |x| self.unsigned_max(x, bits, depth - 1);
        let constant = |x| self.int_k(x).map(|(_, k)| k);
        let op = &self.insts[i as usize].op;
        match *op {
            Op::Bin(Bin::And, a, b) => {
                let a = bound(a);
                if a == 0 { 0 } else { a.min(bound(b)) }
            }
            Op::Bin(Bin::Or | Bin::Xor, a, b) => {
                let possible = |x| {
                    constant(x).unwrap_or_else(|| {
                        u64::MAX.checked_shr(bound(x).leading_zeros()).unwrap_or(0)
                    })
                };
                let a = possible(a);
                if a == full { full } else { a | possible(b) }
            }
            Op::Bin(Bin::Add, a, b) => bound(a).saturating_add(bound(b)).min(full),
            Op::Bin(Bin::Mul, a, b) => {
                let raw = bound(a).saturating_mul(bound(b));
                if raw <= full {
                    raw
                } else {
                    let tz = |x: V| -> u32 {
                        if let Some(k) = constant(x) {
                            k.trailing_zeros().min(bits)
                        } else if let Some(&Op::Bin(Bin::Shl, _, s)) = self.op_of(x)
                            && let Some(sv) = constant(s)
                            && sv < u64::from(bits)
                        {
                            sv as u32
                        } else {
                            0
                        }
                    };
                    let z = tz(a).saturating_add(tz(b));
                    if z >= bits { 0 } else { full & (full << z) }
                }
            }
            Op::Bin(Bin::LShr | Bin::Shl, a, b) => {
                let Some(n) = constant(b).filter(|&n| n < u64::from(bits)) else {
                    return full;
                };
                let max = bound(a);
                if matches!(op, Op::Bin(Bin::LShr, ..)) {
                    max >> n
                } else if max <= full >> n {
                    max << n
                } else {
                    full & (full << n)
                }
            }
            Op::Cast(Cast::ZExt, x) => {
                let Some(from) = self.int_bits(self.type_of(x)) else {
                    return full;
                };
                self.unsigned_max(x, from, depth - 1)
            }
            Op::Select(_, a, b) => {
                let a_max = bound(a);
                if a_max == full { full } else { a_max.max(bound(b)) }
            }
            Op::Phi(ref incoming) if !incoming.is_empty() => {
                let mut max = 0;
                for &(x, _) in incoming {
                    max = max.max(bound(x));
                    if max == full {
                        break;
                    }
                }
                max
            }
            Op::Extract(..) | Op::Cast(Cast::Bitcast, _)
                if self.int_bits(self.type_of(v)) == Some(32)
                    && self.host_table_dword(v) == Some(SLOT_SHIFTS) =>
            {
                12
            }
            Op::Call(f, ref args) => {
                let name = self.funcs[f as usize].name.as_str();
                if name == "dx.op.legacyF32ToF16"
                    && args.first().and_then(|&op| self.int_value(op)) == Some(130)
                {
                    0xFFFF
                } else if name == "dx.op.tertiary.i32"
                    && args.len() == 4
                    && self.int_value(args[0]) == Some(52)
                    && let Some((_, w)) = self.int_k(args[1])
                {
                    let w = (w as u32) & 31;
                    (1u64 << w) - 1
                } else if name == "dx.op.tertiary.i32"
                    && let &[opcode, a, b, c] = args.as_slice()
                    && self.int_value(opcode) == Some(49)
                {
                    bound(a)
                        .saturating_mul(bound(b))
                        .saturating_add(bound(c))
                        .min(full)
                } else if let Some((a, b)) = self.binary_i32_operands(op, 40) {
                    bound(a).min(bound(b))
                } else if let Some((a, b)) = self.binary_i32_operands(op, 39) {
                    bound(a).max(bound(b))
                } else if name == "dx.op.unaryBits.i32"
                    && args.first().and_then(|&op| self.int_value(op)) == Some(31)
                {
                    32
                } else if name == "dx.op.waveGetLaneIndex"
                    && args.first().and_then(|&op| self.int_value(op)) == Some(111)
                {
                    if crate::emit::host_uses_wave32() { 31 } else { 63 }
                } else if matches!(name, "dx.op.waveReadLaneFirst.i32" | "dx.op.waveReadLaneAt.i32")
                    && let Some(&x) = args.get(1)
                {
                    bound(x)
                } else {
                    full
                }
            }
            _ => full,
        }
    }

    fn low_bits_zero(&self, v: V, count: u32, depth: u32) -> bool {
        if count == 0 {
            return true;
        }
        if let Some((_, k)) = self.int_k(v) {
            return k.trailing_zeros() >= count;
        }
        if depth == 0 {
            return false;
        }
        let aligned = |x| self.low_bits_zero(x, count, depth - 1);
        let mul_aligned = |a: V, b: V| -> bool {
            let tz = |x: V| -> u32 {
                if let Some((_, k)) = self.int_k(x) {
                    k.trailing_zeros()
                } else if let Some(&Op::Bin(Bin::Shl, _, s)) = self.op_of(x)
                    && let Some((bits, sv)) = self.int_k(s)
                    && sv < u64::from(bits)
                {
                    sv as u32
                } else {
                    0
                }
            };
            let ca = tz(a);
            if ca >= count {
                return true;
            }
            let cb = tz(b);
            if cb >= count || ca.saturating_add(cb) >= count {
                return true;
            }
            if ca > 0 && self.low_bits_zero(b, count - ca, depth - 1) {
                return true;
            }
            if cb > 0 && self.low_bits_zero(a, count - cb, depth - 1) {
                return true;
            }
            aligned(a) || aligned(b)
        };
        match self.op_of(v) {
            Some(&Op::Bin(Bin::Shl, x, s)) => self.int_k(s).is_some_and(|(bits, s)| {
                s < u64::from(bits)
                    && self.low_bits_zero(x, count.saturating_sub(s as u32), depth - 1)
            }),
            Some(&Op::Bin(Bin::Mul, a, b)) => mul_aligned(a, b),
            Some(&Op::Bin(Bin::Add | Bin::Sub | Bin::Or | Bin::Xor, a, b))
            | Some(&Op::Select(_, a, b)) => aligned(a) && aligned(b),
            Some(&Op::Bin(Bin::And, a, b)) => aligned(a) || aligned(b),
            Some(Op::Call(f, args)) => {
                let name = self.funcs[*f as usize].name.as_str();
                if name == "dx.op.tertiary.i32"
                    && let &[opcode, a, b, c] = args.as_slice()
                    && self.int_value(opcode) == Some(49)
                {
                    mul_aligned(a, b) && aligned(c)
                } else if name == "dx.op.waveReadLaneFirst.i32"
                    && let Some(&x) = args.get(1)
                {
                    aligned(x)
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn add_cannot_wrap(&self, a: V, b: V, bits: u32, depth: u32) -> bool {
        let max_a = self.unsigned_max(a, bits, depth);
        let max_b = self.unsigned_max(b, bits, depth);
        if max_a.checked_add(max_b).is_some_and(|max| max <= mask(bits)) {
            return true;
        }
        if depth > 0 {
            let full = mask(bits);
            for (base, max_d) in [(a, max_b), (b, max_a)] {
                if max_d < full {
                    let needed_bits = u64::BITS - max_d.leading_zeros();
                    if needed_bits <= bits && self.low_bits_zero(base, needed_bits, depth) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn nonwrapping_max_sum(&self, op: &Op) -> Option<V> {
        let (a, b) = self.binary_i32_operands(op, 39)?;
        for (sum, term) in [(a, b), (b, a)] {
            if let Some(&Op::Bin(Bin::Add, x, y)) = self.op_of(sum)
                && (term == x || term == y)
                && self.add_cannot_wrap(x, y, 32, 8)
            {
                return Some(sum);
            }
        }
        None
    }

    fn split_byte_address(&self, at: V, depth: u32, terms: &mut Vec<V>, offset: &mut u32) {
        if let Some((32, k)) = self.int_k(at) {
            *offset += k as u32;
            return;
        }
        if depth != 0
            && let Some(op) = self.op_of(at)
        {
            let next = depth - 1;
            if let Some((x, limit)) = self.umin_limit(op)
                && self.unsigned_max(x, 32, 8) <= limit
            {
                return self.split_byte_address(x, next, terms, offset);
            }
            if let Some(sum) = self.nonwrapping_max_sum(op) {
                return self.split_byte_address(sum, next, terms, offset);
            }
            if let Op::Select(c, _, sum) = *op
                && let Some(&Op::Cmp(pred::IULT, checked_sum, base)) = self.op_of(c)
                && sum == checked_sum
                && let Some(&Op::Bin(Bin::Add, a, b)) = self.op_of(sum)
                && (base == a || base == b)
                && self.add_cannot_wrap(a, b, 32, 8)
            {
                return self.split_byte_address(sum, next, terms, offset);
            }
            if let Op::Bin(Bin::Add, a, b) = *op
                && self.add_cannot_wrap(a, b, 32, 8)
            {
                self.split_byte_address(a, next, terms, offset);
                return self.split_byte_address(b, next, terms, offset);
            }
            if let Op::Bin(Bin::Or, a, b) = *op {
                for (base, literal) in [(a, b), (b, a)] {
                    if let Some((32, k)) = self.int_k(literal)
                        && self.low_bits_zero(base, u64::BITS - k.leading_zeros(), 6)
                    {
                        *offset += k as u32;
                        return self.split_byte_address(base, next, terms, offset);
                    }
                }
            }
        }
        terms.push(at);
    }

    fn raw_load_terms_offset(
        &self,
        v: V,
        allow_shifted: bool,
    ) -> Option<(Vec<V>, u32, bool, Option<V>, Option<u32>)> {
        if let Some(op) = self.op_of(v)
            && let Some((inner, 0x7fff_ffc0)) = self.umin_limit(op)
        {
            let mut base = inner;
            let mut shift_guard = None;
            if allow_shifted
                && let Some(inner_op) = self.op_of(inner)
                && let Some((x, y)) = self.binary_i32_operands(inner_op, 39)
            {
                for (orig, maybe_sum) in [(x, y), (y, x)] {
                    if let Some(&Op::Bin(Bin::Add, p, q)) = self.op_of(maybe_sum) {
                        let shift = if p == orig {
                            Some(q)
                        } else if q == orig {
                            Some(p)
                        } else {
                            None
                        };
                        if let Some(s) = shift
                            && self.unsigned_max(s, 32, 8) <= CONSTANTS_REACH
                        {
                            base = orig;
                            shift_guard = Some(s);
                            break;
                        }
                    }
                }
            }
            let mut terms = Vec::new();
            let mut offset = 0u32;
            self.split_byte_address(base, 6, &mut terms, &mut offset);
            let mut align_block = None;
            for t in &mut terms {
                if let Some(&Op::Bin(Bin::Add, p, q)) = self.op_of(*t) {
                    let pair = if let Some((32, k)) = self.int_k(q) {
                        Some((p, k as u32))
                    } else if let Some((32, k)) = self.int_k(p) {
                        Some((q, k as u32))
                    } else {
                        None
                    };
                    if let Some((root, k)) = pair
                        && k > 0
                        && k < 0x1000_0000
                        && k.is_multiple_of(4)
                    {
                        let a = if self.low_bits_zero(root, 4, 8) {
                            Some(16u32)
                        } else if self.low_bits_zero(root, 3, 8) {
                            Some(8u32)
                        } else {
                            None
                        };
                        if let Some(a) = a
                            && (offset == 0 || (k.is_multiple_of(a) && offset < a))
                            && let Some(new_off) = offset.checked_add(k)
                        {
                            *t = root;
                            offset = new_off;
                            align_block = Some(a);
                            break;
                        }
                    }
                }
            }
            terms.sort_unstable();
            return Some((terms, offset, true, shift_guard, align_block));
        }
        let mut terms = Vec::new();
        let mut offset = 0u32;
        self.split_byte_address(v, 6, &mut terms, &mut offset);
        if terms.len() == 1 && terms[0] == v && offset == 0 {
            return Some((terms, 0, false, None, None));
        }
        terms.sort_unstable();
        Some((terms, offset, false, None, None))
    }

    fn reassociate_aligned_add_or(&mut self) -> bool {
        let mut any_changed = false;
        let num_blocks = self.blocks.len();
        for b in 0..num_blocks {
            if self.blocks[b].body.is_empty() {
                continue;
            }
            let old_body = std::mem::take(&mut self.blocks[b].body);
            let mut new_body = Vec::with_capacity(old_body.len());
            let mut existing_adds: FxHashMap<(V, V), V> = FxHashMap::default();
            for id in old_body {
                if let Op::Bin(Bin::Add, a, rhs) = self.insts[id as usize].op
                    && self.int_bits(self.insts[id as usize].ty) == Some(32)
                {
                    let mut matched = None;
                    for (other, cand) in [(a, rhs), (rhs, a)] {
                        if self.int_k(other).is_some() {
                            continue;
                        }
                        if let Some(&Op::Bin(Bin::Or | Bin::Add, x, y)) = self.op_of(cand) {
                            let inner = self
                                .int_k(y)
                                .filter(|&(w, k)| w == 32 && k != 0)
                                .map(|(_, k)| (x, y, k))
                                .or_else(|| {
                                    self.int_k(x)
                                        .filter(|&(w, k)| w == 32 && k != 0)
                                        .map(|(_, k)| (y, x, k))
                                });
                            if let Some((base, kv, k)) = inner
                                && self.int_k(base).is_none()
                            {
                                let m = u64::BITS - k.leading_zeros();
                                if m < 32
                                    && self.low_bits_zero(other, m, 6)
                                    && self.low_bits_zero(base, m, 6)
                                {
                                    matched = Some((other, base, kv));
                                    break;
                                }
                            }
                        }
                    }
                    if let Some((other, base, kv)) = matched {
                        let key = if other <= base {
                            (other, base)
                        } else {
                            (base, other)
                        };
                        let sum_v = if let Some(&existing) = existing_adds.get(&key) {
                            existing
                        } else {
                            let ty = self.insts[id as usize].ty;
                            let sum_id = self.insts.len() as u32;
                            self.insts.push(Inst {
                                ty,
                                op: Op::Bin(Bin::Add, key.0, key.1),
                            });
                            new_body.push(sum_id);
                            let v = V::Inst(sum_id);
                            existing_adds.insert(key, v);
                            v
                        };
                        self.insts[id as usize].op = Op::Bin(Bin::Or, sum_v, kv);
                        any_changed = true;
                        new_body.push(id);
                        continue;
                    }
                    let key = if a <= rhs { (a, rhs) } else { (rhs, a) };
                    existing_adds.entry(key).or_insert(V::Inst(id));
                }
                new_body.push(id);
            }
            self.blocks[b].body = new_body;
        }
        any_changed
    }

    /// Merges 2..4 contiguous non-overlapping 32-bit raw-buffer SRV
    /// `dx.op.rawBufferLoad.{i32,f32}` calls on the same handle/base within a
    /// write-free region into a single vector load placed at the earliest load
    /// in the run, remapping all component extracts bit-exactly.
    fn coalesce_raw_loads(&mut self, allow_shifted: bool) -> bool {
        let wide = abi_wide_loads();
        let base_hole = if wide { 8 } else { 4 };
        let mut repl_extract: FxHashMap<(u32, u32), (V, u32)> = FxHashMap::default();
        let mut only_extract_uses = vec![true; self.insts.len()];
        for blk in &self.blocks {
            for &p in &blk.phis {
                for_each_operand(&self.insts[p as usize].op, |v| {
                    if let V::Inst(id) = v {
                        only_extract_uses[id as usize] = false;
                    }
                });
            }
            for &id in &blk.body {
                if matches!(self.insts[id as usize].op, Op::Extract(V::Inst(_), 0..=3)) {
                    continue;
                }
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(src) = v {
                        only_extract_uses[src as usize] = false;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(id), _, _)) = blk.term {
                only_extract_uses[id as usize] = false;
            }
        }
        let effects = self.effects();
        let i32_ty = self.int(32);
        let mut def_block = vec![usize::MAX; self.insts.len()];
        let mut def_pos = vec![usize::MAX; self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate() {
            for &p in &blk.phis {
                def_block[p as usize] = b;
            }
            for (pos, &id) in blk.body.iter().enumerate() {
                def_block[id as usize] = b;
                def_pos[id as usize] = pos;
            }
        }
        let is_before = |v: V, b: usize, pos: usize| -> bool {
            let V::Inst(id) = v else {
                return true;
            };
            (id as usize) < def_block.len()
                && (def_block[id as usize] != b || def_pos[id as usize] < pos)
        };

        #[derive(Clone)]
        struct Candidate {
            pos: usize,
            inst: u32,
            handle: V,
            terms: Vec<V>,
            clamped_2gb: bool,
            shift_guard: Option<V>,
            align_block: Option<u32>,
            off: u32,
            width: u32,
            addr: V,
        }

        let mut any_changed = false;
        let num_blocks = self.blocks.len();
        for b in 0..num_blocks {
            let body_len = self.blocks[b].body.len();
            let mut region_id = 0usize;
            let mut by_key: BTreeMap<
                (usize, V, Vec<V>, bool, Option<u32>, u32, Option<V>),
                Vec<Candidate>,
            > = BTreeMap::new();
            for pos in 0..body_len {
                let id = self.blocks[b].body[pos];
                if self.class(&effects, id) == Effect::Writes {
                    if !wide || self.may_change_buffers(id) {
                        region_id += 1;
                    }
                    continue;
                }
                let Some((f, args, source)) = self.raw_srv_load(id) else {
                    continue;
                };
                if !only_extract_uses[id as usize] {
                    continue;
                }
                let [_, handle, index, elem_off, mask_v, align_v] = args else {
                    continue;
                };
                if !self.undef_value(*elem_off) || self.int_k(*align_v) != Some((32, 4)) {
                    continue;
                }
                let Some((8, mask_bits)) = self.int_k(*mask_v) else {
                    continue;
                };
                let width = match mask_bits {
                    1 => 1,
                    3 => 2,
                    7 => 3,
                    _ => continue,
                };
                let heap = self.call_args(source, "dx.op.createHandleFromHeap").is_some();
                let Some((terms, off, clamped_2gb, shift_guard, align_block)) =
                    self.raw_load_terms_offset(*index, allow_shifted)
                else {
                    continue;
                };
                if !terms.is_empty() && off >= 0x1000_0000 {
                    continue;
                }
                let mut group_terms = terms.clone();
                if let Some(shift) = shift_guard {
                    group_terms.push(shift);
                    group_terms.sort_unstable();
                }
                by_key
                    .entry((
                        region_id,
                        *handle,
                        group_terms,
                        clamped_2gb,
                        align_block,
                        f,
                        if heap { shift_guard } else { None },
                    ))
                    .or_default()
                    .push(Candidate {
                        pos,
                        inst: id,
                        handle: *handle,
                        terms,
                        clamped_2gb,
                        shift_guard,
                        align_block,
                        off,
                        width,
                        addr: *index,
                    });
            }
            if by_key.is_empty() {
                continue;
            }
            let mut removed = vec![false; body_len];
            let mut insertions: Vec<(usize, u32)> = Vec::new();
            for (_, mut cands) in by_key {
                if cands.len() < 2 {
                    continue;
                }
                cands.sort_by_key(|c| (c.off, c.pos));
                let mut used = vec![false; cands.len()];
                for i in 0..cands.len() {
                    if used[i] {
                        continue;
                    }
                    let run_start = cands[i].off;
                    let align_block = cands[i].align_block;
                    let tight = !allow_shifted
                        && (cands[i].shift_guard.is_some() || align_block.is_some());
                    let hole = if tight { 0 } else { base_hole };
                    let max_span = if tight { 48 } else { usize::MAX };
                    let mut run_idx = vec![i];
                    let mut cur_end = run_start.saturating_add(4 * cands[i].width);
                    let mut run_min_pos = cands[i].pos;
                    let mut run_max_pos = cands[i].pos;
                    let mut j = i + 1;
                    while j < cands.len() && cur_end - run_start < 16 {
                        if used[j] {
                            j += 1;
                            continue;
                        }
                        if cands[j].off < cur_end {
                            j += 1;
                            continue;
                        }
                        if cands[j].off > cur_end.saturating_add(hole) {
                            break;
                        }
                        let new_min_pos = run_min_pos.min(cands[j].pos);
                        let new_max_pos = run_max_pos.max(cands[j].pos);
                        if let Some(new_end) = cands[j].off.checked_add(4 * cands[j].width)
                            && (cands[j].off - run_start).is_multiple_of(4)
                            && new_end - run_start <= 16
                            && new_max_pos - new_min_pos <= max_span
                            && align_block.is_none_or(|a| run_start / a == (new_end - 1) / a)
                        {
                            cur_end = new_end;
                            run_min_pos = new_min_pos;
                            run_max_pos = new_max_pos;
                            run_idx.push(j);
                        }
                        j += 1;
                    }
                    if run_idx.len() < 2 {
                        continue;
                    }
                    let total_dwords = (cur_end - run_start) / 4;
                    let run: Vec<Candidate> = run_idx.iter().map(|&idx| cands[idx].clone()).collect();
                    let first_pos = run_min_pos;
                    let min_cand = &run[0];
                    if align_block.is_some() && !is_before(min_cand.addr, b, first_pos) {
                        continue;
                    }
                    if !is_before(min_cand.handle, b, first_pos) {
                        continue;
                    }
                    if !min_cand.terms.iter().all(|&t| is_before(t, b, first_pos)) {
                        continue;
                    }
                    if let Some(shift) = min_cand.shift_guard
                        && !is_before(shift, b, first_pos)
                    {
                        continue;
                    }
                    let wide_mask = self.i8(((1u32 << total_dwords) - 1) as u8);
                    let wide_addr = if is_before(min_cand.addr, b, first_pos) {
                        min_cand.addr
                    } else if !min_cand.terms.is_empty()
                        || min_cand.shift_guard.is_some()
                        || min_cand.clamped_2gb
                    {
                        let mut acc = if !min_cand.terms.is_empty() {
                            let mut acc = min_cand.terms[0];
                            for &t in &min_cand.terms[1..] {
                                let add_id = self.insts.len() as u32;
                                self.insts.push(Inst {
                                    ty: i32_ty,
                                    op: Op::Bin(Bin::Add, acc, t),
                                });
                                insertions.push((first_pos, add_id));
                                acc = V::Inst(add_id);
                            }
                            if min_cand.off != 0 {
                                let off_c = self.i32(min_cand.off);
                                let add_id = self.insts.len() as u32;
                                self.insts.push(Inst {
                                    ty: i32_ty,
                                    op: Op::Bin(Bin::Add, acc, off_c),
                                });
                                insertions.push((first_pos, add_id));
                                acc = V::Inst(add_id);
                            }
                            acc
                        } else {
                            self.i32(min_cand.off)
                        };
                        if let Some(shift) = min_cand.shift_guard {
                            let biased_id = self.insts.len() as u32;
                            self.insts.push(Inst {
                                ty: i32_ty,
                                op: Op::Bin(Bin::Add, acc, shift),
                            });
                            insertions.push((first_pos, biased_id));
                            let sig = self.func_ty(i32_ty, vec![i32_ty; 3]);
                            let V::Func(bin_f) = self.function(
                                "dx.op.binary.i32",
                                sig,
                                Some(Attr::ReadNone),
                                false,
                            ) else {
                                unreachable!()
                            };
                            let k39 = self.i32(39);
                            let umax_id = self.insts.len() as u32;
                            self.insts.push(Inst {
                                ty: i32_ty,
                                op: Op::Call(bin_f, vec![k39, acc, V::Inst(biased_id)]),
                            });
                            insertions.push((first_pos, umax_id));
                            acc = V::Inst(umax_id);
                        }
                        if min_cand.clamped_2gb {
                            let sig = self.func_ty(i32_ty, vec![i32_ty; 3]);
                            let V::Func(bin_f) = self.function(
                                "dx.op.binary.i32",
                                sig,
                                Some(Attr::ReadNone),
                                false,
                            ) else {
                                unreachable!()
                            };
                            let k40 = self.i32(40);
                            let k_limit = self.i32(0x7fff_ffc0);
                            let umin_id = self.insts.len() as u32;
                            self.insts.push(Inst {
                                ty: i32_ty,
                                op: Op::Call(bin_f, vec![k40, acc, k_limit]),
                            });
                            insertions.push((first_pos, umin_id));
                            acc = V::Inst(umin_id);
                        }
                        acc
                    } else {
                        continue;
                    };

                    if let Op::Call(_, ref mut args) = self.insts[min_cand.inst as usize].op {
                        args[2] = wide_addr;
                        args[4] = wide_mask;
                    }
                    if min_cand.pos != first_pos {
                        removed[min_cand.pos] = true;
                        insertions.push((first_pos, min_cand.inst));
                    }
                    let wide_v = V::Inst(min_cand.inst);
                    for c in &run {
                        let lane_base = (c.off - run_start) / 4;
                        if c.inst != min_cand.inst {
                            removed[c.pos] = true;
                        }
                        for k in 0..c.width {
                            let dst_lane = lane_base + k;
                            if !(c.inst == min_cand.inst && dst_lane == k) {
                                repl_extract.insert((c.inst, k), (wide_v, dst_lane));
                            }
                        }
                    }
                    for &idx in &run_idx {
                        used[idx] = true;
                    }
                    any_changed = true;
                }
            }
            if !removed.iter().any(|&r| r) && insertions.is_empty() {
                continue;
            }
            insertions.sort_by_key(|&(pos, _)| pos);
            let old_body = std::mem::take(&mut self.blocks[b].body);
            let mut new_body = Vec::with_capacity(old_body.len() + insertions.len());
            let mut ins_it = insertions.into_iter().peekable();
            for (pos, id) in old_body.into_iter().enumerate() {
                while let Some(&(ins_pos, ins_id)) = ins_it.peek()
                    && ins_pos == pos
                {
                    new_body.push(ins_id);
                    ins_it.next();
                }
                if !removed[pos] {
                    new_body.push(id);
                }
            }
            for (_, ins_id) in ins_it {
                new_body.push(ins_id);
            }
            self.blocks[b].body = new_body;
        }
        if !repl_extract.is_empty() {
            for inst in &mut self.insts {
                if let Op::Extract(V::Inst(src), k) = inst.op
                    && let Some(&(new_v, new_k)) = repl_extract.get(&(src, k))
                {
                    inst.op = Op::Extract(new_v, new_k);
                }
            }
        }
        any_changed
    }

    fn opt_config_for(
        &self,
        passes: u32,
        profile: crate::emit::by_hash::OptProfile,
    ) -> OptConfig {
        use crate::emit::by_hash::OptProfile;
        if passes & (MODULE) == 0 {
            return OptConfig::from_passes(passes);
        }
        let resolved = match profile {
            OptProfile::Auto => {
                const HIGH_PRESSURE_LIVE: usize = 64;
                const HIGH_PRESSURE_INV_HANDLES: usize = 10;
                const VERY_HIGH_PRESSURE_LIVE: usize = 84;
                const LOW_PRESSURE_WIDE_MAX: usize = 56;
                if passes & DEAD != 0 && !self.blocks.is_empty() {
                    let peak = self.peak_live_scalars();
                    let inv = self.count_invariant_heap_handles();
                    if peak >= VERY_HIGH_PRESSURE_LIVE {
                        OptProfile::BalancedRemat
                    } else if peak >= HIGH_PRESSURE_LIVE && inv >= HIGH_PRESSURE_INV_HANDLES {
                        OptProfile::Balanced
                    } else if peak < LOW_PRESSURE_WIDE_MAX {
                        OptProfile::WideLoads
                    } else {
                        OptProfile::Standard
                    }
                } else {
                    OptProfile::Standard
                }
            }
            other => other,
        };
        let mut cfg = self.opt_config_of(resolved);
        // Respect explicit pass masks (e.g. LARP_SHADER_OPT disabling REUSE/LOADS/DEAD).
        if passes & (REUSE | HANDLE_HOIST) == 0 {
            cfg.handle_hoist = false;
        }
        if passes & (REUSE | LICM) == 0 {
            cfg.licm = LicmMode::None;
        }
        if passes & LOADS == 0 {
            cfg.wide_loads = false;
            cfg.wide_shifted_loads = false;
        }
        if passes & (REUSE | DEAD) != (REUSE | DEAD) {
            cfg.sink_remat = SinkRematMode::None;
        }
        cfg
    }

    fn opt_config_of(&self, resolved: crate::emit::by_hash::OptProfile) -> OptConfig {
        use crate::emit::by_hash::OptProfile;
        match resolved {
            OptProfile::Auto | OptProfile::Standard => OptConfig {
                cse: CseScope::AllCrossBlock,
                handle_hoist: true,
                licm: LicmMode::Full,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::WideLoads => OptConfig {
                cse: CseScope::AllCrossBlock,
                handle_hoist: true,
                licm: LicmMode::Full,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: true,
            },
            OptProfile::Balanced => OptConfig {
                cse: CseScope::LocalPressureOps,
                handle_hoist: false,
                licm: LicmMode::CappedHeader12,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::Aggressive => OptConfig {
                cse: CseScope::AllBlockLocal,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::NoFixed => OptConfig {
                cse: CseScope::NoFixedCrossBlock,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::NoHoist => OptConfig {
                cse: CseScope::AllCrossBlock,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::RematOnly => OptConfig {
                cse: CseScope::AllCrossBlock,
                handle_hoist: true,
                licm: LicmMode::Full,
                sink_remat: SinkRematMode::CrossBlockAndRemat,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::BalancedRemat => OptConfig {
                cse: CseScope::LocalPressureOps,
                handle_hoist: false,
                licm: LicmMode::CappedHeader12,
                sink_remat: SinkRematMode::CrossBlockAndRemat,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::BalancedSinkRemat => OptConfig {
                cse: CseScope::LocalPressureOps,
                handle_hoist: false,
                licm: LicmMode::CappedHeader12,
                sink_remat: SinkRematMode::CrossBlockRematAndIntraBlock,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::AggressiveRemat => OptConfig {
                cse: CseScope::AllBlockLocal,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::CrossBlockAndRemat,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::AggressiveSinkRemat => OptConfig {
                cse: CseScope::AllBlockLocal,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::CrossBlockRematAndIntraBlock,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::NoHoistRemat => OptConfig {
                cse: CseScope::AllCrossBlock,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::CrossBlockAndRemat,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::NoFixedRemat => OptConfig {
                cse: CseScope::NoFixedCrossBlock,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::CrossBlockAndRemat,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::BalancedWide => OptConfig {
                cse: CseScope::LocalPressureOps,
                handle_hoist: false,
                licm: LicmMode::CappedHeader12,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: true,
            },
            OptProfile::BalancedRematWide => OptConfig {
                cse: CseScope::LocalPressureOps,
                handle_hoist: false,
                licm: LicmMode::CappedHeader12,
                sink_remat: SinkRematMode::CrossBlockAndRemat,
                wide_loads: true,
                wide_shifted_loads: true,
            },
            OptProfile::BalancedSinkRematWide => OptConfig {
                cse: CseScope::LocalPressureOps,
                handle_hoist: false,
                licm: LicmMode::CappedHeader12,
                sink_remat: SinkRematMode::CrossBlockRematAndIntraBlock,
                wide_loads: true,
                wide_shifted_loads: true,
            },
            OptProfile::NoHoistWide => OptConfig {
                cse: CseScope::AllCrossBlock,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: true,
            },
            OptProfile::AggressiveSinkRematWide => OptConfig {
                cse: CseScope::AllBlockLocal,
                handle_hoist: false,
                licm: LicmMode::None,
                sink_remat: SinkRematMode::CrossBlockRematAndIntraBlock,
                wide_loads: true,
                wide_shifted_loads: true,
            },
            OptProfile::LoopOnlyDesc => OptConfig {
                cse: CseScope::AllCrossBlock,
                handle_hoist: false,
                licm: LicmMode::Full,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: false,
            },
            OptProfile::LoopOnlyDescWide => OptConfig {
                cse: CseScope::AllCrossBlock,
                handle_hoist: false,
                licm: LicmMode::Full,
                sink_remat: SinkRematMode::None,
                wide_loads: true,
                wide_shifted_loads: true,
            },
        }
    }

    /// Whether instruction `id` is a strictly pure, total, per-lane scalar op
    /// whose inactive-lane inputs can never trap, read/write memory, or leak
    /// across lanes/quads. Explicitly excludes quad derivatives (`83..=86`),
    /// wave/quad intrinsics, memory/texture/handle/barrier/atomic/discard ops,
    /// `Phi`, `Extract`, integer division/remainder, float-to-int casts, and
    /// non-constant or out-of-range shifts.
    fn is_pure_lane_scalar_op(&self, id: u32) -> bool {
        let inst = &self.insts[id as usize];
        let is_fp = matches!(
            self.types[inst.ty.0 as usize],
            TypeDef::Half | TypeDef::Float | TypeDef::Double
        );
        match &inst.op {
            Op::Bin(op, _, b) => match op {
                Bin::Add | Bin::Sub | Bin::Mul | Bin::And | Bin::Or | Bin::Xor => true,
                Bin::UDiv | Bin::SDiv => is_fp,
                Bin::URem => false,
                Bin::Shl | Bin::LShr | Bin::AShr => self
                    .int_bits(inst.ty)
                    .is_some_and(|w| self.int_k(*b).is_some_and(|(_, k)| k < u64::from(w))),
            },
            Op::Cast(
                Cast::Bitcast
                | Cast::Trunc
                | Cast::ZExt
                | Cast::SExt
                | Cast::UiToFp
                | Cast::SiToFp,
                _,
            ) => true,
            Op::Cmp(..) | Op::Select(..) => true,
            Op::Call(f, args) => {
                let Some((_, code)) = args.first().and_then(|&a| self.int_k(a)) else {
                    return false;
                };
                match self.funcs[*f as usize].name.as_str() {
                    // Pure per-lane scalar unary float ops ONLY (FAbs=6 .. Round_z=29);
                    // strictly excludes DerivCoarse/Fine (83..=86). Enforce exact arity
                    // so every queued pure op visits at most 4 operands.
                    "dx.op.unary.f32" | "dx.op.unary.f16" => {
                        args.len() == 2 && (6..=29).contains(&code)
                    }
                    "dx.op.unaryBits.i32" => args.len() == 2 && (30..=34).contains(&code),
                    "dx.op.binary.f32" | "dx.op.binary.f16" | "dx.op.binary.i32" => {
                        args.len() == 3 && (35..=40).contains(&code)
                    }
                    "dx.op.tertiary.f32" | "dx.op.tertiary.f16" | "dx.op.tertiary.i32" => {
                        args.len() == 4 && (46..=53).contains(&code)
                    }
                    "dx.op.legacyF32ToF16" | "dx.op.legacyF16ToF32" => {
                        args.len() == 2 && matches!(code, 130 | 131)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Bit-exact intra-block backward elimination of predicated `select(c, t, f)`
    /// temporaries whose every reachable consumer lives in the same basic block
    /// and ignores the value whenever `c == false`.
    fn elide_masked_selects(&mut self) -> bool {
        self.elide_masked_selects_inner().changed
    }

    fn elide_masked_selects_inner(&mut self) -> ElideSelectStats {
        let mut stats = ElideSelectStats::default();
        if self.blocks.is_empty() || self.insts.is_empty() {
            return stats;
        }
        let reached = self.reached();
        let has_select = self.blocks.iter().enumerate().any(|(b, blk)| {
            reached[b]
                && blk
                    .body
                    .iter()
                    .any(|&id| matches!(self.insts[id as usize].op, Op::Select(V::Inst(_), _, _)))
        });
        if !has_select {
            return stats;
        }

        let n = self.insts.len();
        let mut total_uses = vec![0u32; n];
        let mut def_block = vec![usize::MAX; n];
        let mut pos_in_block = vec![u32::MAX; n];
        let mut is_pure = vec![false; n];
        let mut child_head = vec![EMPTY_SLOT; n];
        let mut child_tail = vec![EMPTY_SLOT; n];
        let mut child_edges: Vec<(u32, u32)> = Vec::new();
        let mut has_select_in_block = vec![false; self.blocks.len()];

        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &p in &blk.phis {
                def_block[p as usize] = b;
            }
            for (pos, &id) in blk.body.iter().enumerate() {
                def_block[id as usize] = b;
                pos_in_block[id as usize] = pos as u32;
                is_pure[id as usize] = self.is_pure_lane_scalar_op(id);
            }
        }

        let mut push_child = |parent: u32, child: u32| {
            let e = child_edges.len() as u32;
            child_edges.push((child, EMPTY_SLOT));
            let p = parent as usize;
            if child_head[p] == EMPTY_SLOT {
                child_head[p] = e;
            } else {
                child_edges[child_tail[p] as usize].1 = e;
            }
            child_tail[p] = e;
        };

        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            let mut bump = |v: V| {
                if let V::Inst(id) = v {
                    total_uses[id as usize] = total_uses[id as usize].saturating_add(1);
                }
            };
            for &p in &blk.phis {
                for_each_operand(&self.insts[p as usize].op, &mut bump);
            }
            for &id in &blk.body {
                let idx = id as usize;
                for_each_operand(&self.insts[idx].op, &mut bump);
                match self.insts[idx].op {
                    Op::Select(V::Inst(_), _, _) => {
                        has_select_in_block[b] = true;
                    }
                    Op::Bin(Bin::And, a, b_op) if self.int_bits(self.insts[idx].ty) == Some(1) => {
                        if let V::Inst(ai) = a {
                            push_child(ai, id);
                        }
                        if let V::Inst(bi) = b_op
                            && V::Inst(bi) != a
                        {
                            push_child(bi, id);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(Term::CondBr(c, ..)) = blk.term {
                bump(c);
            }
        }

        let mut sel_gen = vec![0u32; n];
        let mut sel_head = vec![EMPTY_SLOT; n];
        let mut sel_tail = vec![EMPTY_SLOT; n];
        let mut sel_count = vec![0u32; n];
        let mut blk_stamp = 0u32;
        let mut blk_sel_nodes: Vec<(u32, u32)> = Vec::new();
        let mut blk_cond_order: Vec<u32> = Vec::new();

        let mut in_valid = vec![0u32; n];
        let mut rem_gen = vec![0u32; n];
        let mut rem_val = vec![0u32; n];
        let mut masked_gen = vec![0u32; n];
        let mut stamp = 0u32;
        let mut valid_cs: Vec<u32> = Vec::new();
        let mut bfs: Vec<(u32, u8)> = Vec::new();
        let mut queue: Vec<usize> = Vec::new();
        let mut replacements: Vec<Option<V>> = vec![None; n];
        let mut replaced_ids: Vec<u32> = Vec::new();

        for (blk_id, blk) in self.blocks.iter().enumerate() {
            if !reached[blk_id] || !has_select_in_block[blk_id] {
                continue;
            }
            blk_stamp = blk_stamp.wrapping_add(1);
            if blk_stamp == 0 {
                sel_gen.fill(0);
                blk_stamp = 1;
            }
            blk_sel_nodes.clear();
            blk_cond_order.clear();

            for &id in &blk.body {
                if let Op::Select(V::Inst(c), _, _) = self.insts[id as usize].op {
                    let ci = c as usize;
                    let node = blk_sel_nodes.len() as u32;
                    blk_sel_nodes.push((id, EMPTY_SLOT));
                    if sel_gen[ci] != blk_stamp {
                        sel_gen[ci] = blk_stamp;
                        sel_head[ci] = node;
                        sel_tail[ci] = node;
                        sel_count[ci] = 1;
                        blk_cond_order.push(c);
                    } else {
                        blk_sel_nodes[sel_tail[ci] as usize].1 = node;
                        sel_tail[ci] = node;
                        sel_count[ci] = sel_count[ci].saturating_add(1);
                    }
                }
            }

            let mut budget = blk
                .body
                .len()
                .saturating_mul(ELIDE_SELECT_WALK_BUDGET_PER_INST)
                .max(ELIDE_SELECT_MIN_BLOCK_BUDGET);
            let mut consume = || -> bool {
                if budget == 0 {
                    return false;
                }
                budget -= 1;
                stats.walk_steps += 1;
                true
            };

            for &c in &blk_cond_order {
                let ci = c as usize;
                let has_children = child_head[ci] != EMPTY_SLOT;
                if sel_count[ci] < 2 && !has_children {
                    continue;
                }
                stamp = stamp.wrapping_add(1);
                if stamp == 0 {
                    in_valid.fill(0);
                    rem_gen.fill(0);
                    masked_gen.fill(0);
                    stamp = 1;
                }
                valid_cs.clear();
                bfs.clear();
                bfs.push((c, 0));
                in_valid[ci] = stamp;
                valid_cs.push(c);
                let mut head = 0usize;
                let mut exhausted = false;
                while head < bfs.len() && valid_cs.len() < 64 {
                    let (cur, depth) = bfs[head];
                    head += 1;
                    if !consume() {
                        exhausted = true;
                        break;
                    }
                    if depth >= 4 {
                        continue;
                    }
                    let mut edge = child_head[cur as usize];
                    while edge != EMPTY_SLOT {
                        if valid_cs.len() >= 64 {
                            break;
                        }
                        if !consume() {
                            exhausted = true;
                            break;
                        }
                        let (k, next_edge) = child_edges[edge as usize];
                        if in_valid[k as usize] != stamp {
                            in_valid[k as usize] = stamp;
                            valid_cs.push(k);
                            bfs.push((k, depth + 1));
                        }
                        edge = next_edge;
                    }
                    if exhausted {
                        break;
                    }
                }
                if exhausted {
                    stats.budget_exhausted_blocks += 1;
                    break;
                }

                queue.clear();
                let first_sid = blk_sel_nodes[sel_head[ci] as usize].0;
                let min_pos = pos_in_block[first_sid as usize];
                let dec_use = |op_id: usize,
                               def_block: &[usize],
                               pos_in_block: &[u32],
                               blk_id: usize,
                               min_pos: u32,
                               is_pure: &[bool],
                               total_uses: &[u32],
                               rem_gen: &mut [u32],
                               rem_val: &mut [u32],
                               masked_gen: &mut [u32],
                               queue: &mut Vec<usize>,
                               stamp: u32| {
                    let op_pos = pos_in_block[op_id];
                    if def_block[op_id] != blk_id
                        || op_pos < min_pos
                        || !is_pure[op_id]
                        || total_uses[op_id] == 0
                    {
                        return;
                    }
                    if rem_gen[op_id] != stamp {
                        rem_gen[op_id] = stamp;
                        rem_val[op_id] = total_uses[op_id];
                    }
                    if rem_val[op_id] > 0 {
                        rem_val[op_id] -= 1;
                        if rem_val[op_id] == 0 && masked_gen[op_id] != stamp {
                            masked_gen[op_id] = stamp;
                            if op_pos > min_pos {
                                queue.push(op_id);
                            }
                        }
                    }
                };

                'seed: for &uc in &valid_cs {
                    let uci = uc as usize;
                    if sel_gen[uci] != blk_stamp {
                        continue;
                    }
                    let mut node = sel_head[uci];
                    while node != EMPTY_SLOT {
                        if !consume() {
                            exhausted = true;
                            break 'seed;
                        }
                        let (sid, next_node) = blk_sel_nodes[node as usize];
                        if let Op::Select(_, V::Inst(t_id), _) = self.insts[sid as usize].op {
                            dec_use(
                                t_id as usize,
                                &def_block,
                                &pos_in_block,
                                blk_id,
                                min_pos,
                                &is_pure,
                                &total_uses,
                                &mut rem_gen,
                                &mut rem_val,
                                &mut masked_gen,
                                &mut queue,
                                stamp,
                            );
                        }
                        node = next_node;
                    }
                }
                if exhausted {
                    stats.budget_exhausted_blocks += 1;
                    break;
                }

                while let Some(u) = queue.pop() {
                    if !consume() {
                        exhausted = true;
                        break;
                    }
                    match &self.insts[u].op {
                        Op::Select(uc, _, uf)
                            if matches!(*uc, V::Inst(k) if in_valid[k as usize] == stamp) =>
                        {
                            if let V::Inst(k) = *uc {
                                dec_use(
                                    k as usize,
                                    &def_block,
                                    &pos_in_block,
                                    blk_id,
                                    min_pos,
                                    &is_pure,
                                    &total_uses,
                                    &mut rem_gen,
                                    &mut rem_val,
                                    &mut masked_gen,
                                    &mut queue,
                                    stamp,
                                );
                            }
                            if let V::Inst(fi) = *uf {
                                dec_use(
                                    fi as usize,
                                    &def_block,
                                    &pos_in_block,
                                    blk_id,
                                    min_pos,
                                    &is_pure,
                                    &total_uses,
                                    &mut rem_gen,
                                    &mut rem_val,
                                    &mut masked_gen,
                                    &mut queue,
                                    stamp,
                                );
                            }
                        }
                        op => {
                            for_each_operand(op, |v| {
                                if let V::Inst(op_id) = v {
                                    dec_use(
                                        op_id as usize,
                                        &def_block,
                                        &pos_in_block,
                                        blk_id,
                                        min_pos,
                                        &is_pure,
                                        &total_uses,
                                        &mut rem_gen,
                                        &mut rem_val,
                                        &mut masked_gen,
                                        &mut queue,
                                        stamp,
                                    );
                                }
                            });
                        }
                    }
                }
                if exhausted {
                    stats.budget_exhausted_blocks += 1;
                    break;
                }

                let mut node = sel_head[ci];
                while node != EMPTY_SLOT {
                    let (sid, next_node) = blk_sel_nodes[node as usize];
                    if masked_gen[sid as usize] == stamp
                        && let Op::Select(_, t, _) = self.insts[sid as usize].op
                        && replacements[sid as usize].is_none()
                    {
                        replacements[sid as usize] = Some(t);
                        replaced_ids.push(sid);
                    }
                    node = next_node;
                }
            }
        }

        if replaced_ids.is_empty() {
            return stats;
        }
        let mut resolved: Vec<Option<V>> = vec![None; n];
        let mut chain: Vec<u32> = Vec::new();
        for &start in &replaced_ids {
            if resolved[start as usize].is_some() {
                continue;
            }
            stamp = stamp.wrapping_add(1);
            if stamp == 0 {
                in_valid.fill(0);
                stamp = 1;
            }
            chain.clear();
            let mut cur = start;
            let target = loop {
                if let Some(done) = resolved[cur as usize] {
                    break done;
                }
                let Some(next) = replacements[cur as usize] else {
                    break V::Inst(cur);
                };
                if in_valid[cur as usize] == stamp {
                    break V::Inst(cur);
                }
                in_valid[cur as usize] = stamp;
                chain.push(cur);
                stats.resolve_steps += 1;
                match next {
                    V::Inst(nid) => cur = nid,
                    other => break other,
                }
            };
            for &id in &chain {
                resolved[id as usize] = Some(target);
            }
        }
        let resolve = |v: V| match v {
            V::Inst(id) => resolved[id as usize].unwrap_or(v),
            _ => v,
        };
        for blk in &self.blocks {
            for &p in &blk.phis {
                map_operands(&mut self.insts[p as usize].op, resolve);
            }
            for &id in &blk.body {
                map_operands(&mut self.insts[id as usize].op, resolve);
            }
        }
        for blk in &mut self.blocks {
            if let Some(Term::CondBr(c, ..)) = &mut blk.term {
                *c = resolve(*c);
            }
        }
        stats.changed = true;
        stats
    }

    /// Per function: what a call of it does.
    pub(super) fn effects(&self) -> Vec<Effect> {
        self.funcs.iter().map(effect).collect()
    }

    /// The blocks reached from the entry.
    pub(super) fn reached(&self) -> Vec<bool> {
        let mut seen = vec![false; self.blocks.len()];
        if self.blocks.is_empty() {
            return seen;
        }
        let mut stack = vec![0usize];
        seen[0] = true;
        while let Some(b) = stack.pop() {
            for &s in successors(self.blocks[b].term).iter() {
                if !seen[s] {
                    seen[s] = true;
                    stack.push(s);
                }
            }
        }
        seen
    }

    fn dominator_tree(&self) -> Tree {
        let n = self.blocks.len();
        let succs = |b: usize| successors(self.blocks[b].term);
        // Reverse postorder, as `write` lays the blocks out.
        let mut seen = vec![false; n];
        let mut post = Vec::new();
        let mut stack = vec![(0usize, 0usize)];
        seen[0] = true;
        while let Some(top) = stack.last_mut() {
            let (b, k) = *top;
            top.1 += 1;
            match succs(b).get(k) {
                Some(&s) if !seen[s] => {
                    seen[s] = true;
                    stack.push((s, 0));
                }
                Some(_) => {}
                None => {
                    post.push(b);
                    stack.pop();
                }
            }
        }
        post.reverse();
        let order = post;
        let mut number = vec![usize::MAX; n];
        for (k, &b) in order.iter().enumerate() {
            number[b] = k;
        }
        let mut preds = vec![Vec::new(); n];
        for &b in &order {
            for &s in succs(b).iter() {
                preds[s].push(b);
            }
        }
        // Immediate dominators (Cooper, Harvey and Kennedy's iteration).
        let mut idom = vec![usize::MAX; n];
        idom[0] = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &order[1..] {
                let mut new = usize::MAX;
                for &p in &preds[b] {
                    if idom[p] == usize::MAX {
                        continue;
                    }
                    if new == usize::MAX {
                        new = p;
                        continue;
                    }
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while number[x] > number[y] {
                            x = idom[x];
                        }
                        while number[y] > number[x] {
                            y = idom[y];
                        }
                    }
                    new = x;
                }
                if idom[b] != new {
                    idom[b] = new;
                    changed = true;
                }
            }
        }
        let mut children = vec![Vec::new(); n];
        for &b in &order[1..] {
            children[idom[b]].push(b);
        }
        let mut depth = vec![0usize; n];
        let mut dstack = vec![0usize];
        while let Some(b) = dstack.pop() {
            for &c in &children[b] {
                depth[c] = depth[b] + 1;
                dstack.push(c);
            }
        }
        Tree {
            order,
            children,
            preds,
            idom,
            depth,
        }
    }

    /// Notes that `v` (an i1) is `holds` in the block being walked, and what
    /// follows from it for the values `v` was made of.
    fn learn(&self, repl: &[Option<V>], v: V, holds: bool, facts: &mut Facts, depth: u32) {
        let v = resolve(repl, v);
        let V::Inst(i) = v else { return };
        if facts.bits[i as usize] != 0 {
            return;
        }
        facts.bits[i as usize] = if holds { 2 } else { 1 };
        facts.bits_undo.push(i);
        if depth == 0 {
            return;
        }
        match self.insts[i as usize].op {
            // Both terms of an `and` that holds hold; neither of an `or`
            // that does not.
            Op::Bin(Bin::And, a, b) if holds => {
                self.learn(repl, a, true, facts, depth - 1);
                self.learn(repl, b, true, facts, depth - 1);
            }
            Op::Bin(Bin::Or, a, b) if !holds => {
                self.learn(repl, a, false, facts, depth - 1);
                self.learn(repl, b, false, facts, depth - 1);
            }
            Op::Bin(Bin::Xor, a, b) => {
                let (a, b) = (resolve(repl, a), resolve(repl, b));
                let (x, k) = match (self.int_k(a), self.int_k(b)) {
                    (None, Some((1, k))) => (a, k),
                    (Some((1, k)), None) => (b, k),
                    _ => return,
                };
                self.learn(repl, x, holds != (k != 0), facts, depth - 1);
            }
            Op::Select(c, t, f) if self.int_bits(self.insts[i as usize].ty) == Some(1) => {
                let (c, t, f) = (resolve(repl, c), resolve(repl, t), resolve(repl, f));
                let is_bool_k = |val: V, expected: bool| {
                    matches!(self.int_k(val), Some((1, k)) if (k != 0) == expected)
                };
                match (is_bool_k(t, !holds), is_bool_k(f, !holds)) {
                    (true, false) => {
                        self.learn(repl, c, false, facts, depth - 1);
                        self.learn(repl, f, holds, facts, depth - 1);
                    }
                    (false, true) => {
                        self.learn(repl, c, true, facts, depth - 1);
                        self.learn(repl, t, holds, facts, depth - 1);
                    }
                    (false, false) => {
                        if t == f {
                            self.learn(repl, t, holds, facts, depth - 1);
                        } else if !holds && t == c {
                            self.learn(repl, c, false, facts, depth - 1);
                            self.learn(repl, f, false, facts, depth - 1);
                        } else if holds && f == c {
                            self.learn(repl, c, true, facts, depth - 1);
                            self.learn(repl, t, true, facts, depth - 1);
                        } else {
                            let want_op = if holds { Bin::And } else { Bin::Or };
                            let implied = |v: V| -> [Option<V>; 3] {
                                if let V::Inst(j) = v
                                    && let Op::Bin(op, x, y) = self.insts[j as usize].op
                                    && op == want_op
                                {
                                    [Some(v), Some(resolve(repl, x)), Some(resolve(repl, y))]
                                } else {
                                    [Some(v), None, None]
                                }
                            };
                            let ts = implied(t);
                            let fs = implied(f);
                            for tv in ts.into_iter().flatten() {
                                if fs.contains(&Some(tv)) {
                                    self.learn(repl, tv, holds, facts, depth - 1);
                                }
                            }
                        }
                    }
                    (true, true) => {}
                }
            }
            // The comparison itself and its opposite, both canonicalised so
            // flipped operands (`b > a` vs `a < b`) hit the same entry.
            Op::Cmp(p, a, b) => {
                let (a, b) = (resolve(repl, a), resolve(repl, b));
                for (key, val) in [
                    (canonical_cmp(p, a, b), holds),
                    (canonical_cmp(opposite(p), a, b), !holds),
                ] {
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        facts.compares.entry(key)
                    {
                        e.insert(val);
                        facts.compares_undo.push(key);
                    }
                }
            }
            _ => {}
        }
    }

    fn int_bits(&self, ty: Ty) -> Option<u32> {
        match self.types[ty.0 as usize] {
            TypeDef::Int(bits) => Some(bits),
            _ => None,
        }
    }

    /// Whether constant `v` (`from -> to`) can be bitcast without emitting an instruction.
    fn can_const_bitcast(&self, v: V, from: Ty, to: Ty) -> bool {
        let V::Const(c) = v else { return false };
        let Some(to_ty) = self.types.get(to.0 as usize) else {
            return false;
        };
        let to_float = matches!(to_ty, TypeDef::Float);
        let to_half = matches!(to_ty, TypeDef::Half);
        match self.consts.get(c as usize).map(|(_, k)| k) {
            Some(Const::Int(bits)) if to_float && self.int_bits(from) == Some(32) => {
                let b32 = *bits as u32;
                !((b32 & 0x7fc0_0000) == 0x7f80_0000 && (b32 & 0x003f_ffff) != 0)
            }
            Some(Const::Int(_)) if to_half && self.int_bits(from) == Some(16) => true,
            Some(Const::Float(_)) if self.int_bits(to) == Some(32) => true,
            Some(Const::Half(_)) if self.int_bits(to) == Some(16) => true,
            Some(Const::Undef) => true,
            _ => false,
        }
    }

    /// Whether `v` (`from -> to`) can be reinterpreted without emitting a bitcast instruction.
    fn can_free_bitcast(&self, v: V, from: Ty, to: Ty) -> bool {
        if let V::Inst(j) = v
            && let Op::Cast(Cast::Bitcast, z) = self.insts[j as usize].op
            && self.type_of(z) == to
        {
            return true;
        }
        self.can_const_bitcast(v, from, to)
    }

    /// Constant bitcast `from -> to` without emitting an instruction,
    /// rejecting signaling-NaN integer bit patterns into `f32`.
    fn const_bitcast(&mut self, v: V, from: Ty, to: Ty) -> Option<V> {
        let V::Const(c) = v else { return None };
        let to_ty = self.types.get(to.0 as usize)?;
        let to_float = matches!(to_ty, TypeDef::Float);
        let to_half = matches!(to_ty, TypeDef::Half);
        match self.consts.get(c as usize)?.1 {
            Const::Int(bits) if to_float && self.int_bits(from) == Some(32) => {
                let b32 = bits as u32;
                if (b32 & 0x7fc0_0000) == 0x7f80_0000 && (b32 & 0x003f_ffff) != 0 {
                    return None;
                }
                Some(self.f32(b32))
            }
            Const::Int(bits) if to_half && self.int_bits(from) == Some(16) => {
                Some(self.f16(bits as u16))
            }
            Const::Float(bits) if self.int_bits(to) == Some(32) => {
                Some(self.int_const(to, i64::from(bits as i32)))
            }
            Const::Half(bits) if self.int_bits(to) == Some(16) => {
                Some(self.int_const(to, i64::from(bits as i16)))
            }
            Const::Undef => Some(self.undef(to)),
            _ => None,
        }
    }

    /// Reinterprets `v` (`from -> to`) for free when `v` is an inverse bitcast
    /// from `to` or a bitcastable constant.
    fn free_bitcast(&mut self, v: V, from: Ty, to: Ty) -> Option<V> {
        if let V::Inst(j) = v
            && let Op::Cast(Cast::Bitcast, z) = self.insts[j as usize].op
            && self.type_of(z) == to
        {
            return Some(z);
        }
        self.const_bitcast(v, from, to)
    }

    /// An integer constant's width and value (the bits of that width).
    pub(crate) fn int_k(&self, v: V) -> Option<(u32, u64)> {
        let V::Const(i) = v else { return None };
        let (ty, Const::Int(x)) = &self.consts[i as usize] else {
            return None;
        };
        let bits = self.int_bits(*ty)?;
        Some((bits, *x as u64 & mask(bits)))
    }

    /// The constant `x` of the integer type `ty`, kept sign-extended as
    /// [`Module::i32`] and [`Module::bool`] keep theirs.
    fn k(&mut self, ty: Ty, bits: u32, x: u64) -> V {
        self.int_const(ty, signed(bits, x & mask(bits)))
    }

    /// The value instruction `i` is known to have without it, if any: a
    /// constant or an earlier value. May instead give `i` simpler operands
    /// (`changed` says so).
    fn simplify(&mut self, i: u32, changed: &mut bool) -> Option<V> {
        let ty = self.insts[i as usize].ty;
        match self.insts[i as usize].op {
            Op::Bin(op, a, b) => {
                // Floats: `x + 0.0`, `x * 1.0` and the like are not `x` for
                // every `x` (a negative zero, a signalling NaN).
                let bits = self.int_bits(ty)?;
                let (ka, kb) = (self.int_k(a).map(|k| k.1), self.int_k(b).map(|k| k.1));
                let all = mask(bits);
                if let (Some(x), Some(y)) = (ka, kb) {
                    // A shift by the width or more and a division by zero
                    // have no defined result: left as they are.
                    let amount = u32::try_from(y).ok().filter(|&y| y < bits);
                    let r = match op {
                        Bin::Add => x.wrapping_add(y),
                        Bin::Sub => x.wrapping_sub(y),
                        Bin::Mul => x.wrapping_mul(y),
                        Bin::And => x & y,
                        Bin::Or => x | y,
                        Bin::Xor => x ^ y,
                        Bin::Shl => x << amount?,
                        Bin::LShr => x >> amount?,
                        Bin::AShr => (signed(bits, x) >> amount?) as u64,
                        Bin::UDiv if y != 0 => x / y,
                        Bin::URem if y != 0 => x % y,
                        _ => return None,
                    };
                    return Some(self.k(ty, bits, r));
                }
                match (op, ka, kb) {
                    (
                        Bin::Add | Bin::Sub | Bin::Or | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr,
                        _,
                        Some(0),
                    ) => Some(a),
                    (Bin::Add | Bin::Or | Bin::Xor, Some(0), _) => Some(b),
                    (Bin::Mul | Bin::UDiv, _, Some(1)) => Some(a),
                    (Bin::Mul, Some(1), _) => Some(b),
                    (Bin::Mul | Bin::And, _, Some(0)) => Some(b),
                    (Bin::Mul | Bin::And, Some(0), _) => Some(a),
                    (Bin::And, _, Some(m)) if m == all => Some(a),
                    (Bin::And, Some(m), _) if m == all => Some(b),
                    (Bin::Or, _, Some(m)) if m == all => Some(b),
                    (Bin::Or, Some(m), _) if m == all => Some(a),
                    (Bin::And | Bin::Or, _, _) if a == b => Some(a),
                    (Bin::LShr, _, Some(sh)) if sh > 0 && sh < u64::from(bits) => {
                        // Extracting the upper half of a packed pair `lo | (hi << 16)` where
                        // `lo` fits strictly in the lower `sh` bits gives `hi` directly when
                        // `hi` already fits in `bits - sh` bits.
                        let sh32 = sh as u32;
                        let fits_below = |v: V, width: u32| -> bool {
                            let limit = mask(width);
                            if let Some((_, k)) = self.int_k(v) {
                                return k <= limit;
                            }
                            let V::Inst(idx) = v else { return false };
                            match self.insts[idx as usize].op {
                                Op::Cast(Cast::ZExt, inner) => {
                                    self.int_bits(self.type_of(inner)).is_some_and(|w| w <= width)
                                }
                                Op::Bin(Bin::And, lhs, rhs) => {
                                    self.int_k(lhs).is_some_and(|(_, k)| k <= limit)
                                        || self.int_k(rhs).is_some_and(|(_, k)| k <= limit)
                                }
                                _ => false,
                            }
                        };
                        if let V::Inst(oi) = a
                            && let Op::Bin(Bin::Or, x, y) = self.insts[oi as usize].op
                        {
                            let check_pair = |lo: V, hi: V| -> Option<V> {
                                if !fits_below(lo, sh32) {
                                    return None;
                                }
                                let V::Inst(si) = hi else { return None };
                                let Op::Bin(Bin::Shl, val, s) = self.insts[si as usize].op else {
                                    return None;
                                };
                                (self.int_k(s).is_some_and(|(_, k)| k == sh)
                                    && fits_below(val, bits - sh32))
                                .then_some(val)
                            };
                            if let Some(v) = check_pair(x, y).or_else(|| check_pair(y, x)) {
                                return Some(v);
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            Op::Cmp(p, a, b) if p <= pred::TRUE => {
                // Two float constants compare one way (`v_mul_legacy` asks
                // whether its constant factor is zero).
                let (V::Const(x), V::Const(y)) = (a, b) else {
                    return None;
                };
                let (Const::Float(x), Const::Float(y)) =
                    (&self.consts[x as usize].1, &self.consts[y as usize].1)
                else {
                    return None;
                };
                let (x, y) = (f32::from_bits(*x), f32::from_bits(*y));
                let unordered = x.is_nan() || y.is_nan();
                // Bits 0-2 of a predicate: equal, greater, less; bit 3:
                // or unordered.
                let holds = if unordered {
                    p & 8 != 0
                } else {
                    (p & 1 != 0 && x == y) || (p & 2 != 0 && x > y) || (p & 4 != 0 && x < y)
                };
                Some(self.bool(holds))
            }
            Op::Cmp(p, a, b) => {
                if !(pred::EQ..=pred::SLE).contains(&p) {
                    return None;
                }
                let holds = |x: u64, y: u64, bits: u32| {
                    let (sx, sy) = (signed(bits, x), signed(bits, y));
                    match p {
                        pred::EQ => x == y,
                        pred::NE => x != y,
                        pred::IUGT => x > y,
                        pred::IUGE => x >= y,
                        pred::IULT => x < y,
                        pred::IULE => x <= y,
                        pred::SGT => sx > sy,
                        pred::SGE => sx >= sy,
                        pred::SLT => sx < sy,
                        _ => sx <= sy,
                    }
                };
                if let (Some((bits, x)), Some((_, y))) = (self.int_k(a), self.int_k(b)) {
                    return Some(self.bool(holds(x, y, bits)));
                }
                if a == b {
                    return Some(self.bool(holds(0, 0, 32)));
                }
                // A bit widened and tested again is the bit.
                if p == pred::NE
                    && self.int_k(b).is_some_and(|k| k.1 == 0)
                    && let V::Inst(z) = a
                    && let Op::Cast(Cast::ZExt, x) = self.insts[z as usize].op
                    && self.type_of(x) == ty
                {
                    return Some(x);
                }
                None
            }
            Op::Select(c, mut t, mut f) => {
                if let Some((_, c)) = self.int_k(c) {
                    return Some(if c != 0 { t } else { f });
                }
                // Under the same condition an inner select is one of its
                // operands (two guarded writes of one register in a row).
                let mut inner = false;
                while let V::Inst(x) = t
                    && let Op::Select(c2, t2, _) = self.insts[x as usize].op
                    && c2 == c
                {
                    (t, inner) = (t2, true);
                }
                while let V::Inst(x) = f
                    && let Op::Select(c2, _, f2) = self.insts[x as usize].op
                    && c2 == c
                {
                    (f, inner) = (f2, true);
                }
                if t == f {
                    return Some(t);
                }
                if self.int_bits(ty) == Some(1)
                    && self.int_k(t).is_some_and(|k| k.1 == 1)
                    && self.int_k(f).is_some_and(|k| k.1 == 0)
                {
                    return Some(c);
                }
                if inner {
                    self.insts[i as usize].op = Op::Select(c, t, f);
                    *changed = true;
                }
                None
            }
            Op::Cast(op, x) => {
                let from = self.type_of(x);
                let through = match x {
                    V::Inst(y) => match self.insts[y as usize].op {
                        Op::Cast(op2, z) => Some((op2, z)),
                        _ => None,
                    },
                    _ => None,
                };
                match op {
                    Cast::Bitcast => {
                        if from == ty {
                            return Some(x);
                        }
                        // There and back: the bits are the same.
                        if let Some((Cast::Bitcast, z)) = through
                            && self.type_of(z) == ty
                        {
                            return Some(z);
                        }
                        let is_i32_f32_pair = (self.int_bits(from) == Some(32)
                            && self.types[ty.0 as usize] == TypeDef::Float)
                            || (self.types[from.0 as usize] == TypeDef::Float
                                && self.int_bits(ty) == Some(32));
                        if is_i32_f32_pair
                            && let V::Inst(s) = x
                            && let Op::Select(c, a, b) = self.insts[s as usize].op
                            && self.can_free_bitcast(a, from, ty)
                            && self.can_free_bitcast(b, from, ty)
                        {
                            let a2 = self.free_bitcast(a, from, ty).expect("pre-checked a");
                            let b2 = self.free_bitcast(b, from, ty).expect("pre-checked b");
                            self.insts[i as usize].op = Op::Select(c, a2, b2);
                            *changed = true;
                            return None;
                        }
                        self.const_bitcast(x, from, ty)
                    }
                    Cast::ZExt | Cast::SExt | Cast::Trunc => {
                        let to = self.int_bits(ty)?;
                        if let Some((bits, k)) = self.int_k(x) {
                            let k = if op == Cast::SExt {
                                signed(bits, k) as u64
                            } else {
                                k
                            };
                            return Some(self.k(ty, to, k));
                        }
                        // Widened and narrowed again.
                        if op == Cast::Trunc
                            && let Some((Cast::ZExt | Cast::SExt, z)) = through
                            && self.type_of(z) == ty
                        {
                            return Some(z);
                        }
                        // Truncating a packed pair `lo | (hi << k)` (with `k >= to`) or a value
                        // masked with all low `to` bits set preserves only `lo`.
                        if op == Cast::Trunc
                            && let V::Inst(y) = x
                        {
                            let to_mask = mask(to);
                            let inner = match self.insts[y as usize].op {
                                Op::Bin(Bin::And, v, m)
                                    if self.int_k(m).is_some_and(|(_, k)| k & to_mask == to_mask) =>
                                {
                                    Some(v)
                                }
                                Op::Bin(Bin::And, m, v)
                                    if self.int_k(m).is_some_and(|(_, k)| k & to_mask == to_mask) =>
                                {
                                    Some(v)
                                }
                                Op::Bin(Bin::Or, a, b) => {
                                    let high_only = |v: V| -> bool {
                                        let V::Inst(si) = v else { return false };
                                        let Op::Bin(Bin::Shl, _, s) = self.insts[si as usize].op else {
                                            return false;
                                        };
                                        self.int_k(s).is_some_and(|(_, k)| k >= u64::from(to))
                                    };
                                    if high_only(b) {
                                        Some(a)
                                    } else if high_only(a) {
                                        Some(b)
                                    } else {
                                        None
                                    }
                                }
                                _ => None,
                            };
                            if let Some(inner) = inner {
                                if let V::Inst(z) = inner
                                    && let Op::Cast(Cast::ZExt | Cast::SExt, src) = self.insts[z as usize].op
                                    && self.type_of(src) == ty
                                {
                                    return Some(src);
                                }
                                self.insts[i as usize].op = Op::Cast(Cast::Trunc, inner);
                                *changed = true;
                                return None;
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether a `dx.op.*` name and arguments represent a pure value-only math
    /// intrinsic safe to execute speculatively (never accesses descriptors,
    /// resources, inputs, memory, or neighbor quad lanes, and never traps on
    /// any bit pattern).
    pub(super) fn is_speculatable_pure_call(&self, name: &str, args: &[V]) -> bool {
        let base = name.split('.').next().unwrap_or(name);
        if base == "unary" {
            // Allow only pure per-lane math opcodes (6..=30); screen
            // derivatives (`DerivCoarseX/Y` = 83..=84, `DerivFineX/Y` = 85..=86)
            // read neighbor quad lanes and must not unwrap guarded operands.
            let Some(&V::Const(c)) = args.first() else {
                return false;
            };
            return matches!(
                self.consts.get(c as usize),
                Some((_, Const::Int(op))) if (6..=30).contains(op)
            );
        }
        matches!(
            base,
            "unaryBits"
                | "binary"
                | "tertiary"
                | "quaternary"
                | "isSpecialFloat"
                | "legacyF16ToF32"
                | "legacyF32ToF16"
                | "bitcastI16toF16"
                | "bitcastF16toI16"
                | "makeDouble"
                | "splitDouble"
                | "dot2AddHalf"
                | "dot2"
                | "dot3"
                | "dot4"
        )
    }

    /// What kind of instruction `i` is for merging.
    pub(super) fn class(&self, effects: &[Effect], i: u32) -> Effect {
        match &self.insts[i as usize].op {
            Op::Bin(..)
            | Op::Cast(..)
            | Op::Cmp(..)
            | Op::Select(..)
            | Op::Extract(..)
            | Op::Gep(..) => Effect::Pure,
            Op::Load(p) => {
                // A constant table reads the same whatever is stored.
                let base = match *p {
                    V::Inst(g) => match &self.insts[g as usize].op {
                        Op::Gep(_, base, _) => *base,
                        _ => *p,
                    },
                    _ => *p,
                };
                match base {
                    V::Global(g) if self.globals[g as usize].init.is_some() => Effect::Pure,
                    _ => Effect::Reads,
                }
            }
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => Effect::Writes,
            Op::Phi(_) => Effect::Lanes,
            Op::Call(f, _) => effects[*f as usize],
        }
    }

    /// Whether instruction `i` is a pure operation whose value is the same
    /// wherever it runs, and which does not trap on a value a branch
    /// excluded: [`HANDLE_HOIST`] moves the instructions a handle's index is made
    /// from above the branches that make it, so they run on paths that
    /// never reached them.
    fn hoistable_index(&self, i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Bin(Bin::UDiv | Bin::SDiv | Bin::URem, _, _) => false,
            // A shift by the width or more has no defined result.
            Op::Bin(Bin::Shl | Bin::LShr | Bin::AShr, _, amount) => self
                .int_k(*amount)
                .zip(self.int_bits(self.insts[i as usize].ty))
                .is_some_and(|((_, k), bits)| k < u64::from(bits)),
            Op::Bin(..) | Op::Cast(..) | Op::Extract(..) => true,
            Op::Call(f, args) => {
                let full = self.funcs[*f as usize].name.as_str();
                let name = full.strip_prefix("dx.op.").unwrap_or(full);
                match name {
                    // A constant row does not prove that the CBV is accessible
                    // above the branch or loop guard protecting the load.
                    name if name.starts_with("cbufferLoadLegacy") => false,
                    name if name.starts_with("createHandleForLib")
                        || name == "createHandleFromBinding" =>
                    {
                        true
                    }
                    // `IMax`, `IMin`, `UMax`, `UMin` (37-40): the clamps of
                    // a heap index.
                    "binary.i32" => args
                        .first()
                        .and_then(|&op| self.int_k(op))
                        .is_some_and(|(_, op)| matches!(op, 37..=40)),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// [`HANDLE_HOIST`]: the [`HandleSig`] of `v`, looking through at most
    /// `rem_depth` instructions [`Self::hoistable_index`] takes.
    fn handle_sig(
        &self,
        v: V,
        rem_depth: u8,
        memo: &mut [Option<HandleSig>],
        remaining: &mut usize,
    ) -> Option<HandleSig> {
        if let V::Inst(op) = v
            && rem_depth > 0
            && self.hoistable_index(op)
        {
            if let Some(cached) = &memo[op as usize] {
                *remaining = remaining.checked_sub(cached.nodes())?;
                return Some(cached.clone());
            }
            let sig = self.inst_handle_sig_bounded(op, rem_depth - 1, memo, remaining)?;
            memo[op as usize] = Some(sig.clone());
            return Some(sig);
        }
        *remaining = remaining.checked_sub(1)?;
        Some(match v {
            V::Global(g) => HandleSig::Global(g),
            V::Func(f) => HandleSig::Func(f),
            V::Const(c) => match self.int_k(v) {
                Some((bits, k)) => HandleSig::Int(bits, k),
                None => HandleSig::Const(c),
            },
            V::Inst(op) => HandleSig::Inst(op),
        })
    }

    /// [`HANDLE_HOIST`]: the [`HandleSig`] of instruction `i` itself.
    fn inst_handle_sig(
        &self,
        i: u32,
        rem_depth: u8,
        memo: &mut [Option<HandleSig>],
    ) -> Option<HandleSig> {
        // A shared index DAG can expand exponentially even at a fixed recursion
        // depth. Charge cached subtrees too, before cloning them.
        self.inst_handle_sig_bounded(i, rem_depth, memo, &mut 256)
    }

    fn inst_handle_sig_bounded(
        &self,
        i: u32,
        rem_depth: u8,
        memo: &mut [Option<HandleSig>],
        remaining: &mut usize,
    ) -> Option<HandleSig> {
        *remaining = remaining.checked_sub(1)?;
        let inst = &self.insts[i as usize];
        Some(match &inst.op {
            Op::Bin(op, a, b) => {
                let mut sa = self.handle_sig(*a, rem_depth, memo, remaining)?;
                let mut sb = self.handle_sig(*b, rem_depth, memo, remaining)?;
                let commutes = matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                    && self.int_bits(inst.ty).is_some();
                if commutes && sb < sa {
                    std::mem::swap(&mut sa, &mut sb);
                }
                HandleSig::Bin(*op as u8, inst.ty, Box::new(sa), Box::new(sb))
            }
            Op::Cast(op, a) => {
                let sa = self.handle_sig(*a, rem_depth, memo, remaining)?;
                HandleSig::Cast(*op as u8, inst.ty, Box::new(sa))
            }
            Op::Extract(a, n) => {
                let sa = self.handle_sig(*a, rem_depth, memo, remaining)?;
                HandleSig::Extract(Box::new(sa), *n)
            }
            Op::Call(f, args) => {
                let mut sargs = Vec::with_capacity(args.len());
                for &a in args {
                    sargs.push(self.handle_sig(a, rem_depth, memo, remaining)?);
                }
                HandleSig::Call(*f, sargs)
            }
            _ => return None,
        })
    }

    /// [`HANDLE_HOIST`]: the greatest dominator-tree depth of the blocks that make
    /// the values `v` is made from, looking through at most `rem_depth`
    /// instructions [`Self::hoistable_index`] takes (`None`: one is made in
    /// a block not reached).
    fn min_handle_depth(
        &self,
        v: V,
        rem_depth: u8,
        def_block: &[usize],
        depth: &[usize],
        memo: &mut [Option<Option<usize>>],
    ) -> Option<usize> {
        let V::Inst(op) = v else {
            return Some(0);
        };
        let b = def_block[op as usize];
        if b == usize::MAX {
            return None;
        }
        if rem_depth == 0 || !self.hoistable_index(op) {
            return Some(depth[b]);
        }
        if let Some(cached) = memo[op as usize] {
            return cached;
        }
        let mut need = Some(0usize);
        for_each_operand(&self.insts[op as usize].op, |child| {
            let Some(cur) = need else { return };
            need = self
                .min_handle_depth(child, rem_depth - 1, def_block, depth, memo)
                .map(|d| cur.max(d));
        });
        memo[op as usize] = Some(need);
        need
    }

    /// [`HANDLE_HOIST`]: moves a `dx.op.createHandleFromHeap` of a uniform index,
    /// its `dx.op.annotateHandle` and the instructions its index is made
    /// from (those [`Self::hoistable_index`] takes) up the dominator tree:
    /// out of the natural loops whose blocks make none of the values it is
    /// made from, and, where several blocks make the same handle, to their
    /// nearest common dominator. Returns whether anything moved.
    fn hoist_handles(&mut self) -> bool {
        if self.blocks.len() <= 1 {
            return false;
        }
        let Some(heap) = self
            .funcs
            .iter()
            .position(|f| f.name == "dx.op.createHandleFromHeap")
        else {
            return false;
        };
        let heap = heap as u32;
        let annotate = self.funcs.iter().position(|f| f.name == "dx.op.annotateHandle");
        // A heap handle whose index is uniform (`nonUniformIndex` false).
        let uniform = |m: &Self, i: u32| {
            matches!(&m.insts[i as usize].op, Op::Call(f, args)
                if *f == heap && args.len() >= 4 && m.int_k(args[3]).is_some_and(|(_, k)| k == 0))
        };
        if !self
            .blocks
            .iter()
            .any(|b| b.body.iter().any(|&i| uniform(self, i)))
        {
            return false;
        }
        let tree = self.dominator_tree();
        let n = self.blocks.len();
        let mut depth = vec![0usize; n];
        let mut stack = vec![0usize];
        while let Some(b) = stack.pop() {
            for &c in &tree.children[b] {
                depth[c] = depth[b] + 1;
                stack.push(c);
            }
        }
        let mut def_block = vec![usize::MAX; self.insts.len()];
        for &b in &tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                def_block[i as usize] = b;
            }
        }
        // Natural loops: per header, the blocks of its back edges' loops.
        let mut loops: Vec<(usize, Vec<bool>)> = Vec::new();
        for &b in &tree.order {
            for &h in successors(self.blocks[b].term).iter() {
                if !dominates(&tree.idom, h, b) {
                    continue;
                }
                let at = match loops.iter().position(|l| l.0 == h) {
                    Some(at) => at,
                    None => {
                        let mut blocks = vec![false; n];
                        blocks[h] = true;
                        loops.push((h, blocks));
                        loops.len() - 1
                    }
                };
                let mut lstack = vec![b];
                while let Some(x) = lstack.pop() {
                    if !loops[at].1[x] {
                        loops[at].1[x] = true;
                        lstack.extend(tree.preds[x].iter().copied());
                    }
                }
            }
        }
        let common = |mut a: usize, mut b: usize| {
            while depth[a] > depth[b] {
                a = tree.idom[a];
            }
            while depth[b] > depth[a] {
                b = tree.idom[b];
            }
            while a != b {
                a = tree.idom[a];
                b = tree.idom[b];
            }
            a
        };

        let mut handles: Vec<(u32, usize, HandleSig)> = Vec::new();
        let mut groups: FxHashMap<HandleSig, usize> = FxHashMap::default();
        let mut sig_memo: Vec<Option<HandleSig>> = vec![None; self.insts.len()];
        for &b in &tree.order {
            for &i in &self.blocks[b].body {
                if uniform(self, i)
                    && let Some(sig) = self.inst_handle_sig(i, 16, &mut sig_memo)
                {
                    groups
                        .entry(sig.clone())
                        .and_modify(|dom| *dom = common(*dom, b))
                        .or_insert(b);
                    handles.push((i, b, sig));
                }
            }
        }
        if handles.is_empty() {
            return false;
        }

        let mut depth_memo: Vec<Option<Option<usize>>> = vec![None; self.insts.len()];
        let handle_min_depth = |h: u32, memo: &mut [Option<Option<usize>>]| -> Option<usize> {
            let mut need = Some(0usize);
            for_each_operand(&self.insts[h as usize].op, |child| {
                let Some(cur) = need else { return };
                need = self
                    .min_handle_depth(child, 16, &def_block, &depth, memo)
                    .map(|d| cur.max(d));
            });
            need
        };

        // Per instruction: the block it is to move to, the shallowest so far.
        let mut goals: Vec<Option<usize>> = vec![None; self.insts.len()];
        let mut work: Vec<u32> = Vec::new();
        let tighten = |goals: &mut [Option<usize>], inst: u32, cand: usize| -> bool {
            match goals[inst as usize] {
                Some(old) if depth[cand] >= depth[old] => false,
                _ => {
                    goals[inst as usize] = Some(cand);
                    true
                }
            }
        };

        for (h, b, sig) in handles {
            let Some(min_d) = handle_min_depth(h, &mut depth_memo) else {
                continue;
            };
            let mut goal: Option<usize> = None;
            // The same handle made in other blocks: their common dominator,
            // where every value it is made from is already made.
            if let Some(&lca) = groups.get(&sig)
                && min_d <= depth[lca]
                && depth[lca] < depth[b]
            {
                goal = Some(lca);
            }
            // Out of every loop whose blocks make none of its values.
            for (header, in_loop) in &loops {
                if !in_loop[b] || *header == 0 {
                    continue;
                }
                let exit_dom = tree.idom[*header];
                if exit_dom != usize::MAX
                    && min_d <= depth[exit_dom]
                    && depth[exit_dom] < depth[b]
                    && goal.is_none_or(|g| depth[exit_dom] < depth[g])
                {
                    goal = Some(exit_dom);
                }
            }
            if let Some(g) = goal
                && tighten(&mut goals, h, g)
            {
                work.push(h);
            }
        }
        if work.is_empty() {
            return false;
        }
        // A moved handle's annotation goes with it.
        if let Some(annotate) = annotate {
            for &b in &tree.order {
                for &i in &self.blocks[b].body {
                    if let Op::Call(f, args) = &self.insts[i as usize].op
                        && *f as usize == annotate
                        && let Some(&V::Inst(h)) = args.get(1)
                        && let Some(g) = goals[h as usize]
                    {
                        tighten(&mut goals, i, g);
                    }
                }
            }
        }
        // And the instructions its index is made from.
        while let Some(i) = work.pop() {
            let Some(g) = goals[i as usize] else { continue };
            for_each_operand(&self.insts[i as usize].op, |v| {
                let V::Inst(op) = v else { return };
                if def_block[op as usize] == usize::MAX || !self.hoistable_index(op) {
                    return;
                }
                if tighten(&mut goals, op, g) {
                    work.push(op);
                }
            });
        }
        // Dominators first, each block's body in order: an operand moves to
        // its block before the instruction that reads it. An instruction
        // goes no higher than the deepest block an operand of it is made in.
        let mut moved = false;
        for &b in &tree.order {
            if b == 0 {
                continue;
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut kept = Vec::with_capacity(body.len());
            for i in body {
                let Some(mut target) = goals[i as usize] else {
                    kept.push(i);
                    continue;
                };
                let mut ok = true;
                for_each_operand(&self.insts[i as usize].op, |v| {
                    let V::Inst(op) = v else { return };
                    match def_block[op as usize] {
                        usize::MAX => ok = false,
                        ob if depth[ob] > depth[target] => target = ob,
                        _ => {}
                    }
                });
                if !ok
                    || target == b
                    || depth[target] >= depth[b]
                    || !dominates(&tree.idom, target, b)
                {
                    kept.push(i);
                    continue;
                }
                self.blocks[target].body.push(i);
                def_block[i as usize] = target;
                moved = true;
            }
            self.blocks[b].body = kept;
        }
        moved
    }

    /// [`LICM`]: whether `p` points into a constant table, through any chain
    /// of GEPs.
    fn in_constant_table(&self, mut p: V) -> bool {
        for _ in 0..=self.insts.len() {
            match p {
                V::Global(g) => return self.globals[g as usize].init.is_some(),
                V::Inst(i) => match &self.insts[i as usize].op {
                    Op::Gep(_, base, _) => p = *base,
                    _ => return false,
                },
                _ => return false,
            }
        }
        false
    }

    /// [`LICM`]: whether `p` points at a scalar of type `ty` in a constant
    /// table through GEPs of constant indices, each inside the array or
    /// structure it indexes: a read of it cannot fault wherever it runs.
    fn in_bounds_constant(&self, mut p: V, ty: Ty) -> bool {
        let mut hops: Vec<(Ty, Ty, &[V])> = Vec::new();
        let mut table = None;
        for _ in 0..=self.insts.len() {
            match p {
                V::Global(g) => {
                    table = Some(g);
                    break;
                }
                V::Inst(i) => {
                    let Op::Gep(source, base, idx) = &self.insts[i as usize].op else {
                        return false;
                    };
                    hops.push((*source, self.insts[i as usize].ty, idx));
                    p = *base;
                }
                _ => return false,
            }
        }
        let Some(g) = table else { return false };
        let global = &self.globals[g as usize];
        if global.init.is_none() {
            return false;
        }
        let mut cur = global.ty;
        let mut at: Option<(i128, u32)> = None;
        for (source, result, idx) in hops.into_iter().rev() {
            if source != cur || idx.is_empty() {
                return false;
            }
            let mut k = Vec::with_capacity(idx.len());
            for &ix in idx {
                match self.int_k(ix) {
                    Some((bits, x)) if bits != 0 => k.push(i128::from(signed(bits, x))),
                    _ => return false,
                }
            }
            if k[0] != 0 {
                let Some((pos, len)) = &mut at else { return false };
                *pos += k[0];
                if *pos < 0 || *pos >= i128::from(*len) {
                    return false;
                }
            }
            for &s in &k[1..] {
                match &self.types[cur.0 as usize] {
                    TypeDef::Array(len, elem) if (0..i128::from(*len)).contains(&s) => {
                        at = Some((s, *len));
                        cur = *elem;
                    }
                    TypeDef::Struct(_, fields) if (0..fields.len() as i128).contains(&s) => {
                        at = None;
                        cur = fields[s as usize];
                    }
                    _ => return false,
                }
            }
            if !matches!(self.types[result.0 as usize], TypeDef::Ptr(to, space)
                if to == cur && space == global.space)
            {
                return false;
            }
        }
        cur == ty
            && matches!(
                self.types[cur.0 as usize],
                TypeDef::Int(_) | TypeDef::Float | TypeDef::Double | TypeDef::Ptr(..)
            )
    }

    /// [`LICM`]: whether `h` is a handle of a view the program cannot write
    /// through (a shader resource or constant buffer view), and not one of
    /// the title's memory ([`SLOT_MEMORY`]).
    fn read_only_handle(&self, h: V) -> bool {
        let V::Inst(id) = h else { return false };
        let Op::Call(f, args) = &self.insts[id as usize].op else {
            return false;
        };
        let field = |c: V, n: usize| match c {
            V::Const(c) => match &self.consts[c as usize].1 {
                Const::Aggregate(fields) => {
                    fields.get(n).and_then(|&x| self.int_k(V::Const(x))).map(|(_, x)| x)
                }
                _ => None,
            },
            _ => None,
        };
        match self.funcs[*f as usize].name.as_str() {
            "dx.op.annotateHandle" => {
                let (Some(&inner), Some(&props)) = (args.get(1), args.get(2)) else {
                    return false;
                };
                if !field(props, 0).is_some_and(|k| k & 0x7000 == 0 && (1..=13).contains(&(k & 0xff)))
                {
                    return false;
                }
                match inner {
                    V::Inst(i) if matches!(&self.insts[i as usize].op, Op::Call(g, _)
                        if self.funcs[*g as usize].name == "dx.op.createHandleFromBinding") =>
                    {
                        self.read_only_handle(inner)
                    }
                    _ => false,
                }
            }
            "dx.op.createHandleFromBinding" => {
                let Some(&bind) = args.get(1) else { return false };
                let memory = u64::from(SLOT_MEMORY);
                matches!(field(bind, 3), Some(0 | 2))
                    && !(field(bind, 2) == Some(u64::from(ROOT_CBV_SPACE))
                        && field(bind, 0).is_some_and(|first| first <= memory)
                        && field(bind, 1).is_some_and(|last| memory <= last))
            }
            _ => false,
        }
    }

    /// [`LICM`]: whether instruction `i` of a loop may move out of it, its
    /// operands computed before the loop. `every`: every entry into the loop
    /// runs it; `writes`: the loop writes memory or ends a lane's run.
    fn can_hoist(&self, effects: &[Effect], i: u32, every: bool, writes: bool) -> bool {
        let inst = &self.insts[i as usize];
        match &inst.op {
            Op::Bin(Bin::UDiv | Bin::URem, _, d) => self.int_k(*d).is_some_and(|(_, k)| k != 0),
            Op::Bin(Bin::SDiv, _, d) => {
                self.int_k(*d).is_some_and(|(bits, k)| k != 0 && signed(bits, k) != -1)
            }
            Op::Bin(..)
            | Op::Cast(..)
            | Op::Cmp(..)
            | Op::Select(..)
            | Op::Extract(..)
            | Op::Gep(..) => true,
            Op::Load(p) => {
                self.in_constant_table(*p) && (every || self.in_bounds_constant(*p, inst.ty))
            }
            Op::Call(f, args) => {
                let full = self.funcs[*f as usize].name.as_str();
                let name = full.strip_prefix("dx.op.").unwrap_or(full);
                match effects[*f as usize] {
                    Effect::Pure => {
                        every
                            || matches!(
                                name.split('.').next().unwrap_or(name),
                                "unary"
                                    | "unaryBits"
                                    | "binary"
                                    | "tertiary"
                                    | "quaternary"
                                    | "isSpecialFloat"
                                    | "legacyF16ToF32"
                                    | "legacyF32ToF16"
                                    | "bitcastI16toF16"
                                    | "bitcastF16toI16"
                                    | "makeDouble"
                                    | "splitDouble"
                                    | "dot2AddHalf"
                                    | "dot2"
                                    | "dot3"
                                    | "dot4"
                            )
                    }
                    Effect::Reads => {
                        every
                            && !writes
                            && (name.starts_with("cbufferLoad")
                                || ((name.starts_with("rawBufferLoad")
                                    || name.starts_with("bufferLoad")
                                    || name.starts_with("textureLoad"))
                                    && args.get(1).is_some_and(|&h| self.read_only_handle(h))))
                    }
                    Effect::Lanes | Effect::Writes => false,
                }
            }
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) | Op::Phi(_) => false,
        }
    }

    /// The natural loops, innermost (smallest) first; none headed by the
    /// entry, which no block can run before.
    fn natural_loops(&self, tree: &Tree) -> Vec<NaturalLoop> {
        let n = self.blocks.len();
        let mut latches = vec![Vec::new(); n];
        for &b in &tree.order {
            for &s in successors(self.blocks[b].term).iter() {
                if s != 0 && dominates(&tree.idom, s, b) {
                    latches[s].push(b);
                }
            }
        }
        let mut loops = Vec::new();
        for (header, latches) in latches.into_iter().enumerate() {
            if latches.is_empty() {
                continue;
            }
            let mut in_loop = vec![false; n];
            in_loop[header] = true;
            let mut work = Vec::new();
            for latch in latches {
                if !in_loop[latch] {
                    in_loop[latch] = true;
                    work.push(latch);
                }
            }
            while let Some(b) = work.pop() {
                for &p in &tree.preds[b] {
                    if !in_loop[p] {
                        in_loop[p] = true;
                        work.push(p);
                    }
                }
            }
            let size = in_loop.iter().filter(|&&x| x).count();
            loops.push(NaturalLoop { header, in_loop, size });
        }
        loops.sort_by_key(|l| (l.size, l.header));
        loops
    }

    /// [`LICM`]: a block of its own on the edge from `entry` (a conditional
    /// branch) into loop `cur`'s header, with the tree and the loops brought
    /// up to date.
    fn split_preheader(
        &mut self,
        entry: usize,
        header: usize,
        tree: &mut Tree,
        loops: &mut [NaturalLoop],
        cur: usize,
    ) -> usize {
        let ph = self.new_block();
        self.blocks[ph].term = Some(Term::Br(header));
        let Some(Term::CondBr(c, t, f)) = self.blocks[entry].term else {
            unreachable!("a preheader is split off a conditional branch only");
        };
        let t = if t == header { ph } else { t };
        let f = if f == header { ph } else { f };
        self.blocks[entry].term = Some(Term::CondBr(c, t, f));
        for n in 0..self.blocks[header].phis.len() {
            let p = self.blocks[header].phis[n];
            if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                for (_, from) in incoming {
                    if *from == entry {
                        *from = ph;
                    }
                }
            }
        }
        tree.idom.push(entry);
        tree.idom[header] = ph;
        tree.depth.push(tree.depth[entry] + 1);
        tree.preds.push(vec![entry]);
        for p in &mut tree.preds[header] {
            if *p == entry {
                *p = ph;
            }
        }
        tree.children.push(vec![header]);
        for c in &mut tree.children[entry] {
            if *c == header {
                *c = ph;
            }
        }
        if let Some(pos) = tree.order.iter().position(|&b| b == header) {
            tree.order.insert(pos, ph);
        }
        for (k, l) in loops.iter_mut().enumerate() {
            let outer = k != cur && l.in_loop[entry] && l.in_loop[header];
            l.in_loop.push(outer);
            l.size += usize::from(outer);
        }
        ph
    }

    /// [`LICM`]: moves the instructions of each natural loop (innermost
    /// first) whose operands are computed before the loop to a block run
    /// once just before its header. `cheap`: per header, the cheap
    /// instructions moved so far (capped at `cheap_cap`). `None` when the
    /// module has no loop; else whether anything moved.
    fn licm(
        &mut self,
        effects: &[Effect],
        cheap: &mut FxHashMap<usize, usize>,
        cheap_cap: usize,
    ) -> Option<bool> {
        if self.blocks.is_empty() {
            return None;
        }
        let mut tree = self.dominator_tree();
        let mut loops = self.natural_loops(&tree);
        if loops.is_empty() {
            return None;
        }
        let mut def_block = vec![usize::MAX; self.insts.len()];
        for &b in &tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                def_block[i as usize] = b;
            }
        }
        let ends_run = |m: &Self, i: u32| {
            matches!(m.insts[i as usize].op, Op::Call(f, _)
                if effects[f as usize] == Effect::Writes && may_end_lane(&m.funcs[f as usize]))
        };
        let mut moved = false;
        for cur in 0..loops.len() {
            let header = loops[cur].header;
            let mut outside = tree.preds[header].iter().copied().filter(|&p| !loops[cur].in_loop[p]);
            let (Some(entry), None) = (outside.next(), outside.next()) else {
                continue;
            };
            let mut preheader = match self.blocks[entry].term {
                Some(Term::Br(_)) => Some(entry),
                Some(Term::CondBr(_, t, f)) if (t == header) != (f == header) => None,
                _ => continue,
            };
            let mut every = vec![false; self.blocks.len()];
            let mut b = header;
            while !every[b] {
                every[b] = true;
                if self.blocks[b].body.iter().any(|&i| ends_run(self, i)) {
                    break;
                }
                match self.blocks[b].term {
                    Some(Term::Br(next)) if loops[cur].in_loop[next] && tree.preds[next] == [b] => {
                        b = next;
                    }
                    _ => break,
                }
            }
            let blocks: Vec<usize> =
                tree.order.iter().copied().filter(|&b| loops[cur].in_loop[b]).collect();
            let writes = blocks.iter().any(|&b| {
                self.blocks[b].body.iter().any(|&i| match &self.insts[i as usize].op {
                    Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
                    Op::Call(f, _) => effects[*f as usize] == Effect::Writes,
                    _ => false,
                })
            });
            let cheap = cheap.entry(header).or_insert(0);
            loop {
                let mut round = false;
                for &b in &blocks {
                    let mut runs = every[b];
                    let body = std::mem::take(&mut self.blocks[b].body);
                    let mut kept = Vec::with_capacity(body.len());
                    for i in body {
                        if ends_run(self, i) {
                            runs = false;
                        }
                        let costly = matches!(self.insts[i as usize].op, Op::Call(..) | Op::Load(..));
                        let above = preheader.unwrap_or(entry);
                        let mut invariant = true;
                        for_each_operand(&self.insts[i as usize].op, |v| {
                            if let V::Inst(op) = v {
                                let d = def_block[op as usize];
                                if d == usize::MAX
                                    || loops[cur].in_loop[d]
                                    || !dominates(&tree.idom, d, above)
                                {
                                    invariant = false;
                                }
                            }
                        });
                        if !(invariant
                            && (costly || *cheap < cheap_cap)
                            && self.can_hoist(effects, i, runs, writes))
                        {
                            kept.push(i);
                            continue;
                        }
                        if !costly {
                            *cheap += 1;
                        }
                        let ph = match preheader {
                            Some(ph) => ph,
                            None => {
                                let ph =
                                    self.split_preheader(entry, header, &mut tree, &mut loops, cur);
                                preheader = Some(ph);
                                ph
                            }
                        };
                        self.blocks[ph].body.push(i);
                        def_block[i as usize] = ph;
                        round = true;
                        moved = true;
                    }
                    self.blocks[b].body = kept;
                }
                if !round {
                    break;
                }
            }
        }
        Some(moved)
    }

    /// Whether the program holds a store to a buffer or an atomic (texture
    /// stores change no buffer).
    fn stores_to_buffers(&self) -> bool {
        let is_store: Vec<bool> = self
            .funcs
            .iter()
            .map(|f| {
                let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
                name.starts_with("bufferStore")
                    || name.starts_with("rawBufferStore")
                    || name.starts_with("atomic")
            })
            .collect();
        if !is_store.iter().any(|&s| s) {
            return false;
        }
        self.blocks.iter().flat_map(|blk| &blk.body).any(|&i| {
            matches!(self.insts[i as usize].op, Op::Call(f, _) if is_store[f as usize])
        })
    }

    fn fixed_funcs(&self) -> FixedFuncs {
        let mut buf_load = Vec::with_capacity(self.funcs.len());
        let mut annotate = None;
        let mut binding = None;
        for (idx, f) in self.funcs.iter().enumerate() {
            let name = f.name.as_str();
            let short = name.strip_prefix("dx.op.").unwrap_or(name);
            buf_load.push(short.starts_with("rawBufferLoad") || short.starts_with("bufferLoad"));
            if name == "dx.op.annotateHandle" {
                annotate = Some(idx as u32);
            } else if name == "dx.op.createHandleFromBinding" {
                binding = Some(idx as u32);
            }
        }
        FixedFuncs { buf_load, annotate, binding }
    }

    /// [`FIXED`]: whether `i` reads a buffer the program cannot change:
    /// any buffer read where the program stores to none (`every`), else a
    /// read of one of the host's own tables, which no view of the title's
    /// lies in.
    fn fixed_read(&self, i: u32, every: bool, ff: &FixedFuncs) -> bool {
        let call = |v: V, expected_fn: Option<u32>| -> Option<&[V]> {
            let target = expected_fn?;
            let V::Inst(a) = v else { return None };
            let Op::Call(f, args) = &self.insts[a as usize].op else {
                return None;
            };
            (*f == target).then_some(&args[..])
        };
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        if !ff.buf_load[*f as usize] {
            return false;
        }
        if every {
            return true;
        }
        // The handle's binding: (first, last, space, class), class 0 an SRV.
        let binding = || -> Option<bool> {
            let annotated = call(*args.get(1)?, ff.annotate)?;
            let made = call(*annotated.get(1)?, ff.binding)?;
            let V::Const(bind) = *made.get(1)? else {
                return None;
            };
            let Const::Aggregate(fields) = &self.consts[bind as usize].1 else {
                return None;
            };
            let field = |n: usize| match self.consts[*fields.get(n)? as usize].1 {
                Const::Int(x) => Some(x as u64 & 0xffff_ffff),
                _ => None,
            };
            let tables = [SLOT_TABLES, SLOT_SHIFTS, SLOT_STRIDES].map(u64::from);
            Some(tables.contains(&field(0)?) && field(2)? == u64::from(ROOT_CBV_SPACE) && field(3)? == 0)
        };
        binding().unwrap_or(false)
    }

    /// Per instruction: how the handles `createHandleFromHeap` makes with it as their index
    /// take it, [`UNIFORM_INDEX`] and [`NON_UNIFORM_INDEX`] (0: none does).
    fn heap_index_kinds(&self) -> Vec<u8> {
        let mut kinds = vec![0u8; self.insts.len()];
        for inst in &self.insts {
            let Op::Call(f, args) = &inst.op else { continue };
            if !self.funcs[*f as usize].name.starts_with("dx.op.createHandleFromHeap") {
                continue;
            }
            // (opcode, index, samplerHeap, nonUniformIndex)
            let (Some(&V::Inst(index)), Some(&flag)) = (args.get(1), args.get(3)) else {
                continue;
            };
            kinds[index as usize] |= match self.int_k(flag) {
                Some((_, 0)) => UNIFORM_INDEX,
                _ => NON_UNIFORM_INDEX,
            };
        }
        kinds
    }

    /// [`FOLD`], [`REUSE`], [`FACTS`], [`LOADS`] and [`FIXED`]: one walk over the
    /// dominator tree (`tree`, made here when the caller has none). Returns whether anything
    /// changed.
    #[cfg_attr(not(test), allow(dead_code))]
    fn merge(&mut self, passes: u32, effects: &[Effect], tree: &mut Option<Tree>) -> bool {
        self.merge_with(passes, CseScope::AllCrossBlock, effects, tree)
    }

    fn merge_with(
        &mut self,
        passes: u32,
        cse: CseScope,
        effects: &[Effect],
        tree: &mut Option<Tree>,
    ) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let mut index_kinds = self.heap_index_kinds();
        // Two values that index handles of different kinds stay two (see
        // `heap_index_kinds`); a merge makes the kept one index both kinds.
        let kinds_apart = |kinds: &[u8], i: u32, first: V| {
            let V::Inst(f) = first else { return false };
            let (a, b) = (kinds[i as usize], kinds[f as usize]);
            a != 0 && b != 0 && a != b
        };
        let tree = &*tree.get_or_insert_with(|| self.dominator_tree());
        let use_fixed = passes & FIXED != 0 && cse == CseScope::AllCrossBlock;
        let fixed = use_fixed.then(|| (!self.stores_to_buffers(), self.fixed_funcs()));
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;
        // Joins of one value: until none is left (one gone can leave
        // another with one value).
        if passes & FOLD != 0 {
            let mut again = true;
            while again {
                again = false;
                for &b in &tree.order {
                    for &p in &self.blocks[b].phis {
                        if repl[p as usize].is_some() {
                            continue;
                        }
                        let Op::Phi(incoming) = &self.insts[p as usize].op else {
                            continue;
                        };
                        let mut one = None;
                        let mut same = true;
                        for &(v, _) in incoming {
                            let v = resolve(&repl, v);
                            if v == V::Inst(p) {
                                continue;
                            }
                            match one {
                                None => one = Some(v),
                                Some(o) if o == v => {}
                                Some(_) => same = false,
                            }
                        }
                        if let (true, Some(v)) = (same, one) {
                            // FOLD must preserve the same uniform/non-uniform distinction as REUSE.
                            if kinds_apart(&index_kinds, p, v) {
                                continue;
                            }
                            if let V::Inst(i) = v {
                                // The phi may be the only source of this kind.
                                index_kinds[i as usize] |= index_kinds[p as usize];
                            }
                            repl[p as usize] = Some(v);
                            again = true;
                            changed = true;
                        }
                    }
                }
            }
        }
        // The values every path to the block being walked has computed
        // (those of the blocks above it in the tree, and its own so far).
        let mut known = InstSet::default();
        let mut known_undo: Vec<(u64, u32)> = Vec::new();
        // Block-local value numbering for pressure-sensitive CSE profiles.
        let mut local_known = InstSet::default();
        // The reads of the block being walked since its last store.
        let mut read = InstSet::default();
        let mut facts = Facts::new(self.insts.len());
        let mut joins: FxHashMap<Vec<(usize, V)>, V> = FxHashMap::default();
        // (the keys of `joins` taken back for the next block's: it is only looked up in)
        let mut key: Vec<(usize, V)> = Vec::new();
        let mut spare_keys: Vec<Vec<(usize, V)>> = Vec::new();
        let (yes, no) = (self.bool(true), self.bool(false));
        enum Step {
            Enter(usize),
            Leave(usize, usize, usize),
        }
        let mut steps = vec![Step::Enter(0)];
        while let Some(step) = steps.pop() {
            let b = match step {
                Step::Enter(b) => b,
                Step::Leave(known_mark, bits_mark, cmp_mark) => {
                    for (hash, idx) in known_undo.drain(known_mark..) {
                        known.remove(hash, idx);
                    }
                    for idx in facts.bits_undo.drain(bits_mark..) {
                        facts.bits[idx as usize] = 0;
                    }
                    for k in facts.compares_undo.drain(cmp_mark..) {
                        facts.compares.remove(&k);
                    }
                    continue;
                }
            };
            let known_mark = known_undo.len();
            let bits_mark = facts.bits_undo.len();
            let cmp_mark = facts.compares_undo.len();
            // Reached from one block alone, by one side of its branch: the
            // condition is that side's, here and in every block below.
            if passes & FACTS != 0
                && let [p] = tree.preds[b][..]
                && let Some(Term::CondBr(c, t, f)) = self.blocks[p].term
                && t != f
            {
                self.learn(&repl, c, b == t, &mut facts, 32);
            }
            let has_bits = !facts.bits_undo.is_empty();
            let known_bit = |facts_bits: &[u8], v: V| match v {
                V::Inst(idx) => match facts_bits[idx as usize] {
                    2 => yes,
                    1 => no,
                    _ => v,
                },
                _ => v,
            };
            read.clear();
            local_known.clear();
            // Two joins of the same values from the same blocks are one.
            if passes & REUSE != 0 && self.blocks[b].phis.len() > 1 {
                spare_keys.extend(joins.drain().map(|(k, _)| k));
                for &p in &self.blocks[b].phis {
                    if repl[p as usize].is_some() {
                        continue;
                    }
                    let ty = self.insts[p as usize].ty;
                    let Op::Phi(incoming) = &self.insts[p as usize].op else {
                        continue;
                    };
                    key.clear();
                    for &(v, from) in incoming {
                        key.push((from, resolve(&repl, v)));
                    }
                    key.sort_unstable();
                    // The type too: an undefined value of one type is not
                    // that of another.
                    key.push((ty.0 as usize, V::Global(u32::MAX)));
                    match joins.get(&key) {
                        Some(&first) if !kinds_apart(&index_kinds, p, first) => {
                            if let V::Inst(f) = first {
                                index_kinds[f as usize] |= index_kinds[p as usize];
                            }
                            repl[p as usize] = Some(first);
                            changed = true;
                        }
                        Some(_) => {}
                        None => {
                            let next = spare_keys.pop().unwrap_or_default();
                            joins.insert(std::mem::replace(&mut key, next), V::Inst(p));
                        }
                    }
                }
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut kept = Vec::with_capacity(body.len());
            for i in body {
                map_operands(&mut self.insts[i as usize].op, |v| {
                    let v = resolve(&repl, v);
                    if !has_bits {
                        return v;
                    }
                    let bit = known_bit(&facts.bits, v);
                    changed |= bit != v;
                    bit
                });
                if !facts.compares.is_empty()
                    && let Op::Cmp(p, x, y) = self.insts[i as usize].op
                    && let Some(&holds) = facts.compares.get(&canonical_cmp(p, x, y))
                {
                    repl[i as usize] = Some(if holds { yes } else { no });
                    changed = true;
                    continue;
                }
                if passes & FOLD != 0
                    && let Some(v) = self.simplify(i, &mut changed)
                {
                    repl[i as usize] = Some(v);
                    changed = true;
                    continue;
                }
                let class = self.class(effects, i);
                let unchanging = match class {
                    Effect::Pure => passes & REUSE != 0,
                    Effect::Reads => fixed
                        .as_ref()
                        .is_some_and(|(every, ff)| self.fixed_read(i, *every, ff)),
                    _ => false,
                };
                if unchanging {
                    let block_local = class == Effect::Pure
                        && match cse {
                            CseScope::AllBlockLocal => true,
                            CseScope::LocalPressureOps => self.is_pressure_local_op(i),
                            CseScope::AllCrossBlock | CseScope::NoFixedCrossBlock => false,
                        };
                    if block_local {
                        if let Lookup::Hit(first) = local_known.get_or_insert(&self.insts, &self.types, i)
                            && !kinds_apart(&index_kinds, i, first)
                        {
                            if let V::Inst(f) = first {
                                index_kinds[f as usize] |= index_kinds[i as usize];
                            }
                            repl[i as usize] = Some(first);
                            changed = true;
                            continue;
                        }
                    } else {
                        match known.get_or_insert(&self.insts, &self.types, i) {
                            Lookup::Hit(first) if !kinds_apart(&index_kinds, i, first) => {
                                if let V::Inst(f) = first {
                                    index_kinds[f as usize] |= index_kinds[i as usize];
                                }
                                repl[i as usize] = Some(first);
                                changed = true;
                                continue;
                            }
                            Lookup::Hit(_) => {}
                            Lookup::Inserted(hash) => known_undo.push((hash, i)),
                            Lookup::Unkeyable => {}
                        }
                    }
                }
                // Reads of memory, and wave operations (the same lanes run
                // the whole block): the block's own earlier one.
                if passes & LOADS != 0
                    && matches!(class, Effect::Reads | Effect::Lanes)
                    && let Lookup::Hit(first) = read.get_or_insert(&self.insts, &self.types, i)
                    && !kinds_apart(&index_kinds, i, first)
                {
                    if let V::Inst(f) = first {
                        index_kinds[f as usize] |= index_kinds[i as usize];
                    }
                    repl[i as usize] = Some(first);
                    changed = true;
                    continue;
                }
                if class == Effect::Writes {
                    read.clear();
                }
                kept.push(i);
            }
            self.blocks[b].body = kept;
            if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term {
                let c = resolve(&repl, c);
                let c = if has_bits { known_bit(&facts.bits, c) } else { c };
                self.blocks[b].term = Some(Term::CondBr(c, t, f));
            }
            steps.push(Step::Leave(known_mark, bits_mark, cmp_mark));
            for &c in tree.children[b].iter().rev() {
                steps.push(Step::Enter(c));
            }
        }
        if !changed {
            return false;
        }
        // Everything that read a replaced value reads its replacement
        // (joins read values from blocks walked after them).
        for blk in &mut self.blocks {
            blk.phis.retain(|&p| repl[p as usize].is_none());
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, |v| resolve(&repl, v));
            }
        }
        true
    }

    /// [`FOLD`]: a branch on a constant goes one way. The side not taken
    /// loses the branching block's values at its joins, and so do the joins
    /// of blocks that nothing reaches any more. Returns whether a branch
    /// changed.
    fn prune(&mut self) -> bool {
        let mut changed = false;
        for b in 0..self.blocks.len() {
            let Some(Term::CondBr(c, t, f)) = self.blocks[b].term else {
                continue;
            };
            // Both sides one block: two edges into it, left as they are.
            if t == f {
                continue;
            }
            let Some((_, k)) = self.int_k(c) else {
                continue;
            };
            let (taken, not) = if k != 0 { (t, f) } else { (f, t) };
            self.blocks[b].term = Some(Term::Br(taken));
            changed = true;
            for n in 0..self.blocks[not].phis.len() {
                let p = self.blocks[not].phis[n];
                if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                    incoming.retain(|&(_, from)| from != b);
                }
            }
        }
        if !changed {
            return false;
        }
        let reached = self.reached();
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for (_, blk) in blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &p in &blk.phis {
                if let Op::Phi(incoming) = &mut insts[p as usize].op {
                    incoming.retain(|&(_, from)| reached[from]);
                }
            }
        }
        true
    }

    /// Whether instruction `i` must stay whatever reads it.
    fn has_effect(&self, effects: &[Effect], i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            Op::Call(f, _) => effects[*f as usize] == Effect::Writes,
            _ => false,
        }
    }

    /// [`DEAD`]: keeps the instructions with an effect, the branch
    /// conditions, and what they read, transitively; the rest leave their
    /// blocks. Blocks no branch reaches are emptied (they are not written).
    fn drop_dead(&mut self) {
        let effects = self.effects();
        let reached = self.reached();
        let mut live = vec![false; self.insts.len()];
        let mut work: Vec<u32> = Vec::new();
        let mark = |live: &mut [bool], work: &mut Vec<u32>, v: V| {
            if let V::Inst(i) = v
                && !live[i as usize]
            {
                live[i as usize] = true;
                work.push(i);
            }
        };
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &i in &blk.body {
                if self.has_effect(&effects, i) {
                    mark(&mut live, &mut work, V::Inst(i));
                }
            }
            if let Some(Term::CondBr(c, ..)) = blk.term {
                mark(&mut live, &mut work, c);
            }
        }
        while let Some(i) = work.pop() {
            for_each_operand(&self.insts[i as usize].op, |v| {
                mark(&mut live, &mut work, v)
            });
        }
        for (b, blk) in self.blocks.iter_mut().enumerate() {
            if reached[b] {
                blk.body.retain(|&i| live[i as usize]);
                blk.phis.retain(|&i| live[i as usize]);
            } else {
                blk.body.clear();
                blk.phis.clear();
            }
        }
        self.drop_unused_functions();
        self.drop_unused_tables();
    }

    /// Retypes `i32` PHI nodes whose only incoming edges and non-PHI uses are
    /// `bitcast f32 <-> i32` (or constant float bit patterns / peer candidates)
    /// directly to `f32`, eliminating loop-edge bitcasts.
    fn retype_float_phis(&mut self) -> bool {
        let Some(i32t) = self
            .types
            .iter()
            .position(|t| *t == TypeDef::Int(32))
            .map(|i| Ty(i as u32))
        else {
            return false;
        };
        let Some(f32t) = self
            .types
            .iter()
            .position(|t| *t == TypeDef::Float)
            .map(|i| Ty(i as u32))
        else {
            return false;
        };

        let n_insts = self.insts.len();
        let mut is_cand = vec![false; n_insts];
        let mut init_cands: Vec<u32> = Vec::new();
        for blk in &self.blocks {
            for &p in &blk.phis {
                if self.insts[p as usize].ty == i32t
                    && matches!(&self.insts[p as usize].op, Op::Phi(inc) if !inc.is_empty())
                {
                    is_cand[p as usize] = true;
                    init_cands.push(p);
                }
            }
        }
        if init_cands.is_empty() {
            return false;
        }

        let mut non_phi_users: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut phi_consumers: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut phi_inputs: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for blk in &self.blocks {
            for &p in &blk.phis {
                if let Op::Phi(inc) = &self.insts[p as usize].op {
                    for &(v, _) in inc {
                        if let V::Inst(src) = v
                            && is_cand[src as usize]
                        {
                            phi_consumers.entry(src).or_default().push(p);
                            if is_cand[p as usize] {
                                phi_inputs.entry(p).or_default().push(src);
                            }
                        }
                    }
                }
            }
            for &id in &blk.body {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(src) = v
                        && is_cand[src as usize]
                    {
                        non_phi_users.entry(src).or_default().push(id);
                    }
                });
            }
        }

        let is_bitcast_f32_to_i32 = |m: &Self, v: V| -> Option<V> {
            let V::Inst(src) = v else { return None };
            match m.insts[src as usize].op {
                Op::Cast(Cast::Bitcast, f_val) if m.type_of(f_val) == f32t => Some(f_val),
                _ => None,
            }
        };
        let is_bitcast_i32_to_f32 = |m: &Self, uid: u32, pid: u32| -> bool {
            matches!(
                m.insts[uid as usize].op,
                Op::Cast(Cast::Bitcast, V::Inst(src)) if src == pid && m.insts[uid as usize].ty == f32t
            )
        };

        for &p in &init_cands {
            let ok = non_phi_users
                .get(&p)
                .is_none_or(|us| us.iter().all(|&u| is_bitcast_i32_to_f32(self, u, p)));
            if !ok {
                is_cand[p as usize] = false;
            }
        }

        let prune = |m: &Self, is_cand: &mut [bool]| {
            let mut work = std::collections::VecDeque::new();
            let mut in_q = vec![false; n_insts];
            for &p in &init_cands {
                if is_cand[p as usize] {
                    work.push_back(p);
                    in_q[p as usize] = true;
                }
            }
            while let Some(p) = work.pop_front() {
                in_q[p as usize] = false;
                if !is_cand[p as usize] {
                    continue;
                }
                let consumers_ok = phi_consumers
                    .get(&p)
                    .is_none_or(|qs| qs.iter().all(|&q| is_cand[q as usize]));
                let inputs_ok = consumers_ok
                    && match &m.insts[p as usize].op {
                        Op::Phi(inc) => inc.iter().all(|&(v, _)| match v {
                            V::Inst(src) => is_cand[src as usize] || is_bitcast_f32_to_i32(m, v).is_some(),
                            V::Const(c) => match m.consts[c as usize].1 {
                                Const::Int(bits) => {
                                    let b32 = bits as u32;
                                    !((b32 & 0x7fc0_0000) == 0x7f80_0000 && (b32 & 0x003f_ffff) != 0)
                                }
                                Const::Undef => true,
                                _ => false,
                            },
                            _ => false,
                        }),
                        _ => false,
                    };
                if !inputs_ok {
                    is_cand[p as usize] = false;
                    for &q in phi_consumers.get(&p).into_iter().flatten() {
                        if is_cand[q as usize] && !in_q[q as usize] {
                            in_q[q as usize] = true;
                            work.push_back(q);
                        }
                    }
                    for &src in phi_inputs.get(&p).into_iter().flatten() {
                        if is_cand[src as usize] && !in_q[src as usize] {
                            in_q[src as usize] = true;
                            work.push_back(src);
                        }
                    }
                }
            }
        };
        prune(self, &mut is_cand);

        let mut reaches_bitcast = vec![false; n_insts];
        let mut rq = std::collections::VecDeque::new();
        for &p in &init_cands {
            if is_cand[p as usize] && !non_phi_users.get(&p).is_none_or(Vec::is_empty) {
                reaches_bitcast[p as usize] = true;
                rq.push_back(p);
            }
        }
        while let Some(q) = rq.pop_front() {
            for &src in phi_inputs.get(&q).into_iter().flatten() {
                if is_cand[src as usize] && !reaches_bitcast[src as usize] {
                    reaches_bitcast[src as usize] = true;
                    rq.push_back(src);
                }
            }
        }
        for &p in &init_cands {
            is_cand[p as usize] &= reaches_bitcast[p as usize];
        }
        prune(self, &mut is_cand);

        let mut cand_list: Vec<u32> = init_cands
            .iter()
            .copied()
            .filter(|&p| is_cand[p as usize])
            .collect();
        if cand_list.is_empty() {
            return false;
        }
        cand_list.sort_unstable();

        let mut repl: Vec<Option<V>> = vec![None; n_insts];
        for &p in &cand_list {
            if let Some(users) = non_phi_users.get(&p) {
                for &u in users {
                    repl[u as usize] = Some(V::Inst(p));
                }
            }
        }
        let mut new_phis: Vec<(u32, Vec<(V, usize)>)> = Vec::with_capacity(cand_list.len());
        for &p in &cand_list {
            let Op::Phi(inc) = self.insts[p as usize].op.clone() else {
                continue;
            };
            let mut next_inc = Vec::with_capacity(inc.len());
            for (v, pred_blk) in inc {
                let mapped = match v {
                    V::Inst(src) if is_cand[src as usize] => V::Inst(src),
                    V::Inst(src) => match self.insts[src as usize].op {
                        Op::Cast(Cast::Bitcast, f_val) => resolve(&repl, f_val),
                        _ => unreachable!(),
                    },
                    V::Const(c) => match self.consts[c as usize].1 {
                        Const::Int(bits) => self.f32(bits as u32),
                        Const::Undef => self.undef(f32t),
                        _ => unreachable!(),
                    },
                    _ => unreachable!(),
                };
                next_inc.push((mapped, pred_blk));
            }
            new_phis.push((p, next_inc));
        }
        for (p, next_inc) in new_phis {
            self.insts[p as usize].ty = f32t;
            self.insts[p as usize].op = Op::Phi(next_inc);
        }
        for blk in &mut self.blocks {
            blk.body.retain(|&id| repl[id as usize].is_none());
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, |v| resolve(&repl, v));
            }
        }
        true
    }

    /// See [`Usage`]: over the blocks reached from the entry.
    pub(crate) fn usage(&self) -> Usage {
        let mut u = Usage::default();
        let reached = self.reached();
        let wide = |ty: Ty| self.types[ty.0 as usize] == TypeDef::Int(64);
        let low16 = |ty: Ty| matches!(self.types[ty.0 as usize], TypeDef::Half | TypeDef::Int(16));
        let mut call_kind = Vec::with_capacity(self.funcs.len());
        let mut annotate_id = None;
        for (idx, f) in self.funcs.iter().enumerate() {
            let full = f.name.as_str();
            if full == "dx.op.annotateHandle" {
                annotate_id = Some(idx as u32);
            }
            let name = full.strip_prefix("dx.op.").unwrap_or(full);
            let kind = if name.starts_with("wave") || name.starts_with("quad") {
                UsageCall::Wave
            } else if name == "createHandleFromHeap" {
                UsageCall::Heap
            } else if name.starts_with("atomic") && name.ends_with(".i64") {
                UsageCall::Atomic64
            } else if name.starts_with("textureLoad") || name.starts_with("bufferLoad") {
                UsageCall::TypedLoad
            } else {
                UsageCall::Other
            };
            call_kind.push(kind);
        }
        // The first field of a handle's annotation: its kind, with the UAV
        // bit; the second: the component type and count.
        let annotation = |h: V| -> Option<(i64, i64)> {
            let target = annotate_id?;
            let V::Inst(a) = h else { return None };
            let Op::Call(f, args) = &self.insts[a as usize].op else {
                return None;
            };
            if *f != target {
                return None;
            }
            let V::Const(props) = *args.get(2)? else {
                return None;
            };
            let Const::Aggregate(fields) = &self.consts[props as usize].1 else {
                return None;
            };
            match (
                &self.consts[fields[0] as usize].1,
                &self.consts[fields[1] as usize].1,
            ) {
                (Const::Int(kind), Const::Int(components)) => Some((*kind, *components)),
                _ => None,
            }
        };
        for (_, blk) in self.blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &i in blk.phis.iter().chain(&blk.body) {
                let inst = &self.insts[i as usize];
                u.int64 |= wide(inst.ty);
                u.native_low_precision |= low16(inst.ty);
                for_each_operand(&inst.op, |v| {
                    let vt = self.type_of(v);
                    u.int64 |= wide(vt);
                    u.native_low_precision |= low16(vt);
                });
                let Op::Call(f, args) = &inst.op else {
                    continue;
                };
                match call_kind[*f as usize] {
                    UsageCall::Wave => u.wave_ops = true,
                    UsageCall::Heap => match args.get(2).and_then(|&s| self.int_k(s)) {
                        Some((_, 0)) => u.heap_views = true,
                        _ => u.heap_samplers = true,
                    },
                    UsageCall::Atomic64 => u.atomic64 = true,
                    UsageCall::TypedLoad => {
                        u.typed_uav_loads |= args.get(1).and_then(|&h| annotation(h)).is_none_or(
                            |(kind, components)| kind & 0x1000 != 0 && components >> 8 & 0xff > 1,
                        );
                    }
                    UsageCall::Other => {}
                }
            }
        }
        u
    }

    /// A constant table no remaining load reads leaves the module (the
    /// validator refuses an internal declaration nothing uses). Shared
    /// memory stays declared whether it is read or not.
    fn drop_unused_tables(&mut self) {
        let mut used: Vec<bool> = self.globals.iter().map(|g| g.init.is_none()).collect();
        if used.iter().all(|&u| u) {
            return;
        }
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Global(g) = v {
                        used[g as usize] = true;
                    }
                });
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Global(g)) = md {
                used[*g as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.globals.retain(|_| {
            old += 1;
            used[old - 1]
        });
        let renumber = |v: V| match v {
            V::Global(g) if used[g as usize] => V::Global(new[g as usize]),
            v => v,
        };
        for inst in &mut self.insts {
            map_operands(&mut inst.op, renumber);
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, v) = md {
                *v = renumber(*v);
            }
        }
    }

    /// Declarations no remaining call names leave the module (the validator
    /// refuses an external function nothing uses); the others keep their
    /// order, so `main` stays function 0.
    fn drop_unused_functions(&mut self) {
        let mut used: Vec<bool> = self.funcs.iter().map(|f| f.body).collect();
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                if let Op::Call(f, _) = self.insts[i as usize].op {
                    used[f as usize] = true;
                }
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Func(f)) = md {
                used[*f as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.funcs.retain(|_| {
            old += 1;
            used[old - 1]
        });
        self.func_ids = self
            .funcs
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.clone(), i as u32))
            .collect();
        // Instructions that left their block keep a stale number: nothing
        // reads them again.
        for inst in &mut self.insts {
            if let Op::Call(f, _) = &mut inst.op
                && used[*f as usize]
            {
                *f = new[*f as usize];
            }
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, V::Func(f)) = md {
                *f = new[*f as usize];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    enum RefKey {
        Bin(u8, V, V),
        Cast(u8, Ty, V),
        Cmp(u8, V, V),
        Select(V, V, V),
        Extract(V, u32),
        Call(u32, Vec<V>),
        Gep(Ty, V, Vec<V>),
        Load(V),
    }

    fn ref_key(insts: &[Inst], types: &[TypeDef], i: u32) -> Option<RefKey> {
        let inst = &insts[i as usize];
        Some(match &inst.op {
            Op::Bin(op, a, b) => {
                let commutes = matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                    && matches!(types[inst.ty.0 as usize], TypeDef::Int(_));
                let (a, b) = if commutes && b < a { (*b, *a) } else { (*a, *b) };
                RefKey::Bin(*op as u8, a, b)
            }
            Op::Cast(op, v) => RefKey::Cast(*op as u8, inst.ty, *v),
            Op::Cmp(p, a, b) => {
                let (p, a, b) = canonical_cmp(*p, *a, *b);
                RefKey::Cmp(p, a, b)
            }
            Op::Select(c, t, f) => RefKey::Select(*c, *t, *f),
            Op::Extract(a, n) => RefKey::Extract(*a, *n),
            Op::Call(f, args) => RefKey::Call(*f, args.clone()),
            Op::Gep(ty, p, idx) => RefKey::Gep(*ty, *p, idx.clone()),
            Op::Load(p) => RefKey::Load(*p),
            _ => return None,
        })
    }

    #[test]
    fn inst_set_backward_shift_matches_hashmap_across_stress_ops() {
        let types = vec![TypeDef::Int(32), TypeDef::Float, TypeDef::Int(1)];
        let (i32t, f32t, i1t) = (Ty(0), Ty(1), Ty(2));

        // Build a diverse pool of instructions covering all 8 keyable Op variants
        // (including commutative int vs non-commutative float Bin, duplicate Calls/Geps)
        // plus unkeyable Phi/Store.
        let mut insts = Vec::new();
        let vals = [V::Const(0), V::Const(1), V::Const(2), V::Const(3), V::Const(4), V::Const(5)];
        for round in 0..3 {
            for &a in &vals {
                for &b in &vals {
                    // Commutative int Add (reversed on round 1 -> must collide!)
                    let (x, y) = if round == 1 { (b, a) } else { (a, b) };
                    insts.push(Inst { ty: i32t, op: Op::Bin(Bin::Add, x, y) });
                    // Non-commutative float Add (reversed -> must NOT collide when a != b!)
                    insts.push(Inst { ty: f32t, op: Op::Bin(Bin::Add, x, y) });
                    // Non-commutative int Sub
                    insts.push(Inst { ty: i32t, op: Op::Bin(Bin::Sub, x, y) });
                }
            }
            for k in 0..16u32 {
                insts.push(Inst { ty: f32t, op: Op::Cast(Cast::Bitcast, vals[(k % 6) as usize]) });
                let a = vals[(k % 6) as usize];
                let b = vals[((k + 1) % 6) as usize];
                let (pred, x, y) = match k % 4 {
                    0 => (pred::EQ, b, a),
                    1 => (pred::IUGT, b, a),
                    2 => (pred::OGT, b, a),
                    _ => (pred::IULT, a, b),
                };
                insts.push(Inst { ty: i1t, op: Op::Cmp(pred, x, y) });
                insts.push(Inst { ty: i32t, op: Op::Select(vals[0], vals[(k % 6) as usize], vals[((k + 2) % 6) as usize]) });
                insts.push(Inst { ty: i32t, op: Op::Extract(vals[(k % 6) as usize], k % 4) });
                insts.push(Inst { ty: i32t, op: Op::Call(k % 3, vec![vals[0], vals[(k % 6) as usize], vals[((k + 3) % 6) as usize]]) });
                insts.push(Inst { ty: i32t, op: Op::Gep(i32t, V::Global(0), vec![vals[0], vals[(k % 6) as usize]]) });
                insts.push(Inst { ty: i32t, op: Op::Load(vals[(k % 6) as usize]) });
            }
            insts.push(Inst { ty: i32t, op: Op::Phi(vec![(vals[0], 0)]) });
            insts.push(Inst { ty: i32t, op: Op::Store(vals[0], vals[1]) });
        }

        let mut set = InstSet::default();
        let mut ref_map: HashMap<RefKey, V> = HashMap::new();
        let mut active: Vec<(u64, u32, RefKey)> = Vec::new();
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        for step in 0..2_000 {
            let action = next() % 10;
            if action == 0 && !active.is_empty() && step % 37 == 0 {
                set.clear();
                ref_map.clear();
                active.clear();
                assert_eq!(set.len, 0);
            } else if action < 4 && !active.is_empty() {
                // Remove from arbitrary position to exercise backward-shift across wrap boundaries.
                let pos = (next() as usize) % active.len();
                let (hash, idx, key) = active.swap_remove(pos);
                set.remove(hash, idx);
                let removed = ref_map.remove(&key);
                assert_eq!(removed, Some(V::Inst(idx)));
                assert_eq!(set.len, ref_map.len());
            } else {
                let idx = (next() as usize % insts.len()) as u32;
                let rk = ref_key(&insts, &types, idx);
                match (set.get_or_insert(&insts, &types, idx), rk) {
                    (Lookup::Unkeyable, None) => {}
                    (Lookup::Hit(got), Some(key)) => {
                        assert_eq!(ref_map.get(&key).copied(), Some(got));
                    }
                    (Lookup::Inserted(hash), Some(key)) => {
                        assert!(ref_map.insert(key.clone(), V::Inst(idx)).is_none());
                        active.push((hash, idx, key));
                    }
                    other => panic!("InstSet/HashMap divergence at step {step}: {other:?}"),
                }
                assert_eq!(set.len, ref_map.len());
            }
        }
        // Drain everything in reverse (LIFO dominator-tree pattern).
        while let Some((hash, idx, key)) = active.pop() {
            set.remove(hash, idx);
            assert_eq!(ref_map.remove(&key), Some(V::Inst(idx)));
        }
        assert_eq!(set.len, 0);
        assert!(ref_map.is_empty());
    }

    fn build_random_module(seed: u64) -> Module {
        let mut rng = seed ^ 0x517c_c1b7_2722_0a95;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        let mut m = Module::default();
        let void = m.void();
        let i1t = m.int(1);
        let i8t = m.int(8);
        let i32t = m.int(32);
        let f32t = m.float();
        let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let ptr_i8 = m.ptr(i8t);
        let handle_ty = m.named_struct("dx.types.Handle", vec![ptr_i8]);
        let res_ret = m.named_struct("dx.types.ResRet.i32", vec![i32t, i32t, i32t, i32t, i32t]);

        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        let _main = m.function("main", main_ty, None, true);

        let f_bind_ty = m.func_ty(handle_ty, vec![i32t, bind_ty, i32t, i1t]);
        m.ptr(f_bind_ty);
        let f_bind = m.function("dx.op.createHandleFromBinding", f_bind_ty, Some(Attr::ReadNone), false);

        let f_ann_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
        m.ptr(f_ann_ty);
        let f_ann = m.function("dx.op.annotateHandle", f_ann_ty, Some(Attr::ReadNone), false);

        let f_load_ty = m.func_ty(res_ret, vec![i32t, handle_ty, i32t, i32t, i8t, i32t]);
        m.ptr(f_load_ty);
        let f_load = m.function("dx.op.rawBufferLoad.i32", f_load_ty, Some(Attr::ReadOnly), false);

        let f_store_ty = m.func_ty(void, vec![i32t, handle_ty, i32t, i32t, i32t, i32t, i32t, i32t, i8t, i32t]);
        m.ptr(f_store_ty);
        let f_store = m.function("dx.op.rawBufferStore.i32", f_store_ty, Some(Attr::NoUnwind), false);

        let f_bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        m.ptr(f_bin_ty);
        let f_bin = m.function("dx.op.binary.i32", f_bin_ty, Some(Attr::ReadNone), false);

        let f_wave_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(f_wave_ty);
        let f_wave = m.function("dx.op.waveReadLaneFirst.i32", f_wave_ty, Some(Attr::ReadOnly), false);

        // Unused function + unused constant table to exercise DEAD cleanup.
        let f_dead_ty = m.func_ty(i32t, vec![i32t]);
        m.ptr(f_dead_ty);
        let _f_dead = m.function("dx.op.unusedHelper", f_dead_ty, Some(Attr::ReadNone), false);
        let arr_ty = m.array(4, i32t);
        let c0 = m.i32(0);
        let c1 = m.i32(1);
        let c2 = m.i32(2);
        let c3 = m.i32(3);
        let tbl_init = m.aggregate(arr_ty, &[c0, c1, c2, c3]);
        let live_tbl = m.constant_global("live_tbl", tbl_init);
        let _dead_tbl = m.constant_global("dead_tbl", tbl_init);
        let lds = m.global("lds", arr_ty, 3);

        let b_entry = m.new_block();
        let b_then = m.new_block();
        let b_else = m.new_block();
        let b_join = m.new_block();
        let b_loop = m.new_block();
        let b_exit = m.new_block();

        let slot = m.i32(u32::from(SLOT_TABLES));
        let space = m.i32(ROOT_CBV_SPACE);
        let srv_cls = m.i8(0);
        let uav_cls = m.i8(1);
        let bind_srv = m.aggregate(bind_ty, &[slot, slot, space, srv_cls]);
        let bind_uav = m.aggregate(bind_ty, &[c1, c1, space, uav_cls]);
        let c11 = m.i32(11);
        let c16 = m.i32(16);
        let op_bind = m.i32(217);
        let op_ann = m.i32(216);
        let op_load = m.i32(139);
        let op_store = m.i32(140);
        let op_bin = m.i32(40);
        let op_wave = m.i32(118);
        let b_false = m.bool(false);
        let props = m.aggregate(props_ty, &[c11, c0]);
        let h_raw = m.call(b_entry, f_bind, vec![op_bind, bind_srv, slot, b_false]);
        let h_srv = m.call(b_entry, f_ann, vec![op_ann, h_raw, props]);
        let h_uav_raw = m.call(b_entry, f_bind, vec![op_bind, bind_uav, c1, b_false]);
        let h_uav = m.call(b_entry, f_ann, vec![op_ann, h_uav_raw, props]);

        let undef = m.undef(i32t);
        let mask15 = m.i8(15);
        let four = m.i32(4);
        let mut pool: Vec<V> = vec![c0, c1, c2, c3];

        // Entry: fixed loads, ALU, branch facts (And / Cmp).
        for k in 0..8 {
            let off = m.i32(((next() % 4) as u32) * 4);
            let r = m.call(b_entry, f_load, vec![op_load, h_srv, off, undef, mask15, four]);
            let v = m.extract(b_entry, r, (k % 4) as u32);
            pool.push(v);
        }
        let cmp_a = m.cmp(b_entry, pred::IULT, pool[4], pool[5]);
        let cmp_b = m.cmp(b_entry, pred::NE, pool[6], c0);
        let cond = m.bin(b_entry, Bin::And, cmp_a, cmp_b);
        m.terminate(b_entry, Term::CondBr(cond, b_then, b_else));

        // Both branches emit redundant ALU, opposite compares, selects, casts, GEPs, loads, waves.
        let mut branch_out = [c0; 2];
        for (bi, &blk) in [b_then, b_else].iter().enumerate() {
            let mut local = pool.clone();
            for _ in 0..24 {
                let a = local[next() as usize % local.len()];
                let b = local[next() as usize % local.len()];
                let v = match next() % 8 {
                    0 => m.bin(blk, Bin::Add, a, b),
                    1 => m.bin(blk, Bin::Xor, a, b),
                    2 => m.bin(blk, Bin::And, a, b),
                    3 => {
                        let f = m.cast(blk, Cast::Bitcast, a, f32t);
                        m.cast(blk, Cast::Bitcast, f, i32t)
                    }
                    4 => {
                        let c = m.cmp(blk, pred::IUGE, pool[4], pool[5]);
                        m.select(blk, c, a, b)
                    }
                    5 => {
                        let off = m.i32(((next() % 4) as u32) * 4);
                        let r = m.call(blk, f_load, vec![op_load, h_srv, off, undef, mask15, four]);
                        m.extract(blk, r, 0)
                    }
                    6 => m.call(blk, f_bin, vec![op_bin, a, b]),
                    _ => {
                        let p = m.element(blk, live_tbl, c1);
                        m.load(blk, p)
                    }
                };
                local.push(v);
            }
            let last_v = *local.last().unwrap();
            let w1 = m.call(blk, f_wave, vec![op_wave, last_v]);
            let w2 = m.call(blk, f_wave, vec![op_wave, last_v]);
            let sum = m.bin(blk, Bin::Add, w1, w2);
            if bi == 0 && seed.is_multiple_of(2) {
                let p = m.element(blk, lds, c0);
                m.store(blk, p, sum);
            }
            branch_out[bi] = sum;
            m.terminate(blk, Term::Br(b_join));
        }

        // Duplicate phis in join block -> REUSE deduplicates them.
        let p1 = m.phi(b_join, i32t);
        let p2 = m.phi(b_join, i32t);
        m.set_phi(p1, vec![(branch_out[0], b_then), (branch_out[1], b_else)]);
        m.set_phi(p2, vec![(branch_out[1], b_else), (branch_out[0], b_then)]);
        let joined = m.bin(b_join, Bin::Add, p1, p2);
        // Constant branch on some seeds to exercise prune().
        if seed.is_multiple_of(3) {
            let always = m.bool(true);
            m.terminate(b_join, Term::CondBr(always, b_loop, b_exit));
        } else {
            m.terminate(b_join, Term::Br(b_loop));
        }

        // Loop with induction phi + invariant table read.
        let l_phi = m.phi(b_loop, i32t);
        let inv_r = m.call(b_loop, f_load, vec![op_load, h_srv, c0, undef, mask15, four]);
        let inv_v = m.extract(b_loop, inv_r, 0);
        let l_next = m.bin(b_loop, Bin::Add, l_phi, inv_v);
        let l_cmp = m.cmp(b_loop, pred::IULT, l_next, c16);
        m.set_phi(l_phi, vec![(joined, b_join), (l_next, b_loop)]);
        m.terminate(b_loop, Term::CondBr(l_cmp, b_loop, b_exit));

        let exit_phi = m.phi(b_exit, i32t);
        if seed.is_multiple_of(3) {
            m.set_phi(exit_phi, vec![(joined, b_join), (l_next, b_loop)]);
        } else {
            m.set_phi(exit_phi, vec![(l_next, b_loop)]);
        }
        m.call(
            b_exit,
            f_store,
            vec![op_store, h_uav, c0, undef, exit_phi, exit_phi, exit_phi, exit_phi, mask15, four],
        );
        m.terminate(b_exit, Term::Ret);
        m
    }

    #[test]
    fn optimise_usage_and_write_are_deterministic_across_random_modules() {
        for seed in 0..50u64 {
            let mut m1 = build_random_module(seed);
            let mut m2 = build_random_module(seed);
            m1.optimise(ALL);
            m2.optimise(ALL);
            assert_eq!(m1.usage(), m2.usage());
            m1.single_latches();
            m2.single_latches();
            let b1 = m1.write();
            let b2 = m2.write();
            assert_eq!(b1, b2, "non-deterministic output on seed {seed}");
            assert!(b1.starts_with(b"BC\xC0\xDE"));
            // Unused helper function & unused constant table must be dropped.
            assert!(!m1.funcs.iter().any(|f| f.name == "dx.op.unusedHelper"));
            assert!(!m1.globals.iter().any(|g| g.name == "dead_tbl"));
        }
    }

    #[test]
    fn native_f16_pack_unpack_and_usage() {
        let mut m = Module::default();
        let i8t = m.int(8);
        let i16t = m.int(16);
        let i32t = m.int(32);
        let f16t = m.half();
        let void = m.void();
        let ptr_i8 = m.ptr(i8t);
        let h_ty = m.named_struct("dx.types.Handle", vec![ptr_i8]);
        let r_ty = m.named_struct("dx.types.ResRet.i32", vec![i32t, i32t, i32t, i32t, i32t]);
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        let _main = m.function("main", main_ty, None, true);
        let f_load_ty = m.func_ty(r_ty, vec![i32t, h_ty, i32t, i32t, i8t, i32t]);
        m.ptr(f_load_ty);
        let f_load = m.function("dx.op.rawBufferLoad.i32", f_load_ty, Some(Attr::ReadOnly), false);
        let f_store_ty = m.func_ty(void, vec![i32t, h_ty, i32t, i32t, i32t, i32t, i32t, i32t, i8t, i32t]);
        m.ptr(f_store_ty);
        let f_store = m.function("dx.op.rawBufferStore.i32", f_store_ty, Some(Attr::NoUnwind), false);
        let b = m.new_block();
        let undef_h = m.undef(h_ty);
        let undef32 = m.undef(i32t);
        let c0 = m.i32(0);
        let c16 = m.i32(16);
        let mask15 = m.i8(15);
        let four = m.i32(4);
        let op_load = m.i32(139);
        let op_store = m.i32(140);
        let h_one = m.f16(0x3C00);
        let h_two = m.f16(0x4000);
        let k_i16 = m.int_const(i16t, 0x3C00);
        let loaded = m.call(b, f_load, vec![op_load, undef_h, c0, undef32, mask15, four]);
        let raw0 = m.extract(b, loaded, 0);
        let raw1 = m.extract(b, loaded, 1);

        let lo16 = m.cast(b, Cast::Trunc, raw0, i16t);
        let hi16 = m.cast(b, Cast::Trunc, raw1, i16t);
        let lo_h = m.cast(b, Cast::Bitcast, lo16, f16t);
        let hi_h = m.cast(b, Cast::Bitcast, hi16, f16t);
        let lo_h_add = m.bin(b, Bin::Add, lo_h, h_one);
        let hi_h_add = m.bin(b, Bin::Add, hi_h, h_two);
        let lo_bits = m.cast(b, Cast::Bitcast, lo_h_add, i16t);
        let hi_bits = m.cast(b, Cast::Bitcast, hi_h_add, i16t);
        let lo_z = m.cast(b, Cast::ZExt, lo_bits, i32t);
        let hi_z = m.cast(b, Cast::ZExt, hi_bits, i32t);
        let hi_sh = m.bin(b, Bin::Shl, hi_z, c16);
        let packed = m.bin(b, Bin::Or, lo_z, hi_sh);

        let unpacked_lo = m.cast(b, Cast::Trunc, packed, i16t);
        let unpacked_hi_32 = m.bin(b, Bin::LShr, packed, c16);
        let unpacked_hi = m.cast(b, Cast::Trunc, unpacked_hi_32, i16t);

        let out_lo = m.cast(b, Cast::ZExt, unpacked_lo, i32t);
        let out_hi = m.cast(b, Cast::ZExt, unpacked_hi, i32t);
        let k_half = m.cast(b, Cast::Bitcast, k_i16, f16t);
        let k_back = m.cast(b, Cast::Bitcast, k_half, i16t);
        let k_out = m.cast(b, Cast::ZExt, k_back, i32t);
        m.call(b, f_store, vec![op_store, undef_h, c0, undef32, out_lo, out_hi, k_out, c0, mask15, four]);
        m.terminate(b, Term::Ret);

        m.optimise(ALL);
        let u = m.usage();
        assert!(u.native_low_precision);

        let ops: Vec<&Op> = m.blocks[b].body.iter().map(|&idx| &m.insts[idx as usize].op).collect();
        assert!(!ops.iter().any(|op| matches!(op, Op::Bin(Bin::Shl | Bin::Or | Bin::LShr, _, _))), "pack/unpack not eliminated: {ops:?}");
        let store_args = ops.iter().find_map(|op| match op {
            Op::Call(f, args) if f_store == V::Func(*f) => Some(args),
            _ => None,
        }).expect("store present");
        assert_eq!(m.int_k(store_args[6]), Some((32, 0x3C00)));
    }

    #[test]
    #[ignore = "release microbenchmark"]
    fn benchmark_bitcode_opt_and_write() {
        use std::hint::black_box;
        use std::time::Instant;

        // 1) Print combined digest of 50 seeded modules (for cross-branch bit-exact checks).
        let mut digest = blake3::Hasher::new();
        for seed in 0..50u64 {
            let mut m = build_random_module(seed);
            m.optimise(ALL);
            let u = m.usage();
            m.single_latches();
            let bytes = m.write();
            digest.update(&[
                u8::from(u.wave_ops),
                u8::from(u.int64),
                u8::from(u.typed_uav_loads),
                u8::from(u.heap_views),
                u8::from(u.heap_samplers),
                u8::from(u.atomic64),
            ]);
            digest.update(&(bytes.len() as u64).to_le_bytes());
            digest.update(&bytes);
        }
        println!("50-module blake3={}", digest.finalize().to_hex());

        // 2) Benchmark building + optimising + writing 2,000 complex modules.
        let t0 = Instant::now();
        let mut total_bytes = 0usize;
        for seed in 0..2_000u64 {
            let mut m = build_random_module(seed);
            m.optimise(ALL);
            let _ = black_box(m.usage());
            m.single_latches();
            total_bytes += black_box(m.write()).len();
        }
        let elapsed_mod = t0.elapsed();

        // 3) Benchmark large single-shader lowering + opt + write (200 shaders × 400 loop steps).
        let mut big_digest = blake3::Hasher::new();
        let t1 = Instant::now();
        let mut big_bytes = 0usize;
        for k in 0..200u32 {
            let mut s = crate::emit::shader::Shader::new(false);
            s.threads = Some([64, 1, 1]);
            let b = s.entry;
            let h_srv = s.root_srv_handle(0);
            let h_uav = s.root_uav_handle(1);
            let undef = s.m.undef(s.t.i32);
            let mask = s.m.i8(15);
            let four = s.m.i32(4);
            let mut acc = s.m.i32(k);
            for step in 0..400u32 {
                let off = s.m.i32((step % 32) * 4);
                let r = s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, s.t.res_ret, 139, &[h_srv, off, undef, mask, four]);
                let v0 = s.m.extract(b, r, 0);
                let v1 = s.m.extract(b, r, 1);
                let m0 = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[v0, v1]);
                let m1 = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[v0, v1]);
                let sum = s.m.bin(b, Bin::Add, m0, m1);
                acc = s.m.bin(b, Bin::Xor, acc, sum);
            }
            let out_off = s.m.i32(0);
            s.op(b, "rawBufferStore.i32", Attr::NoUnwind, s.t.void, 140, &[h_uav, out_off, undef, acc, acc, acc, acc, mask, four]);
            s.m.terminate(b, Term::Ret);
            let dxil = black_box(s.finish());
            if k < 4 {
                big_digest.update(&dxil);
            }
            big_bytes += dxil.len();
        }
        let elapsed_big = t1.elapsed();
        println!("large-shader blake3={}", big_digest.finalize().to_hex());

        println!(
            "2000 complex modules (build+opt+usage+write): {:.2}ms ({total_bytes} bytes)",
            elapsed_mod.as_secs_f64() * 1e3
        );
        println!(
            "200 large shaders (Shader::op+opt+write+md5): {:.2}ms ({big_bytes} bytes)",
            elapsed_big.as_secs_f64() * 1e3
        );
    }

    struct Kit {
        m: Module,
        b: usize,
        reads: V,
        writes: V,
    }

    fn kit() -> Kit {
        let mut m = Module::default();
        let i32t = m.int(32);
        let void = m.void();
        let fty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(fty);
        let reads = m.function("dx.op.bufferLoad.i32", fty, Some(Attr::ReadOnly), false);
        let writes = m.function("dx.op.bufferStore.i32", fty, Some(Attr::NoUnwind), false);
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        Kit {
            m,
            b,
            reads,
            writes,
        }
    }

    fn select_operands(m: &Module, v: V) -> Option<(V, V, V)> {
        let V::Inst(i) = v else { return None };
        match m.insts.get(i as usize)?.op {
            Op::Select(c, t, f) => Some((c, t, f)),
            _ => None,
        }
    }

    #[test]
    fn guarded_demand_unwraps_chains_conjunctions_and_bitcast_selects() {
        let Kit {
            mut m,
            b,
            reads,
            writes,
        } = kit();
        let (i32t, f32t) = (m.int(32), m.float());
        let (z, k1, k2, k3, k4, k5, k6, k7) = (
            m.i32(0),
            m.i32(1),
            m.i32(2),
            m.i32(3),
            m.i32(4),
            m.i32(5),
            m.i32(6),
            m.i32(7),
        );
        let r0 = m.call(b, reads, vec![z, k1]);
        let r1 = m.call(b, reads, vec![z, k2]);
        let r2 = m.call(b, reads, vec![z, k3]);
        let old1 = m.call(b, reads, vec![z, k4]);
        let old2 = m.call(b, reads, vec![z, k5]);
        let x1 = m.call(b, reads, vec![z, k6]);
        let x2 = m.call(b, reads, vec![z, k7]);

        let c0 = m.cmp(b, pred::NE, r0, z);
        let c1 = m.cmp(b, pred::NE, r1, z);
        let c2 = m.cmp(b, pred::NE, r2, z);
        let vcc = m.cmp(b, pred::IUGT, x1, x2);
        let g1 = m.bin(b, Bin::And, c0, c1);
        let g2_tail = m.bin(b, Bin::And, c1, c2);
        let g2 = m.bin(b, Bin::And, c0, g2_tail);

        let f1 = m.cast(b, Cast::Bitcast, x1, f32t);
        let f2 = m.cast(b, Cast::Bitcast, x2, f32t);
        let f1_i = m.cast(b, Cast::Bitcast, f1, i32t);
        let s1 = m.select(b, g1, f1_i, old1);

        let s1_f = m.cast(b, Cast::Bitcast, s1, f32t);
        let sum = m.bin(b, Bin::Add, s1_f, f2);
        let sum_i = m.cast(b, Cast::Bitcast, sum, i32t);
        let prod = m.bin(b, Bin::Mul, sum, f2);
        let prod_i = m.cast(b, Cast::Bitcast, prod, i32t);
        let out_branch = m.select(b, vcc, prod_i, sum_i);
        let out = m.select(b, g2, out_branch, old2);

        m.call(b, writes, vec![out, z]);
        m.terminate(b, Term::Ret);

        m.optimise(FOLD | REUSE | DEAD);
        let selects: Vec<_> = m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(m.insts[i as usize].op, Op::Select(..)))
            .copied()
            .collect();
        assert_eq!(selects.len(), 2, "expected 2 selects, got {}", selects.len());
        m.write();
    }

    #[test]
    fn guard_facts_keep_true_arm_guard_after_false_arm_use() {
        let Kit {
            mut m,
            b,
            reads,
            writes,
        } = kit();
        let (z, k1, k2, k3, k4, k5, k6, k7) = (
            m.i32(0),
            m.i32(1),
            m.i32(2),
            m.i32(3),
            m.i32(4),
            m.i32(5),
            m.i32(6),
            m.i32(7),
        );
        let r0 = m.call(b, reads, vec![z, k1]);
        let r1 = m.call(b, reads, vec![z, k2]);
        let a = m.call(b, reads, vec![z, k3]);
        let oa = m.call(b, reads, vec![z, k4]);
        let old = m.call(b, reads, vec![z, k5]);
        let y = m.call(b, reads, vec![z, k6]);
        let g0 = m.cmp(b, pred::NE, r0, z);
        let g1 = m.cmp(b, pred::NE, r1, z);
        let inner = m.select(b, g0, a, oa);
        let x = m.bin(b, Bin::Add, inner, k7);
        let s0 = m.select(b, g0, x, old);
        let s1 = m.select(b, g1, y, s0);
        m.call(b, writes, vec![s0, z]);
        m.call(b, writes, vec![s1, k1]);
        m.terminate(b, Term::Ret);
        m.optimise(FOLD | REUSE | DEAD);
        m.write();
        let selects = m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(m.insts[i as usize].op, Op::Select(..)))
            .count();
        assert_eq!(selects, 2, "monotone demand must unwrap inner select, leaving 2");
        assert!(select_operands(&m, inner).is_some());
    }

    #[test]
    fn guarded_demand_negative_controls_preserve_traps_lanes_reads_derivatives_and_narrowed_false_arm() {
        let Kit {
            mut m,
            b,
            reads,
            writes,
        } = kit();
        let (i32t, f32t) = (m.int(32), m.float());
        let fty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(fty);
        let wave_sum = m.function("dx.op.waveActiveAllOp.i32", fty, Some(Attr::NoUnwind), false);
        let unary_fty = m.func_ty(f32t, vec![i32t, f32t]);
        m.ptr(unary_fty);
        let unary_f32 = m.function("dx.op.unary.f32", unary_fty, Some(Attr::ReadNone), false);

        let (z, k1, k2, k3, k4) = (m.i32(0), m.i32(1), m.i32(2), m.i32(3), m.i32(4));
        let r0 = m.call(b, reads, vec![z, k1]);
        let r1 = m.call(b, reads, vec![z, k2]);
        let d = m.call(b, reads, vec![z, k3]);
        let old = m.call(b, reads, vec![z, k4]);
        let g1 = m.cmp(b, pred::NE, r0, z);
        let c2 = m.cmp(b, pred::NE, r1, z);
        let g2 = m.bin(b, Bin::And, g1, c2);

        // 1. Trapping integer UDiv: must NOT unwrap guarded divisor.
        let safe_div = m.select(b, g1, d, k1);
        let q = m.bin(b, Bin::UDiv, r1, safe_div);
        let out_div = m.select(b, g1, q, old);

        // 2. Cross-lane wave op: must NOT unwrap operand under `g1`.
        let lane_in = m.select(b, g1, d, z);
        let wsum = m.call(b, wave_sum, vec![k1, lane_in]);
        let out_wave = m.select(b, g1, wsum, old);

        // 3. Memory read (`Effect::Reads`): must NOT unwrap address/index under `g1`.
        let safe_idx = m.select(b, g1, d, k2);
        let loaded = m.call(b, reads, vec![safe_idx, k1]);
        let out_load = m.select(b, g1, loaded, old);

        // 4. False arm of narrowed guard `g2 = g1 & c2`: `g2 == false` does NOT
        //    imply `g1 == false`.
        let outer_g1 = m.select(b, g1, d, old);
        let out_narrow_f = m.select(b, g2, r1, outer_g1);

        // 5. Screen derivatives (`dx.op.unary.f32` opcodes 83..=86): read neighbor
        //    quad lanes and must NOT unwrap guarded operands, whereas pure per-lane
        //    `FAbs` (opcode 6) MUST unwrap.
        let zero_f = m.f32(0.0f32.to_bits());
        let d_f = m.cast(b, Cast::Bitcast, d, f32t);
        let mut deriv_sum = zero_f;
        let mut deriv_calls = Vec::new();
        for (idx, op_deriv) in [83u32, 84, 85, 86].into_iter().enumerate() {
            let op_k = m.i32(op_deriv);
            let old_slot = m.i32(10 + idx as u32);
            let old_read = m.call(b, reads, vec![z, old_slot]);
            let old_f = m.cast(b, Cast::Bitcast, old_read, f32t);
            let guarded_f = m.select(b, g1, d_f, old_f);
            let dv = m.call(b, unary_f32, vec![op_k, guarded_f]);
            deriv_calls.push(dv);
            deriv_sum = m.bin(b, Bin::Add, deriv_sum, dv);
        }
        let deriv_i = m.cast(b, Cast::Bitcast, deriv_sum, i32t);
        let out_deriv = m.select(b, g1, deriv_i, old);

        let fabs_k = m.i32(6);
        let k14 = m.i32(14);
        let fabs_old_i = m.call(b, reads, vec![z, k14]);
        let fabs_old = m.cast(b, Cast::Bitcast, fabs_old_i, f32t);
        let fabs_in = m.select(b, g1, d_f, fabs_old);
        let fabs_v = m.call(b, unary_f32, vec![fabs_k, fabs_in]);
        let fabs_i = m.cast(b, Cast::Bitcast, fabs_v, i32t);
        let out_fabs = m.select(b, g1, fabs_i, old);

        let s1 = m.bin(b, Bin::Add, out_div, out_wave);
        let s2 = m.bin(b, Bin::Add, out_load, out_narrow_f);
        let s3 = m.bin(b, Bin::Add, out_deriv, out_fabs);
        let s12 = m.bin(b, Bin::Add, s1, s2);
        let total = m.bin(b, Bin::Add, s12, s3);
        m.call(b, writes, vec![total, z]);
        m.terminate(b, Term::Ret);

        m.optimise(FOLD | REUSE | DEAD);
        let selects = m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(m.insts[i as usize].op, Op::Select(..)))
            .count();
        assert_eq!(
            selects, 14,
            "8 baseline + 4 derivative-guarded selects + out_deriv + out_fabs (14) must remain while fabs_in unwraps"
        );
        for dv in deriv_calls {
            let V::Inst(call_id) = dv else { unreachable!() };
            let Op::Call(_, args) = &m.insts[call_id as usize].op else {
                panic!()
            };
            assert!(
                select_operands(&m, args[1]).is_some(),
                "derivative call {dv:?} must keep its guarded Select operand"
            );
        }
        let V::Inst(fabs_call_id) = fabs_v else { unreachable!() };
        let Op::Call(_, fabs_args) = &m.insts[fabs_call_id as usize].op else {
            panic!()
        };
        assert_eq!(fabs_args[1], d_f, "pure per-lane unary opcode 6 (FAbs) must unwrap to d_f");
        m.write();
    }

    #[test]
    fn guarded_demand_crossing_max_set_stays_sound_and_conservative() {
        for true_arm in [true, false] {
            let Kit {
                mut m,
                b,
                reads,
                writes,
            } = kit();
            let z = m.i32(0);
            let preds: Vec<V> = (1..=10)
                .map(|k| {
                    let kk = m.i32(k);
                    let r = m.call(b, reads, vec![z, kk]);
                    m.cmp(b, pred::NE, r, z)
                })
                .collect();
            let (k20, k21, k22, k23) = (m.i32(20), m.i32(21), m.i32(22), m.i32(23));
            let a_hi = m.call(b, reads, vec![z, k20]);
            let b_hi = m.call(b, reads, vec![z, k21]);
            let c_hi = m.call(b, reads, vec![z, k22]);
            let d_hi = m.call(b, reads, vec![z, k23]);
            let olds: Vec<V> = (30..40)
                .map(|k| {
                    let kk = m.i32(k);
                    m.call(b, reads, vec![z, kk])
                })
                .collect();

            // `preds[0]` fits within `MAX_SET = 8`; `preds[9]` overflows it and must
            // be conservatively dropped rather than folded unsoundly.
            let inner_kept = if true_arm {
                m.select(b, preds[0], a_hi, b_hi)
            } else {
                m.select(b, preds[0], b_hi, a_hi)
            };
            let inner_overflow = if true_arm {
                m.select(b, preds[9], c_hi, d_hi)
            } else {
                m.select(b, preds[9], d_hi, c_hi)
            };
            let leaf = m.bin(b, Bin::Add, inner_kept, inner_overflow);

            let mut cur = leaf;
            for i in (0..10).rev() {
                cur = if true_arm {
                    m.select(b, preds[i], cur, olds[i])
                } else {
                    m.select(b, preds[i], olds[i], cur)
                };
            }
            m.call(b, writes, vec![cur, z]);
            m.terminate(b, Term::Ret);

            // Exercise `simplify_guarded_uses` directly so its `MAX_SET = 8`
            // saturation behavior is tested in isolation from `elide_masked_selects`.
            assert!(m.simplify_guarded_uses());
            m.drop_dead();
            let selects: Vec<V> = m.blocks[b]
                .body
                .iter()
                .filter(|&&i| matches!(m.insts[i as usize].op, Op::Select(..)))
                .map(|&i| V::Inst(i))
                .collect();
            assert_eq!(
                selects.len(),
                11,
                "true_arm={true_arm}: 10 outer selects + saturated inner_overflow must remain"
            );
            assert!(
                !selects.contains(&inner_kept),
                "true_arm={true_arm}: predicate within MAX_SET=8 must still unwrap"
            );
            assert!(
                selects.contains(&inner_overflow),
                "true_arm={true_arm}: predicate past MAX_SET=8 must stay conservatively guarded"
            );
            let V::Inst(leaf_id) = leaf else { panic!("leaf must be inst") };
            assert!(
                matches!(
                    m.insts[leaf_id as usize].op,
                    Op::Bin(Bin::Add, x, y) if x == a_hi && y == inner_overflow
                ),
                "true_arm={true_arm}: unwrapped arm must keep a_hi and preserve inner_overflow"
            );
            m.write();
        }
    }

    #[test]
    fn guarded_demand_multiblock_phi_overflow_stays_sound() {
        struct Probes {
            phi1: V,
            unwrapped: [V; 8],
            overflow_kept: [V; 8],
            required_kept: [V; 6],
            over_t8_else: V,
        }

        fn eval_module(m: &Module, slots: &FxHashMap<u32, u32>) -> Vec<(u32, u32)> {
            let mut vals = vec![0u32; m.insts.len()];
            let mut outputs = Vec::new();
            let val_of = |vals: &[u32], v: V| -> u32 {
                match v {
                    V::Const(c) => match m.consts[c as usize].1 {
                        Const::Int(k) => k as u32,
                        _ => panic!("unexpected non-int constant"),
                    },
                    V::Inst(i) => vals[i as usize],
                    _ => panic!("unexpected value kind"),
                }
            };
            let (mut prev, mut cur) = (usize::MAX, 0usize);
            for _ in 0..64 {
                let mut phi_updates = Vec::with_capacity(m.blocks[cur].phis.len());
                for &p in &m.blocks[cur].phis {
                    let Op::Phi(ref inc) = m.insts[p as usize].op else {
                        panic!("expected phi");
                    };
                    let &(v, _) = inc
                        .iter()
                        .find(|&&(_, from)| from == prev)
                        .expect("missing incoming phi edge");
                    phi_updates.push((p, val_of(&vals, v)));
                }
                for (p, v) in phi_updates {
                    vals[p as usize] = v;
                }
                for &i in &m.blocks[cur].body {
                    vals[i as usize] = match &m.insts[i as usize].op {
                        Op::Call(f, args) => match m.funcs[*f as usize].name.as_str() {
                            "dx.op.bufferLoad.i32" => {
                                let slot = val_of(&vals, args[1]);
                                slots.get(&slot).copied().unwrap_or(0)
                            }
                            "dx.op.bufferStore.i32" => {
                                outputs.push((val_of(&vals, args[0]), val_of(&vals, args[1])));
                                0
                            }
                            other => panic!("unexpected call {other}"),
                        },
                        Op::Cmp(p, a, b) => {
                            let (va, vb) = (val_of(&vals, *a), val_of(&vals, *b));
                            match *p {
                                pred::EQ => u32::from(va == vb),
                                pred::NE => u32::from(va != vb),
                                _ => panic!("unexpected cmp {p}"),
                            }
                        }
                        Op::Bin(op, a, b) => {
                            let (va, vb) = (val_of(&vals, *a), val_of(&vals, *b));
                            let raw = match op {
                                Bin::Add => va.wrapping_add(vb),
                                Bin::Xor => va ^ vb,
                                Bin::And => va & vb,
                                Bin::Or => va | vb,
                                _ => panic!("unexpected bin {op:?}"),
                            };
                            if matches!(m.types[m.insts[i as usize].ty.0 as usize], TypeDef::Int(1))
                            {
                                raw & 1
                            } else {
                                raw
                            }
                        }
                        Op::Select(c, t, f) => {
                            if (val_of(&vals, *c) & 1) != 0 {
                                val_of(&vals, *t)
                            } else {
                                val_of(&vals, *f)
                            }
                        }
                        other => panic!("unexpected op {other:?}"),
                    };
                }
                match m.blocks[cur].term.expect("missing block terminator") {
                    Term::Ret => return outputs,
                    Term::Br(dst) => {
                        prev = cur;
                        cur = dst;
                    }
                    Term::CondBr(c, t, f) => {
                        let dst = if (val_of(&vals, c) & 1) != 0 { t } else { f };
                        prev = cur;
                        cur = dst;
                    }
                }
            }
            panic!("evaluation exceeded step bound");
        }

        let build = || -> (Module, Probes) {
            let Kit {
                mut m,
                b: entry,
                reads,
                writes,
            } = kit();
            let i32t = m.int(32);
            let z = m.i32(0);
            let k1 = m.i32(1);

            let load_slot = |m: &mut Module, blk: usize, slot: u32| -> V {
                let s = m.i32(slot);
                m.call(blk, reads, vec![z, s])
            };
            let load_pred = |m: &mut Module, blk: usize, slot: u32| -> V {
                let v = load_slot(m, blk, slot);
                m.cmp(blk, pred::NE, v, z)
            };

            let br0 = load_pred(&mut m, entry, 1);
            let br1 = load_pred(&mut m, entry, 2);
            let br2 = load_pred(&mut m, entry, 3);
            let t: Vec<V> = (0..11).map(|i| load_pred(&mut m, entry, 10 + i)).collect();
            let f: Vec<V> = (0..11).map(|i| load_pred(&mut m, entry, 30 + i)).collect();
            let t_only_then = load_pred(&mut m, entry, 50);
            let t_only_else = load_pred(&mut m, entry, 51);
            let f_only_then = load_pred(&mut m, entry, 52);
            let f_only_else = load_pred(&mut m, entry, 53);
            let t_req = load_pred(&mut m, entry, 54);
            let f_req = load_pred(&mut m, entry, 55);

            let arms: Vec<(V, V)> = (0..22)
                .map(|i| {
                    let a = load_slot(&mut m, entry, 60 + 2 * i);
                    let b = load_slot(&mut m, entry, 61 + 2 * i);
                    (a, b)
                })
                .collect();
            let tag_b2_then = load_slot(&mut m, entry, 110);
            let tag_b2_else = load_slot(&mut m, entry, 111);
            let tag_b3_then = load_slot(&mut m, entry, 112);
            let tag_b3_else = load_slot(&mut m, entry, 113);
            let base_fb = load_slot(&mut m, entry, 114);
            let mut fb_seq = 0u32;
            let mut next_fb = |m: &mut Module| -> V {
                fb_seq += 1;
                let c = m.i32(fb_seq);
                m.bin(entry, Bin::Add, base_fb, c)
            };

            let b1_then = m.new_block();
            let b1_else = m.new_block();
            let join1 = m.new_block();
            let b2_then = m.new_block();
            let b2_else = m.new_block();
            let join2 = m.new_block();
            let b3_then = m.new_block();
            let b3_else = m.new_block();
            let exit = m.new_block();
            m.terminate(entry, Term::CondBr(br0, b1_then, b1_else));

            // Diamond 1 (`b1_then` / `b1_else` -> `join1`):
            // `t[0..=6]` and `f[0..=6]` fit within `MAX_SET = 8` on every path through
            // `phi3 -> phi2 -> phi1` and unwrap. `t[7..=10]` and `f[7..=10]` overflow
            // `MAX_SET = 8` (directly in `b3` or via DFS Visit-1 saturation before `phi2`
            // shrinks from 8 to 7) and stay conservatively guarded.
            let kept_t0_then = m.select(b1_then, t[0], arms[0].0, arms[0].1);
            let kept_t4_then = m.select(b1_then, t[4], arms[20].0, arms[20].1);
            let kept_f0_then = m.select(b1_then, f[0], arms[2].1, arms[2].0);
            let kept_f4_then = m.select(b1_then, f[4], arms[21].1, arms[21].0);
            let over_t7_then = m.select(b1_then, t[7], arms[4].0, arms[4].1);
            let over_t9_then = m.select(b1_then, t[9], arms[1].0, arms[1].1);
            let over_t10_then = m.select(b1_then, t[10], arms[5].0, arms[5].1);
            let over_f7_then = m.select(b1_then, f[7], arms[6].1, arms[6].0);
            let over_f9_then = m.select(b1_then, f[9], arms[3].1, arms[3].0);
            let over_f10_then = m.select(b1_then, f[10], arms[7].1, arms[7].0);
            let req_path_t = m.select(b1_then, t_only_then, arms[8].0, arms[8].1);
            let req_path_f = m.select(b1_then, f_only_then, arms[9].1, arms[9].0);
            let v1_then = [
                kept_t0_then,
                kept_t4_then,
                kept_f0_then,
                kept_f4_then,
                over_t7_then,
                over_t9_then,
                over_t10_then,
                over_f7_then,
                over_f9_then,
                over_f10_then,
                req_path_t,
                req_path_f,
            ]
            .into_iter()
            .reduce(|acc, x| m.bin(b1_then, Bin::Add, acc, x))
            .unwrap();

            // `phi_shared` merges a saturated 8-guard consumer (`b3_then`) with a narrow
            // 3-guard consumer (`exit`), so `t[5]` / `f[5]` must stay guarded.
            let sh_kept_t0 = m.select(b1_then, t[0], arms[16].0, arms[16].1);
            let sh_kept_f0 = m.select(b1_then, f[0], arms[17].1, arms[17].0);
            let sh_req_t5 = m.select(b1_then, t[5], arms[18].0, arms[18].1);
            let sh_req_f5 = m.select(b1_then, f[5], arms[19].1, arms[19].0);
            let sh_then = [sh_kept_t0, sh_kept_f0, sh_req_t5, sh_req_f5]
                .into_iter()
                .reduce(|acc, x| m.bin(b1_then, Bin::Add, acc, x))
                .unwrap();
            m.terminate(b1_then, Term::Br(join1));

            // Direct select chain on `b1_else` incoming edge exercises PHI-operand rewriting.
            let req_unheld_t = m.select(b1_else, t_req, arms[10].0, arms[10].1);
            let req_unheld_f = m.select(b1_else, f_req, arms[11].1, arms[11].0);
            let core_else = m.bin(b1_else, Bin::Add, req_unheld_t, req_unheld_f);
            let over_f8_else = m.select(b1_else, f[8], arms[12].1, core_else);
            let over_t8_else = m.select(b1_else, t[8], over_f8_else, arms[13].1);
            let kept_f6_else = m.select(b1_else, f[6], arms[14].1, over_t8_else);
            let kept_t6_else = m.select(b1_else, t[6], kept_f6_else, arms[15].1);
            let sh_else = m.bin(b1_else, Bin::Xor, arms[0].0, arms[19].0);
            m.terminate(b1_else, Term::Br(join1));

            let phi1 = m.phi(join1, i32t);
            m.set_phi(phi1, vec![(v1_then, b1_then), (kept_t6_else, b1_else)]);
            let phi_shared = m.phi(join1, i32t);
            m.set_phi(phi_shared, vec![(sh_then, b1_then), (sh_else, b1_else)]);
            m.terminate(join1, Term::CondBr(br1, b2_then, b2_else));

            let mut wrap_guards =
                |m: &mut Module, blk: usize, inner: V, t_gs: &[V], f_gs: &[V]| -> V {
                    let mut cur = inner;
                    for &fg in f_gs.iter().rev() {
                        let fb = next_fb(m);
                        cur = m.select(blk, fg, fb, cur);
                    }
                    for &tg in t_gs.iter().rev() {
                        let fb = next_fb(m);
                        cur = m.select(blk, tg, cur, fb);
                    }
                    cur
                };

            // Diamond 2 (`b2_then` / `b2_else` -> `join2`): refills slot 8 with `t[9]` / `f[9]`
            // and overflows again on `t[10]` / `f[10]`.
            let s2_then_in = m.bin(b2_then, Bin::Add, phi1, tag_b2_then);
            let s2_then = wrap_guards(&mut m, b2_then, s2_then_in, &[t[9], t[10]], &[f[9], f[10]]);
            m.terminate(b2_then, Term::Br(join2));

            let s2_else_in = m.bin(b2_else, Bin::Xor, phi1, tag_b2_else);
            let s2_else = wrap_guards(&mut m, b2_else, s2_else_in, &[t[9], t[10]], &[f[9], f[10]]);
            m.terminate(b2_else, Term::Br(join2));

            let phi2 = m.phi(join2, i32t);
            m.set_phi(phi2, vec![(s2_then, b2_then), (s2_else, b2_else)]);
            m.terminate(join2, Term::CondBr(br2, b3_then, b3_else));

            // Diamond 3 (`b3_then` / `b3_else` -> `exit`): each arm saturates `MAX_SET = 8`
            // with 4 exit guards + 4 arm guards, dropping `t[7..=8]` and `f[7..=8]`, before
            // `phi2` intersects away `t_only_*` / `f_only_*` down to 7 shared guards.
            let b3_then_sum = m.bin(b3_then, Bin::Add, phi2, phi_shared);
            let b3_then_in = m.bin(b3_then, Bin::Add, b3_then_sum, tag_b3_then);
            let s3_then = wrap_guards(
                &mut m,
                b3_then,
                b3_then_in,
                &[t[4], t[5], t[6], t_only_then, t[7], t[8]],
                &[f[4], f[5], f[6], f_only_then, f[7], f[8]],
            );
            m.terminate(b3_then, Term::Br(exit));

            let b3_else_in = m.bin(b3_else, Bin::Xor, phi2, tag_b3_else);
            let s3_else = wrap_guards(
                &mut m,
                b3_else,
                b3_else_in,
                &[t[4], t[5], t[6], t_only_else, t[7], t[8]],
                &[f[4], f[5], f[6], f_only_else, f[7], f[8]],
            );
            m.terminate(b3_else, Term::Br(exit));

            let phi3 = m.phi(exit, i32t);
            m.set_phi(phi3, vec![(s3_then, b3_then), (s3_else, b3_else)]);
            let out_main = wrap_guards(&mut m, exit, phi3, &t[0..4], &f[0..4]);
            m.call(exit, writes, vec![out_main, z]);

            let narrow_hop = m.bin(exit, Bin::Add, phi_shared, tag_b2_then);
            let out_narrow = wrap_guards(&mut m, exit, narrow_hop, &t[0..3], &f[0..3]);
            m.call(exit, writes, vec![out_narrow, k1]);
            m.terminate(exit, Term::Ret);

            let probes = Probes {
                phi1,
                unwrapped: [
                    kept_t0_then,
                    kept_t4_then,
                    kept_f0_then,
                    kept_f4_then,
                    kept_t6_else,
                    kept_f6_else,
                    sh_kept_t0,
                    sh_kept_f0,
                ],
                overflow_kept: [
                    over_t7_then,
                    over_t9_then,
                    over_t10_then,
                    over_f7_then,
                    over_f9_then,
                    over_f10_then,
                    over_t8_else,
                    over_f8_else,
                ],
                required_kept: [
                    req_path_t,
                    req_path_f,
                    req_unheld_t,
                    req_unheld_f,
                    sh_req_t5,
                    sh_req_f5,
                ],
                over_t8_else,
            };
            (m, probes)
        };

        let (m_ref, _) = build();
        m_ref.write();

        for passes in [FOLD | REUSE | DEAD, ALL] {
            let (mut m_opt, probes) = build();
            m_opt.optimise(passes);
            m_opt.write();

            assert_eq!(
                m_opt.reached().iter().filter(|&&r| r).count(),
                10,
                "passes={passes}: all 10 multi-diamond blocks must remain reachable"
            );
            let live_selects: Vec<V> = m_opt
                .blocks
                .iter()
                .flat_map(|blk| &blk.body)
                .filter(|&&i| matches!(m_opt.insts[i as usize].op, Op::Select(..)))
                .map(|&i| V::Inst(i))
                .collect();

            for v in probes.unwrapped {
                assert!(
                    !live_selects.contains(&v),
                    "passes={passes}: within-cap select {v:?} must unwrap across PHIs"
                );
            }
            for v in probes.overflow_kept {
                assert!(
                    live_selects.contains(&v),
                    "passes={passes}: overflow select {v:?} past MAX_SET=8 must stay guarded"
                );
            }
            for v in probes.required_kept {
                assert!(
                    live_selects.contains(&v),
                    "passes={passes}: semantically required select {v:?} must never be removed"
                );
            }
            let V::Inst(phi1_id) = probes.phi1 else {
                panic!("phi1 must be inst");
            };
            let Op::Phi(ref phi1_inc) = m_opt.insts[phi1_id as usize].op else {
                panic!("phi1 must remain a phi");
            };
            assert!(
                phi1_inc.iter().any(|&(v, _)| v == probes.over_t8_else),
                "passes={passes}: phi1 else-edge must unwrap within-cap guards and stop at overflow select"
            );

            let base_env = |br_mask: u32| -> FxHashMap<u32, u32> {
                let mut env = FxHashMap::default();
                for bit in 0..3u32 {
                    env.insert(1 + bit, (br_mask >> bit) & 1);
                }
                for i in 0..11u32 {
                    env.insert(10 + i, 1);
                    env.insert(30 + i, 0);
                }
                env.insert(50, 1);
                env.insert(51, 1);
                env.insert(52, 0);
                env.insert(53, 0);
                env.insert(54, 1);
                env.insert(55, 0);
                for slot in 60..=114u32 {
                    env.insert(slot, slot.wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A);
                }
                env
            };

            // Verify every required select is observable and preserved across flips.
            for (br_mask, slot, flipped, out_idx) in [
                (0b011u32, 50u32, 0u32, 0usize),
                (0b011, 52, 1, 0),
                (0b010, 54, 0, 0),
                (0b010, 55, 1, 0),
                (0b111, 15, 0, 1),
                (0b111, 35, 1, 1),
            ] {
                let env_base = base_env(br_mask);
                let mut env_flip = env_base.clone();
                env_flip.insert(slot, flipped);
                let ref_base = eval_module(&m_ref, &env_base);
                let ref_flip = eval_module(&m_ref, &env_flip);
                assert_ne!(
                    ref_base[out_idx], ref_flip[out_idx],
                    "slot {slot} must be semantically observable in output {out_idx}"
                );
                assert_eq!(eval_module(&m_opt, &env_base), ref_base);
                assert_eq!(eval_module(&m_opt, &env_flip), ref_flip);
            }

            // All 8 CFG branch paths and single-predicate perturbations across all 28 predicates.
            let all_pred_slots: Vec<u32> = (10..21).chain(30..41).chain(50..=55).collect();
            for br_mask in 0..8u32 {
                let env = base_env(br_mask);
                assert_eq!(eval_module(&m_opt, &env), eval_module(&m_ref, &env));
                for &slot in &all_pred_slots {
                    let mut tweaked = env.clone();
                    tweaked.insert(slot, tweaked[&slot] ^ 1);
                    assert_eq!(
                        eval_module(&m_opt, &tweaked),
                        eval_module(&m_ref, &tweaked),
                        "passes={passes}, br_mask={br_mask:#b}, flipped slot={slot}"
                    );
                }
            }

            // Pseudo-random truth assignments mixing true/false guards and branch paths.
            let mut rng = 0xD1B5_4A32_D192_ED03u64;
            for seed in 0..256u32 {
                let mut env = FxHashMap::default();
                for slot in (1..=3).chain(10..21).chain(30..41).chain(50..=55) {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    env.insert(slot, (rng & 1) as u32);
                }
                for slot in 60..=114u32 {
                    rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                    env.insert(slot, (rng >> 32) as u32 ^ seed);
                }
                assert_eq!(
                    eval_module(&m_opt, &env),
                    eval_module(&m_ref, &env),
                    "passes={passes}: mismatch on random assignment {seed}"
                );
            }
        }
    }

    #[test]
    fn guarded_demand_same_block_header_cond_not_used_on_backedge() {
        for use_header_phi in [false, true] {
            let Kit { mut m, b, reads, writes } = kit();
            let i32t = m.int(32);
            let i1t = m.int(1);
            let (z, k1, k2, k3) = (m.i32(0), m.i32(1), m.i32(2), m.i32(3));
            let init_v = m.call(b, reads, vec![z, k1]);
            let a = m.call(b, reads, vec![z, k2]);
            let b_val = m.call(b, reads, vec![z, k3]);
            let init_c = m.cmp(b, pred::NE, init_v, z);

            let head = m.new_block();
            let latch = m.new_block();
            let exit = m.new_block();
            m.terminate(b, Term::Br(head));

            let p = m.phi(head, i32t);
            let step = m.call(head, reads, vec![k1, z]);
            let cmp_c = m.cmp(head, pred::NE, step, z);
            let (c, c_phi) = if use_header_phi {
                let cp = m.phi(head, i1t);
                (cp, Some(cp))
            } else {
                (cmp_c, None)
            };
            m.terminate(head, Term::CondBr(c, latch, exit));

            // Back-edge value guarded by `c` defined in `head` (same block as `p`!):
            // on the back edge `c` comes from the previous iteration relative to `p`'s entry.
            let v = m.select(latch, c, a, b_val);
            let next_c = m.cmp(latch, pred::NE, a, z);
            m.terminate(latch, Term::Br(head));
            m.set_phi(p, vec![(init_v, b), (v, latch)]);
            if let Some(cp) = c_phi {
                m.set_phi(cp, vec![(init_c, b), (next_c, latch)]);
            }

            let out = m.select(exit, c, p, k3);
            m.call(exit, writes, vec![out, z]);
            m.terminate(exit, Term::Ret);

            m.optimise(FOLD | DEAD);
            let Op::Phi(inc) = &m.insts[match p {
                V::Inst(id) => id as usize,
                _ => unreachable!(),
            }]
            .op
            else {
                panic!()
            };
            assert!(
                inc.iter().any(|&(val, from)| from == latch && val == v),
                "use_header_phi={use_header_phi}: same-block header condition must not unwrap back-edge select v"
            );
            assert!(select_operands(&m, v).is_some());
            m.write();
        }
    }

    #[test]
    fn guarded_demand_and_does_not_unwrap_into_poison_cone() {
        for use_shift in [false, true] {
            let Kit { mut m, b, reads, writes } = kit();
            let (i32t, f32t) = (m.int(32), m.float());
            let (z, k1, k2) = (m.i32(0), m.i32(1), m.i32(2));
            let r0 = m.call(b, reads, vec![z, k1]);
            let r1 = m.call(b, reads, vec![z, k2]);
            let g = m.cmp(b, pred::NE, r0, z);

            let rhs = if use_shift {
                let inner = m.select(b, g, r1, z);
                let shifted = m.bin(b, Bin::Shl, k1, inner);
                m.cmp(b, pred::NE, shifted, z)
            } else {
                let xf = m.cast(b, Cast::Bitcast, r1, f32t);
                let zf = m.f32(0.0f32.to_bits());
                let inner = m.select(b, g, xf, zf);
                let conv = m.cast(b, Cast::FpToSi, inner, i32t);
                m.cmp(b, pred::NE, conv, z)
            };
            let cond = m.bin(b, Bin::And, g, rhs);
            let (t_blk, f_blk) = (m.new_block(), m.new_block());
            m.terminate(b, Term::CondBr(cond, t_blk, f_blk));
            m.call(t_blk, writes, vec![k1, z]);
            m.terminate(t_blk, Term::Ret);
            m.call(f_blk, writes, vec![z, z]);
            m.terminate(f_blk, Term::Ret);

            m.optimise(FOLD | DEAD);
            let has_select = m.blocks[b]
                .body
                .iter()
                .any(|&i| matches!(m.insts[i as usize].op, Op::Select(..)));
            assert!(
                has_select,
                "use_shift={use_shift}: and(g, rhs) must keep inner select guarding poison-capable op"
            );
            m.write();
        }

        // Direct `and(g, select(g, icmp(fptosi(x), 0), false))`: must keep select.
        let Kit { mut m, b, reads, writes } = kit();
        let (i32t, f32t) = (m.int(32), m.float());
        let (z, k1, k2) = (m.i32(0), m.i32(1), m.i32(2));
        let r0 = m.call(b, reads, vec![z, k1]);
        let r1 = m.call(b, reads, vec![z, k2]);
        let g = m.cmp(b, pred::NE, r0, z);
        let xf = m.cast(b, Cast::Bitcast, r1, f32t);
        let conv = m.cast(b, Cast::FpToSi, xf, i32t);
        let cmp = m.cmp(b, pred::NE, conv, z);
        let bf = m.bool(false);
        let inner = m.select(b, g, cmp, bf);
        let cond = m.bin(b, Bin::And, g, inner);
        let (t_blk, f_blk) = (m.new_block(), m.new_block());
        m.terminate(b, Term::CondBr(cond, t_blk, f_blk));
        m.call(t_blk, writes, vec![k1, z]);
        m.terminate(t_blk, Term::Ret);
        m.call(f_blk, writes, vec![z, z]);
        m.terminate(f_blk, Term::Ret);

        m.optimise(FOLD | DEAD);
        assert!(
            m.blocks[b].body.iter().any(|&i| matches!(m.insts[i as usize].op, Op::Select(..))),
            "direct and(g, select(g, icmp(fptosi(x), 0), false)) must keep select"
        );
        m.write();
    }

    #[test]
    fn guarded_demand_xor_true_and_or_false_arms() {
        let Kit { mut m, b, reads, writes } = kit();
        let z = m.i32(0);
        let (k1, k2, k3, k4, k5) = (m.i32(1), m.i32(2), m.i32(3), m.i32(4), m.i32(5));
        let ra = m.call(b, reads, vec![z, k1]);
        let rb = m.call(b, reads, vec![z, k2]);
        let va = m.call(b, reads, vec![z, k3]);
        let vb = m.call(b, reads, vec![z, k4]);
        let old = m.call(b, reads, vec![z, k5]);
        let g = m.cmp(b, pred::NE, ra, z);
        let h = m.cmp(b, pred::NE, rb, z);

        // 1. `select(g, select(xor(g, true), a, b), old)` -> outer takes `g == true` => `xor(g, true) == false` => `b`.
        let bt = m.bool(true);
        let neg_g = m.bin(b, Bin::Xor, g, bt);
        let inner1 = m.select(b, neg_g, va, vb);
        let s1 = m.select(b, g, inner1, old);

        // 2. `select(or(g, h), old, select(g, va, vb))` -> false arm knows `g == false` & `h == false` => `vb`.
        let or_gh = m.bin(b, Bin::Or, g, h);
        let inner2 = m.select(b, g, va, vb);
        let s2 = m.select(b, or_gh, old, inner2);

        let sum = m.bin(b, Bin::Add, s1, s2);
        m.call(b, writes, vec![sum, z]);
        m.terminate(b, Term::Ret);

        m.optimise(FOLD | DEAD);
        assert_eq!(select_operands(&m, s1), Some((g, vb, old)));
        assert_eq!(select_operands(&m, s2), Some((or_gh, old, vb)));
        m.write();
    }

    #[test]
    fn speculatable_name_table() {
        let mut m = Module::default();
        let x = m.i32(42);
        for (name, opcode, want) in [
            ("unary.f32", Some(6u32), true),
            ("unary.f32", Some(29), true),
            ("unary.f32", Some(5), false),
            ("unary.f32", Some(31), false),
            ("unary.f32", Some(83), false),
            ("unary.f32", Some(84), false),
            ("unary.f32", Some(85), false),
            ("unary.f32", Some(86), false),
            ("unaryBits.i32", Some(0), true),
            ("tertiary.i32", Some(0), true),
            ("dot4.f32", None, true),
            ("binaryWithTwoOuts.i32", None, false),
            ("createHandle", None, false),
            ("loadInput.f32", None, false),
            ("cbufferLoadLegacy.i32", None, false),
        ] {
            let args = match opcode {
                Some(op) => vec![m.i32(op), x],
                None => vec![x],
            };
            assert_eq!(
                m.is_speculatable_pure_call(name, &args),
                want,
                "{name} opcode={opcode:?}"
            );
        }
        // Non-constant opcode on `unary` must be rejected.
        let b = m.new_block();
        let one = m.i32(1);
        let dyn_op = m.bin(b, Bin::Add, x, one);
        assert!(!m.is_speculatable_pure_call("unary.f32", &[dyn_op, x]));
    }

    #[test]
    fn guarded_demand_sdiv_urem_divisor_kept_and_fdiv_unwrapped() {
        let Kit { mut m, b, reads, writes } = kit();
        let (i32t, f32t) = (m.int(32), m.float());
        let (z, k1, k2, k3, k4) = (m.i32(0), m.i32(1), m.i32(2), m.i32(3), m.i32(4));
        let cond_v = m.call(b, reads, vec![z, k1]);
        let num = m.call(b, reads, vec![z, k2]);
        let denom = m.call(b, reads, vec![z, k3]);
        let old = m.call(b, reads, vec![z, k4]);
        let g = m.cmp(b, pred::NE, cond_v, z);

        // Integer SDiv and URem must keep their guarded nonzero divisor.
        let safe_sdiv = m.select(b, g, denom, k1);
        let q_s = m.bin(b, Bin::SDiv, num, safe_sdiv);
        let out_s = m.select(b, g, q_s, old);

        let safe_urem = m.select(b, g, denom, k2);
        let q_u = m.bin(b, Bin::URem, num, safe_urem);
        let out_u = m.select(b, g, q_u, old);

        // Float division (`Op::Bin(Bin::SDiv, ..)` on `TypeDef::Float`) never traps and unwraps.
        let num_f = m.cast(b, Cast::Bitcast, num, f32t);
        let denom_f = m.cast(b, Cast::Bitcast, denom, f32t);
        let one_f = m.f32(1.0f32.to_bits());
        let safe_fdiv = m.select(b, g, denom_f, one_f);
        let q_f = m.bin(b, Bin::SDiv, num_f, safe_fdiv);
        let q_fi = m.cast(b, Cast::Bitcast, q_f, i32t);
        let out_f = m.select(b, g, q_fi, old);

        let su = m.bin(b, Bin::Add, out_s, out_u);
        let sum = m.bin(b, Bin::Add, su, out_f);
        m.call(b, writes, vec![sum, z]);
        m.terminate(b, Term::Ret);

        m.optimise(FOLD | REUSE | DEAD);
        assert!(select_operands(&m, safe_sdiv).is_some(), "int SDiv divisor must stay guarded");
        assert!(select_operands(&m, safe_urem).is_some(), "int URem divisor must stay guarded");
        let V::Inst(q_f_id) = q_f else { unreachable!() };
        assert!(matches!(
            m.insts[q_f_id as usize].op,
            Op::Bin(Bin::SDiv, a, b) if a == num_f && b == denom_f
        ));
        m.write();
    }

    struct Diamond {
        k: Kit,
        x: V,
        y: V,
        then: usize,
        other: usize,
    }

    fn diamond() -> Diamond {
        let mut k = kit();
        let (one, two) = (k.m.i32(1), k.m.i32(2));
        let x = k.m.call(k.b, k.reads, vec![one, one]);
        let y = k.m.call(k.b, k.reads, vec![two, two]);
        let c = k.m.cmp(k.b, pred::IULT, x, y);
        let (then, other, join) = (k.m.new_block(), k.m.new_block(), k.m.new_block());
        k.m.terminate(k.b, Term::CondBr(c, then, other));
        k.m.terminate(then, Term::Br(join));
        k.m.terminate(other, Term::Br(join));
        k.m.terminate(join, Term::Ret);
        Diamond { k, x, y, then, other }
    }

    fn stores(m: &Module, b: usize) -> Vec<Vec<V>> {
        m.blocks[b]
            .body
            .iter()
            .filter_map(|&i| match &m.insts[i as usize].op {
                Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.bufferStore.i32" => {
                    Some(args.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn home(m: &Module, v: V) -> Option<usize> {
        let V::Inst(i) = v else { return None };
        (0..m.blocks.len()).find(|&b| m.blocks[b].body.contains(&i))
    }

    fn written(m: &Module) -> usize {
        m.blocks.iter().map(|b| b.body.len() + b.phis.len()).sum()
    }

    fn counted(m: &mut Module, b: usize) -> (usize, V) {
        let i32t = m.int(32);
        let (zero, one, eight) = (m.i32(0), m.i32(1), m.i32(8));
        let (head, exit) = (m.new_block(), m.new_block());
        m.terminate(b, Term::Br(head));
        let count = m.phi(head, i32t);
        let next = m.bin(head, Bin::Add, count, one);
        let more = m.cmp(head, pred::IULT, next, eight);
        m.terminate(head, Term::CondBr(more, head, exit));
        m.set_phi(count, vec![(zero, b), (next, head)]);
        m.terminate(exit, Term::Ret);
        (head, count)
    }

    struct Heap {
        cb: V,
        clamp: V,
        heap: V,
        ann: V,
        op_cb: V,
        op_umin: V,
        op_heap: V,
        op_ann: V,
        props: V,
        no: V,
        yes: V,
    }

    fn heap_fns(m: &mut Module) -> Heap {
        let (i32t, i1t) = (m.int(32), m.int(1));
        let f3 = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        m.ptr(f3);
        let fh = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
        m.ptr(fh);
        Heap {
            cb: m.function("dx.op.cbufferLoadLegacy.i32", f3, Some(Attr::ReadOnly), false),
            clamp: m.function("dx.op.binary.i32", f3, Some(Attr::ReadNone), false),
            heap: m.function("dx.op.createHandleFromHeap", fh, Some(Attr::ReadNone), false),
            ann: m.function("dx.op.annotateHandle", f3, Some(Attr::ReadNone), false),
            op_cb: m.i32(59),
            op_umin: m.i32(40),
            op_heap: m.i32(218),
            op_ann: m.i32(216),
            props: m.i32(1),
            no: m.bool(false),
            yes: m.bool(true),
        }
    }

    fn heap_handle(m: &mut Module, h: &Heap, b: usize, row: V, writes: V) -> [V; 5] {
        let (slot, off, limit) = (m.i32(0), m.i32(4), m.i32(63));
        let r = m.call(0, h.cb, vec![h.op_cb, slot, row]);
        let sum = m.bin(b, Bin::Add, r, off);
        let idx = m.call(b, h.clamp, vec![h.op_umin, sum, limit]);
        let handle = m.call(b, h.heap, vec![h.op_heap, idx, h.no, h.no]);
        let ann = m.call(b, h.ann, vec![h.op_ann, handle, h.props]);
        m.call(b, writes, vec![ann, off]);
        [r, sum, idx, handle, ann]
    }

    #[test]
    fn canonical_facts_propagate_flipped_comparisons() {
        let Diamond {
            k: Kit { mut m, writes, .. },
            x,
            y,
            then,
            other,
        } = diamond();
        let flipped_true = m.cmp(then, pred::IUGT, y, x);
        let flipped_false = m.cmp(then, pred::IULE, y, x);
        let s1 = m.select(then, flipped_true, x, y);
        let s2 = m.select(then, flipped_false, x, y);
        m.call(then, writes, vec![s1, s2]);
        let o1 = m.cmp(other, pred::IULE, y, x);
        let o2 = m.cmp(other, pred::IUGT, y, x);
        let s3 = m.select(other, o1, x, y);
        let s4 = m.select(other, o2, x, y);
        m.call(other, writes, vec![s3, s4]);
        m.optimise(FOLD | FACTS | DEAD);
        assert_eq!(stores(&m, then), [[x, y]]);
        assert_eq!(stores(&m, other), [[x, y]]);
        m.write();
    }

    #[test]
    fn canonical_reuse_dedups_flipped_int_and_float_compares() {
        let Kit { mut m, b, reads, writes } = kit();
        let f32t = m.float();
        let (one, two) = (m.i32(1), m.i32(2));
        let x = m.call(b, reads, vec![one, one]);
        let y = m.call(b, reads, vec![two, two]);
        let fx = m.cast(b, Cast::Bitcast, x, f32t);
        let fy = m.cast(b, Cast::Bitcast, y, f32t);

        let ci1 = m.cmp(b, pred::IULT, x, y);
        let ci2 = m.cmp(b, pred::IUGT, y, x);
        let eq1 = m.cmp(b, pred::EQ, x, y);
        let eq2 = m.cmp(b, pred::EQ, y, x);
        let cf1 = m.cmp(b, pred::OLT, fx, fy);
        let cf2 = m.cmp(b, pred::OGT, fy, fx);
        let uf1 = m.cmp(b, pred::ULT, fx, fy);
        let uf2 = m.cmp(b, pred::UGT, fy, fx);

        let s_int = m.select(b, ci2, x, y);
        let s_eq = m.select(b, eq2, x, y);
        let s_ord = m.select(b, cf2, x, y);
        let s_unord = m.select(b, uf2, x, y);
        m.call(b, writes, vec![s_int, s_eq]);
        m.call(b, writes, vec![s_ord, s_unord]);
        m.terminate(b, Term::Ret);

        m.optimise(REUSE | DEAD);
        let body = &m.blocks[b].body;
        assert_eq!(body.iter().filter(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(..))).count(), 4);
        let cmp_conds: Vec<V> = body
            .iter()
            .filter_map(|&id| match m.insts[id as usize].op {
                Op::Select(c, _, _) => Some(c),
                _ => None,
            })
            .collect();
        assert_eq!(cmp_conds, vec![ci1, eq1, cf1, uf1]);
        m.write();
    }

    fn folded_handle_indices(flags: [bool; 2]) -> (V, V, V) {
        let mut k = kit();
        let heap = heap_fns(&mut k.m);
        let (one, two) = (k.m.i32(1), k.m.i32(2));
        let x = k.m.call(k.b, k.reads, vec![one, one]);
        let y = k.m.call(k.b, k.reads, vec![two, two]);
        let cond = k.m.cmp(k.b, pred::IULT, x, y);
        let (then, other, join) = (k.m.new_block(), k.m.new_block(), k.m.new_block());
        k.m.terminate(k.b, Term::CondBr(cond, then, other));
        k.m.terminate(then, Term::Br(join));
        k.m.terminate(other, Term::Br(join));

        let i32t = k.m.int(32);
        let first = k.m.phi(join, i32t);
        k.m.set_phi(first, vec![(x, then), (x, other)]);
        let second = k.m.phi(join, i32t);
        k.m.set_phi(second, vec![(x, then), (x, other)]);

        let flag = |non_uniform| if non_uniform { heap.yes } else { heap.no };
        let first_handle = k.m.call(join, heap.heap, vec![heap.op_heap, first, heap.no, flag(flags[0])]);
        let second_handle = k.m.call(join, heap.heap, vec![heap.op_heap, second, heap.no, flag(flags[1])]);
        k.m.call(join, k.writes, vec![first_handle, one]);
        k.m.call(join, k.writes, vec![second_handle, two]);
        k.m.terminate(join, Term::Ret);
        k.m.optimise(FOLD);

        let index = |m: &Module, handle: V| {
            let V::Inst(i) = handle else { panic!() };
            let Op::Call(_, args) = &m.insts[i as usize].op else { panic!() };
            args[1]
        };
        (index(&k.m, first_handle), index(&k.m, second_handle), x)
    }

    #[test]
    fn fold_keeps_equal_heap_index_phis_apart_by_kind() {
        for flags in [[false, true], [true, false]] {
            let (a, b, x) = folded_handle_indices(flags);
            assert_ne!(a, b, "flags {flags:?}");
            assert_ne!(a == x, b == x, "exactly one mixed-kind phi should fold: {flags:?}");
        }
        for flags in [[false, false], [true, true]] {
            let (a, b, x) = folded_handle_indices(flags);
            assert_eq!(a, b, "flags {flags:?}");
            assert_eq!(a, x, "same-kind phis should fold to their common input: {flags:?}");
        }
    }

    #[test]
    fn joins_of_sibling_blocks_reuse_keys_and_start_each_one_empty() {
        let mut k = kit();
        let i32t = k.m.int(32);
        let ks: Vec<V> = (0..7).map(|n| k.m.i32(n)).collect();
        let reads: Vec<V> = (0..4).map(|n| k.m.call(k.b, k.reads, vec![ks[n], ks[n]])).collect();
        let c0 = k.m.cmp(k.b, pred::IULT, reads[0], reads[1]);
        let (p, q, j1, j2) = (k.m.new_block(), k.m.new_block(), k.m.new_block(), k.m.new_block());
        k.m.terminate(k.b, Term::CondBr(c0, p, q));
        let cp = k.m.cmp(p, pred::IULT, reads[1], reads[2]);
        k.m.terminate(p, Term::CondBr(cp, j1, j2));
        let cq = k.m.cmp(q, pred::IULT, reads[2], reads[3]);
        k.m.terminate(q, Term::CondBr(cq, j1, j2));
        let mut joins = Vec::new();
        for (j, (x, y, z, w)) in [
            (j1, (reads[0], reads[1], reads[2], reads[3])),
            (j2, (reads[3], reads[2], reads[1], reads[0])),
        ] {
            let ab = [k.m.phi(j, i32t), k.m.phi(j, i32t)];
            let cd = [k.m.phi(j, i32t), k.m.phi(j, i32t)];
            for &phi in &ab {
                k.m.set_phi(phi, vec![(x, p), (y, q)]);
            }
            for &phi in &cd {
                k.m.set_phi(phi, vec![(z, p), (w, q)]);
            }
            k.m.call(j, k.writes, ab.to_vec());
            k.m.call(j, k.writes, cd.to_vec());
            k.m.terminate(j, Term::Ret);
            joins.push((j, ab, cd));
        }
        let effects = k.m.effects();
        let tree = k.m.dominator_tree();
        joins.sort_by_key(|&(j, ..)| tree.order.iter().position(|&o| o == j));
        assert!(k.m.merge(REUSE, &effects, &mut Some(tree)));
        let id = |v: V| match v {
            V::Inst(i) => i,
            _ => panic!("expected a phi"),
        };
        let left: Vec<_> = joins.iter().map(|&(j, ..)| k.m.blocks[j].phis.clone()).collect();
        let want: Vec<_> = joins.iter().map(|&(_, [a, _], [c, _])| vec![id(a), id(c)]).collect();
        assert_eq!(left, want);
        for &(j, [a, _], [c, _]) in &joins {
            assert_eq!(stores(&k.m, j), [[a, a], [c, c]], "block {j}");
        }
        k.m.write();
    }

    #[test]
    fn a_branch_gone_one_way_leaves_facts_to_the_next_rounds_tree() {
        let mut k = kit();
        let (k0, k1, k2) = (k.m.i32(0), k.m.i32(1), k.m.i32(2));
        let x = k.m.call(k.b, k.reads, vec![k0, k0]);
        let y = k.m.call(k.b, k.reads, vec![k1, k1]);
        let yes = k.m.bool(true);
        let (a, dead, b, e, b_then, b_else) = (
            k.m.new_block(),
            k.m.new_block(),
            k.m.new_block(),
            k.m.new_block(),
            k.m.new_block(),
            k.m.new_block(),
        );
        k.m.terminate(k.b, Term::CondBr(yes, a, dead));
        k.m.terminate(dead, Term::Br(b));
        let c = k.m.cmp(a, pred::IULT, x, y);
        k.m.terminate(a, Term::CondBr(c, b, e));
        k.m.call(e, k.writes, vec![x, k0]);
        k.m.terminate(e, Term::Ret);
        k.m.terminate(b, Term::CondBr(c, b_then, b_else));
        k.m.call(b_then, k.writes, vec![x, k1]);
        k.m.terminate(b_then, Term::Ret);
        k.m.call(b_else, k.writes, vec![y, k2]);
        k.m.terminate(b_else, Term::Ret);
        assert_eq!(k.m.dominator_tree().preds[b].len(), 2);

        k.m.optimise(FOLD | FACTS);
        let reached = k.m.reached();
        assert!(!reached[dead]);
        assert!(!reached[b_else], "c holds in b once b has one way in");
        assert!(reached[e]);
        k.m.write();
    }

    #[test]
    fn handle_hoist_lifts_sibling_and_loop_invariant_handles() {
        let Diamond {
            k: Kit { mut m, b: entry, writes, .. },
            x,
            y,
            then,
            other,
        } = diamond();
        let h = heap_fns(&mut m);
        let (row0, off, slot) = (m.i32(0), m.i32(4), m.i32(0));
        let [r1, sum1, idx1, h1, a1] = heap_handle(&mut m, &h, then, row0, writes);
        let [r2, sum2, idx2, h2, a2] = heap_handle(&mut m, &h, other, row0, writes);
        let mut stays = Vec::new();
        for b in [then, other] {
            let dyn_row = m.call(b, h.cb, vec![h.op_cb, slot, x]);
            let h_dyn = m.call(b, h.heap, vec![h.op_heap, dyn_row, h.no, h.no]);
            m.call(b, writes, vec![h_dyn, off]);
            let q = m.bin(b, Bin::UDiv, x, y);
            let h_div = m.call(b, h.heap, vec![h.op_heap, q, h.no, h.no]);
            m.call(b, writes, vec![h_div, off]);
            stays.extend([(dyn_row, b), (h_dyn, b), (q, b), (h_div, b)]);
        }
        let before = written(&m);
        m.optimise(HANDLE_HOIST | REUSE | DEAD);
        let shared = stores(&m, then)[0][0];
        assert_eq!(shared, stores(&m, other)[0][0]);
        assert!(shared == a1 || shared == a2);
        for v in [r1, sum1, idx1, h1, a1, r2, sum2, idx2, h2, a2] {
            assert!(home(&m, v).is_none_or(|b| b == entry));
        }
        for (v, b) in stays {
            assert_eq!(home(&m, v), Some(b));
        }
        assert_eq!(written(&m), before - 5);
        m.write();

        let mut k = kit();
        let (head, count) = counted(&mut k.m, k.b);
        let h = heap_fns(&mut k.m);
        let (row, off) = (k.m.i32(4), k.m.i32(4));
        let chain = heap_handle(&mut k.m, &h, head, row, k.writes);
        let h_count = k.m.call(head, h.heap, vec![h.op_heap, count, h.no, h.no]);
        k.m.call(head, k.writes, vec![h_count, off]);
        k.m.optimise(HANDLE_HOIST);
        for v in chain {
            assert_eq!(home(&k.m, v), Some(k.b));
        }
        assert_eq!(home(&k.m, h_count), Some(head));
        k.m.write();
    }

    #[test]
    fn licm_hoists_invariants_and_stays_opt_in() {
        assert_eq!(DEFAULT, 255);
        assert_eq!(LICM, 256);
        assert_eq!(HANDLE_HOIST, 512);
        assert_eq!(ALL, 1023);
        assert_eq!(crate::emit::parse_shader_opt(None), DEFAULT);
        assert_eq!(crate::emit::parse_shader_opt(Some("invalid")), DEFAULT);
        assert_eq!(crate::emit::parse_shader_opt(Some("256")), LICM);
        assert_eq!(crate::emit::parse_shader_opt(Some("512")), HANDLE_HOIST);
        assert_eq!(crate::emit::parse_shader_opt(Some("1023")), ALL);

        let mut k = kit();
        let i32t = k.m.int(32);
        let fty = k.m.func_ty(i32t, vec![i32t, i32t]);
        let inp = k.m.function("dx.op.loadInput.i32", fty, Some(Attr::ReadNone), false);
        let (k0, k1, k3, k7) = (k.m.i32(0), k.m.i32(1), k.m.i32(3), k.m.i32(7));
        let n = k.m.call(k.b, inp, vec![k0, k0]);
        let a = k.m.call(k.b, inp, vec![k1, k0]);
        let d = k.m.call(k.b, inp, vec![k1, k1]);
        let enter = k.m.cmp(k.b, pred::IUGT, n, k0);
        let (head, exit) = (k.m.new_block(), k.m.new_block());
        k.m.terminate(k.b, Term::CondBr(enter, head, exit));
        let idx = k.m.phi(head, i32t);
        let acc = k.m.phi(head, i32t);
        let mul = k.m.bin(head, Bin::Mul, a, k3);
        let add = k.m.bin(head, Bin::Add, mul, k7);
        let div_by_3 = k.m.bin(head, Bin::UDiv, add, k3);
        let div_by_d = k.m.bin(head, Bin::UDiv, a, d);
        let s0 = k.m.bin(head, Bin::Add, acc, div_by_3);
        let sum = k.m.bin(head, Bin::Add, s0, div_by_d);
        let next = k.m.bin(head, Bin::Add, idx, k1);
        let more = k.m.cmp(head, pred::IULT, next, n);
        k.m.terminate(head, Term::CondBr(more, head, exit));
        k.m.set_phi(idx, vec![(k0, k.b), (next, head)]);
        k.m.set_phi(acc, vec![(k0, k.b), (sum, head)]);
        k.m.call(exit, k.writes, vec![k0, sum]);
        k.m.terminate(exit, Term::Ret);

        let entry = k.b;
        k.m.optimise(LICM);
        let Some(Term::CondBr(_, ph, _)) = k.m.blocks[entry].term else {
            panic!("entry keeps its conditional branch");
        };
        assert_ne!(ph, head);
        for v in [mul, add, div_by_3] {
            assert_eq!(home(&k.m, v), Some(ph));
        }
        assert_eq!(home(&k.m, div_by_d), Some(head));
        k.m.write();
    }

    fn raw_srv_handle(m: &mut Module, b: usize) -> (V, V, Ty) {
        let i32t = m.int(32);
        let i8t = m.int(8);
        let i1t = m.int(1);
        let i8p = m.ptr(i8t);
        let handle_ty = m.named_struct("dx.types.Handle", vec![i8p]);
        let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let resret_i32 = m.named_struct("dx.types.ResRet.i32", vec![i32t; 5]);

        let bind_fn_ty = m.func_ty(handle_ty, vec![i32t, bind_ty, i32t, i1t]);
        let ann_fn_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
        let raw_fn_ty = m.func_ty(resret_i32, vec![i32t, handle_ty, i32t, i32t, i8t, i32t]);

        let f_bind = m.function("dx.op.createHandleFromBinding", bind_fn_ty, Some(Attr::ReadNone), false);
        let f_ann = m.function("dx.op.annotateHandle", ann_fn_ty, Some(Attr::ReadNone), false);
        let f_raw = m.function("dx.op.rawBufferLoad.i32", raw_fn_ty, Some(Attr::ReadOnly), false);

        let c_reg = m.i32(10);
        let c_space = m.i32(0);
        let c_class = m.i8(0);
        let bind = m.aggregate(bind_ty, &[c_reg, c_reg, c_space, c_class]);
        let c_kind = m.i32(11);
        let c_zero = m.i32(0);
        let props = m.aggregate(props_ty, &[c_kind, c_zero]);

        let op_bind = m.i32(217);
        let op_ann = m.i32(216);
        let no = m.bool(false);
        let h_raw = m.call(b, f_bind, vec![op_bind, bind, c_reg, no]);
        let h_ann = m.call(b, f_ann, vec![op_ann, h_raw, props]);
        (h_ann, f_raw, i32t)
    }

    #[test]
    fn coalesce_raw_loads_fuses_contiguous_and_shifted_loads() {
        let mut k = kit();
        let (handle, f_raw, i32t) = raw_srv_handle(&mut k.m, k.b);
        let op_raw = k.m.i32(139);
        let undef_i32 = k.m.undef(i32t);
        let mask1 = k.m.i8(1);
        let align4 = k.m.i32(4);
        let k0 = k.m.i32(0);
        let k4 = k.m.i32(4);
        let k8 = k.m.i32(8);
        let k12 = k.m.i32(12);

        let idx = k.m.call(k.b, k.reads, vec![k0, k0]);
        let base = k.m.bin(k.b, Bin::Shl, idx, k4);
        let a0 = base;
        let a1 = k.m.bin(k.b, Bin::Or, base, k4);
        let a2 = k.m.bin(k.b, Bin::Or, base, k8);
        let a3 = k.m.bin(k.b, Bin::Or, base, k12);

        let l0 = k.m.call(k.b, f_raw, vec![op_raw, handle, a0, undef_i32, mask1, align4]);
        let l1 = k.m.call(k.b, f_raw, vec![op_raw, handle, a1, undef_i32, mask1, align4]);
        let l2 = k.m.call(k.b, f_raw, vec![op_raw, handle, a2, undef_i32, mask1, align4]);
        let l3 = k.m.call(k.b, f_raw, vec![op_raw, handle, a3, undef_i32, mask1, align4]);
        let e0 = k.m.extract(k.b, l0, 0);
        let e1 = k.m.extract(k.b, l1, 0);
        let e2 = k.m.extract(k.b, l2, 0);
        let e3 = k.m.extract(k.b, l3, 0);
        k.m.call(k.b, k.writes, vec![e0, e1]);
        k.m.call(k.b, k.writes, vec![e2, e3]);
        k.m.terminate(k.b, Term::Ret);

        assert!(k.m.coalesce_raw_loads(false));
        let raw_calls: Vec<u32> = k.m.blocks[k.b]
            .body
            .iter()
            .copied()
            .filter(|&id| k.m.raw_srv_load(id).is_some())
            .collect();
        assert_eq!(raw_calls.len(), 1, "expected 4 scalar loads fused into 1 wide load");
        let (_, args, _) = k.m.raw_srv_load(raw_calls[0]).unwrap();
        assert_eq!(k.m.int_k(args[4]), Some((8, 15)), "expected Load4 mask=15");
        let lanes: Vec<u32> = [e0, e1, e2, e3]
            .into_iter()
            .map(|v| match k.m.op_of(v) {
                Some(&Op::Extract(src, lane)) => {
                    assert_eq!(src, V::Inst(raw_calls[0]));
                    lane
                }
                other => panic!("expected Extract, got {other:?}"),
            })
            .collect();
        assert_eq!(lanes, vec![0, 1, 2, 3]);

        // Shifted loads behind UMin(UMax(base, base + shift), 0x7fff_ffc0) fuse when allow_shifted=true.
        let mut ks = kit();
        let (handle, f_raw, i32t) = raw_srv_handle(&mut ks.m, ks.b);
        let bin_ty = ks.m.func_ty(i32t, vec![i32t; 3]);
        let f_bin = ks.m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
        let op_raw = ks.m.i32(139);
        let undef_i32 = ks.m.undef(i32t);
        let mask1 = ks.m.i8(1);
        let align4 = ks.m.i32(4);
        let k0 = ks.m.i32(0);
        let k4 = ks.m.i32(4);
        let k39 = ks.m.i32(39);
        let k40 = ks.m.i32(40);
        let k_lim = ks.m.i32(0x7fff_ffc0);
        let k_shift = ks.m.i32(16);
        let idx = ks.m.call(ks.b, ks.reads, vec![k0, k0]);
        let base = ks.m.bin(ks.b, Bin::Shl, idx, k4);
        let b_plus_4 = ks.m.bin(ks.b, Bin::Or, base, k4);
        let s0 = ks.m.bin(ks.b, Bin::Add, base, k_shift);
        let s1 = ks.m.bin(ks.b, Bin::Add, b_plus_4, k_shift);
        let m0 = ks.m.call(ks.b, f_bin, vec![k39, base, s0]);
        let m1 = ks.m.call(ks.b, f_bin, vec![k39, b_plus_4, s1]);
        let c0 = ks.m.call(ks.b, f_bin, vec![k40, m0, k_lim]);
        let c1 = ks.m.call(ks.b, f_bin, vec![k40, m1, k_lim]);
        let r0 = ks.m.call(ks.b, f_raw, vec![op_raw, handle, c0, undef_i32, mask1, align4]);
        let r1 = ks.m.call(ks.b, f_raw, vec![op_raw, handle, c1, undef_i32, mask1, align4]);
        let x0 = ks.m.extract(ks.b, r0, 0);
        let x1 = ks.m.extract(ks.b, r1, 0);
        ks.m.call(ks.b, ks.writes, vec![x0, x1]);
        ks.m.terminate(ks.b, Term::Ret);
        assert!(ks.m.coalesce_raw_loads(true));
        let wide_cnt = ks.m.blocks[ks.b]
            .body
            .iter()
            .filter(|&&id| ks.m.raw_srv_load(id).is_some())
            .count();
        assert_eq!(wide_cnt, 1, "shifted loads must coalesce when allow_shifted=true");
    }

    #[test]
    fn peak_live_scalars_and_sink_remat_compress_pressure() {
        let mut k = kit();
        let (k0, k1) = (k.m.i32(0), k.m.i32(1));
        let cond_v = k.m.call(k.b, k.reads, vec![k0, k0]);
        let cond = k.m.cmp(k.b, pred::NE, cond_v, k0);
        let mut live_vals = Vec::new();
        for n in 0..70u32 {
            let kn = k.m.i32(n);
            live_vals.push(k.m.call(k.b, k.reads, vec![kn, k1]));
        }
        // Pure op used only in `then`: Phase 1 should sink it into `then`.
        let only_then = k.m.bin(k.b, Bin::Add, live_vals[0], k1);
        // Cheap 1-cycle op used in BOTH `then` and `other`: Phase 2 should rematerialize it.
        let shared_cheap = k.m.bin(k.b, Bin::Xor, live_vals[1], k1);

        let (then, other) = (k.m.new_block(), k.m.new_block());
        k.m.terminate(k.b, Term::CondBr(cond, then, other));
        for pair in live_vals.chunks(2) {
            k.m.call(then, k.writes, vec![pair[0], pair[1]]);
            k.m.call(other, k.writes, vec![pair[0], pair[1]]);
        }
        k.m.call(then, k.writes, vec![only_then, shared_cheap]);
        k.m.call(other, k.writes, vec![shared_cheap, k0]);
        k.m.terminate(then, Term::Ret);
        k.m.terminate(other, Term::Ret);

        let peak_before = k.m.peak_live_scalars();
        assert!(peak_before >= 70, "expected >=70 live scalars, got {peak_before}");

        k.m.sink_and_rematerialize(SinkRematMode::CrossBlockRematAndIntraBlock);
        assert_eq!(home(&k.m, only_then), Some(then), "Phase 1 must sink single-branch pure op");
        // Phase 2 rematerializes `shared_cheap` into `then` and `other`.
        assert_ne!(stores(&k.m, then).last().unwrap()[1], shared_cheap);
        assert_ne!(stores(&k.m, other).last().unwrap()[0], shared_cheap);
        k.m.drop_dead();
        assert_eq!(home(&k.m, shared_cheap), None, "original rematerialized op should be dead");
        k.m.write();
    }

    #[test]
    fn opt_config_for_selects_profiles_by_pressure_and_override() {
        use crate::emit::by_hash::OptProfile;

        let make_module = |n_live: u32, n_handles: u32| -> Module {
            let mut k = kit();
            let h = heap_fns(&mut k.m);
            let k1 = k.m.i32(1);
            let mut vals = Vec::new();
            for n in 0..n_live {
                let kn = k.m.i32(n);
                vals.push(k.m.call(k.b, k.reads, vec![kn, k1]));
            }
            for n in 0..n_handles {
                let idx = k.m.i32(100 + n);
                let handle = k.m.call(k.b, h.heap, vec![h.op_heap, idx, h.no, h.no]);
                k.m.call(k.b, k.writes, vec![handle, idx]);
            }
            for pair in vals.chunks(2) {
                let b_val = pair.get(1).copied().unwrap_or(k1);
                k.m.call(k.b, k.writes, vec![pair[0], b_val]);
            }
            k.m.terminate(k.b, Term::Ret);
            k.m
        };

        // Low pressure (< 56): Auto -> WideLoads (LICM + HANDLE_HOIST + wide_shifted_loads).
        let low = make_module(12, 2);
        assert_eq!(low.count_invariant_heap_handles(), 2);
        let cfg_low = low.opt_config_for(DEFAULT, OptProfile::Auto);
        assert_eq!(cfg_low.cse, CseScope::AllCrossBlock);
        assert!(cfg_low.handle_hoist);
        assert_eq!(cfg_low.licm, LicmMode::Full);
        assert!(cfg_low.wide_loads && cfg_low.wide_shifted_loads);

        // Mid pressure (56..64): Auto -> Standard (LICM + HANDLE_HOIST, non-shifted wide).
        let mid = make_module(58, 2);
        let cfg_mid = mid.opt_config_for(DEFAULT, OptProfile::Auto);
        assert_eq!(cfg_mid.cse, CseScope::AllCrossBlock);
        assert!(cfg_mid.handle_hoist);
        assert_eq!(cfg_mid.licm, LicmMode::Full);
        assert!(cfg_mid.wide_loads && !cfg_mid.wide_shifted_loads);

        // High pressure (>= 64 with >= 10 invariant handles): Auto -> Balanced.
        let high = make_module(68, 12);
        assert_eq!(high.count_invariant_heap_handles(), 12);
        let cfg_high = high.opt_config_for(DEFAULT, OptProfile::Auto);
        assert_eq!(cfg_high.cse, CseScope::LocalPressureOps);
        assert!(!cfg_high.handle_hoist);
        assert_eq!(cfg_high.licm, LicmMode::CappedHeader12);
        assert_eq!(cfg_high.sink_remat, SinkRematMode::None);

        // Very high pressure (>= 84): Auto -> BalancedRemat.
        let vhigh = make_module(88, 0);
        let cfg_vhigh = vhigh.opt_config_for(DEFAULT, OptProfile::Auto);
        assert_eq!(cfg_vhigh.cse, CseScope::LocalPressureOps);
        assert!(!cfg_vhigh.handle_hoist);
        assert_eq!(cfg_vhigh.licm, LicmMode::CappedHeader12);
        assert_eq!(cfg_vhigh.sink_remat, SinkRematMode::CrossBlockAndRemat);

        // Explicit overrides: NoHoist, NoFixed, WideLoads.
        let cfg_nohoist = low.opt_config_for(DEFAULT, OptProfile::NoHoist);
        assert_eq!(cfg_nohoist.cse, CseScope::AllCrossBlock);
        assert!(!cfg_nohoist.handle_hoist);
        assert_eq!(cfg_nohoist.licm, LicmMode::None);

        let cfg_nofixed = low.opt_config_for(DEFAULT, OptProfile::NoFixed);
        assert_eq!(cfg_nofixed.cse, CseScope::NoFixedCrossBlock);
        assert!(!cfg_nofixed.handle_hoist);
        assert_eq!(cfg_nofixed.licm, LicmMode::None);

        let cfg_wide = vhigh.opt_config_for(DEFAULT, OptProfile::WideLoads);
        assert_eq!(cfg_wide.cse, CseScope::AllCrossBlock);
        assert!(cfg_wide.handle_hoist);
        assert_eq!(cfg_wide.licm, LicmMode::Full);
        assert!(cfg_wide.wide_shifted_loads);

        // With `current_hash() != 0`, low-pressure `optimise(DEFAULT)` auto-enables LICM.
        let mut k = kit();
        let (head, count) = counted(&mut k.m, k.b);
        let k7 = k.m.i32(7);
        let inv_arg = k.m.call(k.b, k.reads, vec![k7, k7]);
        let inv_op = k.m.bin(head, Bin::Mul, inv_arg, k7);
        let sum = k.m.bin(head, Bin::Add, count, inv_op);
        k.m.call(head, k.writes, vec![sum, k7]);
        let _guard = crate::emit::by_hash::enter_hash(0xDEAD_BEEF_1234_5678);
        k.m.optimise(DEFAULT);
        assert_eq!(home(&k.m, inv_op), Some(k.b), "auto-LICM must hoist loop-invariant op when hash != 0");
    }
}
