//! Tiered Async Cranelift JIT compiler for MiniJinja bytecode (`vm::Instructions`).
//!
//! Architecture:
//! - Tier 0: Stock MiniJinja bytecode interpreter (`vm::Executor`), zero cold tax.
//! - Profiler: Lock-free `JitSlot` attached to `CompiledTemplate` (`AtomicU64` heat + `AtomicU8` state + `AtomicPtr` native entry + `AtomicUsize` active readers).
//! - Tier 1: Background Cranelift 0.116 SSA compiler with bounded MPSC queue, W^X code-cache eviction (`JITModule::free_memory`),
//!   direct `Vec<u8>` output buffer codegen, loop-local fast slots, peephole super-instructions, and exact error/bailout propagation.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::thread;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlags, Value as ClifValue};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::compiler::instructions::{
    Instruction, Instructions, LocalId, LOOP_FLAG_RECURSIVE, MAX_LOCALS,
};
use crate::environment::Environment;
use crate::error::{Error, ErrorKind};
use crate::output::Output;
use crate::utils::{write_escaped, AutoEscape, UndefinedBehavior};
use crate::value::{ops, UndefinedType, Value, ValueRepr};
use crate::vm::context::Stack;
use crate::vm::{normalize_filter_test_name, process_err, Executor, State};

// =============================================================================
// GLOBAL TELEMETRY & CONFIGURATION
// =============================================================================

static JIT_COMPILES_TOTAL: AtomicU64 = AtomicU64::new(0);
static JIT_EVICTIONS_TOTAL: AtomicU64 = AtomicU64::new(0);
static JIT_BAILOUTS_TOTAL: AtomicU64 = AtomicU64::new(0);
static JIT_UNSUPPORTED_TOTAL: AtomicU64 = AtomicU64::new(0);
static JIT_TIER1_RENDERS_TOTAL: AtomicU64 = AtomicU64::new(0);
static JIT_TIER0_GUARD_SKIPS_TOTAL: AtomicU64 = AtomicU64::new(0);
static JIT_TIER0_UNSUPPORTED_RENDERS_TOTAL: AtomicU64 = AtomicU64::new(0);
static JIT_TIER0_COLD_RENDERS_TOTAL: AtomicU64 = AtomicU64::new(0);

#[cfg(unix)]
extern "C" fn dump_jit_stats_atexit() {
    let t1 = JIT_TIER1_RENDERS_TOTAL.load(Ordering::Relaxed);
    let g = JIT_TIER0_GUARD_SKIPS_TOTAL.load(Ordering::Relaxed);
    let u = JIT_TIER0_UNSUPPORTED_RENDERS_TOTAL.load(Ordering::Relaxed);
    let c = JIT_TIER0_COLD_RENDERS_TOTAL.load(Ordering::Relaxed);
    let t0 = g + u + c;
    if t1 + t0 > 0 {
        let line = format!(
            "[MINIJINJA_JIT_STATS] compiles={} unsupported_templates={} tier1_renders={} tier0_renders={} guard_skips={} unsupported_renders={} cold_renders={} bailouts={} evictions={}\n",
            JIT_COMPILES_TOTAL.load(Ordering::Relaxed),
            JIT_UNSUPPORTED_TOTAL.load(Ordering::Relaxed),
            t1,
            t0,
            g,
            u,
            c,
            JIT_BAILOUTS_TOTAL.load(Ordering::Relaxed),
            JIT_EVICTIONS_TOTAL.load(Ordering::Relaxed),
        );
        if let Ok(path) = std::env::var("MINIJINJA_JIT_LOG_STATS") {
            if path != "1" && !path.is_empty() {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                    use std::io::Write;
                    let _ = f.write_all(line.as_bytes());
                }
                return;
            }
        }
        eprint!("{line}");
    }
}

#[inline(always)]
fn maybe_register_stats_atexit() {
    #[cfg(unix)]
    {
        static REGISTERED: OnceLock<()> = OnceLock::new();
        REGISTERED.get_or_init(|| {
            if std::env::var_os("MINIJINJA_JIT_LOG_STATS").is_some() {
                extern "C" {
                    fn atexit(cb: extern "C" fn()) -> i32;
                }
                unsafe {
                    atexit(dump_jit_stats_atexit);
                }
            }
        });
    }
}

/// Telemetry snapshot for benchmarks and diagnostics.
#[derive(Debug, Clone, Copy, Default)]
pub struct JitStats {
    /// Total templates compiled to native machine code by Cranelift.
    pub compiles: u64,
    /// Total compiled modules evicted from the W^X code cache.
    pub evictions: u64,
    /// Total dynamic bailouts to Tier 0.
    pub bailouts: u64,
    /// Total templates marked unsupported (kept on Tier 0).
    pub unsupported: u64,
}

/// Returns a snapshot of global Cranelift JIT telemetry counters.
pub fn jit_stats() -> JitStats {
    JitStats {
        compiles: JIT_COMPILES_TOTAL.load(Ordering::Relaxed),
        evictions: JIT_EVICTIONS_TOTAL.load(Ordering::Relaxed),
        bailouts: JIT_BAILOUTS_TOTAL.load(Ordering::Relaxed),
        unsupported: JIT_UNSUPPORTED_TOTAL.load(Ordering::Relaxed),
    }
}

/// Resets global Cranelift JIT telemetry counters.
pub fn reset_jit_stats() {
    JIT_COMPILES_TOTAL.store(0, Ordering::Relaxed);
    JIT_EVICTIONS_TOTAL.store(0, Ordering::Relaxed);
    JIT_BAILOUTS_TOTAL.store(0, Ordering::Relaxed);
    JIT_UNSUPPORTED_TOTAL.store(0, Ordering::Relaxed);
}

static RUNTIME_THRESHOLD_OVERRIDE: AtomicU64 = AtomicU64::new(u64::MAX);
static RUNTIME_SYNC_OVERRIDE: AtomicU8 = AtomicU8::new(2); // 2 = unset, 0 = async, 1 = sync

/// Programmatically override the JIT promotion threshold (0 disables JIT, 1 = eager).
pub fn set_jit_threshold(threshold: Option<u64>) {
    RUNTIME_THRESHOLD_OVERRIDE.store(threshold.unwrap_or(u64::MAX), Ordering::Relaxed);
}

/// Programmatically force synchronous compilation (true) or async background compilation (false).
pub fn set_jit_sync(sync: Option<bool>) {
    RUNTIME_SYNC_OVERRIDE.store(
        match sync {
            None => 2,
            Some(false) => 0,
            Some(true) => 1,
        },
        Ordering::Relaxed,
    );
}

#[inline(always)]
fn jit_threshold() -> u64 {
    let ov = RUNTIME_THRESHOLD_OVERRIDE.load(Ordering::Relaxed);
    if ov != u64::MAX {
        return ov;
    }
    static ENV_THRESH: OnceLock<u64> = OnceLock::new();
    *ENV_THRESH.get_or_init(|| {
        std::env::var("MINIJINJA_JIT_THRESHOLD")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(16)
    })
}

#[inline(always)]
fn jit_is_sync() -> bool {
    let ov = RUNTIME_SYNC_OVERRIDE.load(Ordering::Relaxed);
    if ov != 2 {
        return ov == 1;
    }
    static ENV_SYNC: OnceLock<bool> = OnceLock::new();
    *ENV_SYNC.get_or_init(|| {
        if let Ok(v) = std::env::var("MINIJINJA_JIT_SYNC") {
            return v == "1" || v.eq_ignore_ascii_case("true");
        }
        // In T=1 torture mode, default to synchronous compile so even 1-render tests execute native JIT.
        jit_threshold() == 1
    })
}

fn jit_max_modules() -> usize {
    static ENV_MAX: OnceLock<usize> = OnceLock::new();
    *ENV_MAX.get_or_init(|| {
        std::env::var("MINIJINJA_JIT_MAX_MODULES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(256)
    })
}

// =============================================================================
// LOCK-FREE JIT SLOT & W^X CODE-CACHE EVICTION
// =============================================================================

const STATE_COLD: u8 = 0;
const STATE_QUEUED: u8 = 1;
const STATE_READY: u8 = 2;
const STATE_UNSUPPORTED: u8 = 3;

type JitEntryFn = unsafe extern "C" fn(*mut JitRuntime) -> u64;

pub(crate) struct CompiledArtifact {
    func: JitEntryFn,
    // Keep owned strings and constants alive as long as the JIT module is alive.
    _raw_strings: Vec<Box<[u8]>>,
    consts: Vec<Value>,
    slot_store_pcs: [Option<u32>; 16],
    module: Option<JITModule>,
}

// SAFETY: CompiledArtifact is immutable once published and only accessed via shared references
// while active_readers > 0. `JITModule` machine code is read-only executable memory.
unsafe impl Send for CompiledArtifact {}
unsafe impl Sync for CompiledArtifact {}

impl Drop for CompiledArtifact {
    fn drop(&mut self) {
        if let Some(module) = self.module.take() {
            // SAFETY: Only dropped after unlinking from JitSlot and waiting for active_readers == 0.
            unsafe {
                module.free_memory();
            }
        }
    }
}

pub(crate) struct JitSlot {
    heat: AtomicU64,
    state: AtomicU8,
    entry: AtomicPtr<CompiledArtifact>,
    active_readers: AtomicUsize,
}

impl JitSlot {
    pub(crate) fn new() -> Self {
        Self {
            heat: AtomicU64::new(0),
            state: AtomicU8::new(STATE_COLD),
            entry: AtomicPtr::new(ptr::null_mut()),
            active_readers: AtomicUsize::new(0),
        }
    }
}

impl Drop for JitSlot {
    fn drop(&mut self) {
        // If this slot was compiled synchronously (not owned by the background cache),
        // or still holds a pointer when dropped with zero readers, free it safely.
        // Background-cached slots keep an Arc<JitSlot> in the cache until evicted, so
        // Drop only runs after eviction has already nulled `entry` (unless sync-compiled).
        let ptr = self.entry.swap(ptr::null_mut(), Ordering::AcqRel);
        if !ptr.is_null() {
            JIT_TIER1_RENDERS_TOTAL.fetch_add(1, Ordering::Relaxed);
            unsafe {
                drop(Box::from_raw(ptr));
            }
        }
    }
}

struct ReaderGuard<'a>(&'a JitSlot);
impl Drop for ReaderGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.0.active_readers.fetch_sub(1, Ordering::Release);
    }
}

struct CompileJob {
    slot: Arc<JitSlot>,
    plan: OwnedPlan,
}

fn compiler_sender() -> &'static mpsc::SyncSender<CompileJob> {
    static TX: OnceLock<mpsc::SyncSender<CompileJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<CompileJob>(64);
        let max_modules = jit_max_modules();
        let _ = thread::Builder::new()
            .name("minijinja-cranelift-jit".to_string())
            .spawn(move || {
                let mut cache: VecDeque<(Arc<JitSlot>, *mut CompiledArtifact)> =
                    VecDeque::with_capacity(max_modules);
                let mut retired: Vec<(Arc<JitSlot>, *mut CompiledArtifact)> = Vec::new();

                while let Ok(job) = rx.recv() {
                    // Reclaim any previously evicted modules whose readers have drained.
                    retired.retain(|(s, ptr)| {
                        if s.active_readers.load(Ordering::Acquire) == 0 {
                            unsafe { drop(Box::from_raw(*ptr)) };
                            false
                        } else {
                            true
                        }
                    });

                    // If the template was already dropped externally (only cache/job holds Arc), skip.
                    if Arc::strong_count(&job.slot) <= 1 {
                        continue;
                    }

                    // LFU admission check BEFORE burning Cranelift compile CPU:
                    let mut victim_idx: Option<usize> = None;
                    if max_modules > 0 && cache.len() >= max_modules {
                        let new_heat = job.slot.heat.load(Ordering::Relaxed);
                        let mut min_idx = 0usize;
                        let mut min_heat = u64::MAX;
                        for (idx, (slot, _)) in cache.iter().enumerate() {
                            let h = if Arc::strong_count(slot) <= 1 {
                                0
                            } else {
                                slot.heat.load(Ordering::Relaxed)
                            };
                            if h < min_heat {
                                min_heat = h;
                                min_idx = idx;
                            }
                        }
                        if new_heat <= min_heat {
                            job.slot.state.store(STATE_COLD, Ordering::Release);
                            continue;
                        }
                        victim_idx = Some(min_idx);
                    }

                    match compile_plan(job.plan) {
                        Some(artifact) => {
                            let raw_ptr = Box::into_raw(Box::new(artifact));
                            // W^X bounded LFU cache eviction
                            if let Some(v_idx) = victim_idx {
                                if let Some((old_slot, old_ptr)) = cache.remove(v_idx) {
                                    old_slot.entry.store(ptr::null_mut(), Ordering::Release);
                                    old_slot.state.store(STATE_COLD, Ordering::Release);
                                    JIT_EVICTIONS_TOTAL.fetch_add(1, Ordering::Relaxed);
                                    if old_slot.active_readers.load(Ordering::Acquire) == 0 {
                                        unsafe { drop(Box::from_raw(old_ptr)) };
                                    } else {
                                        retired.push((old_slot, old_ptr));
                                    }
                                }
                            }
                            job.slot.entry.store(raw_ptr, Ordering::Release);
                            job.slot.state.store(STATE_READY, Ordering::Release);
                            JIT_COMPILES_TOTAL.fetch_add(1, Ordering::Relaxed);
                            cache.push_back((job.slot, raw_ptr));
                        }
                        None => {
                            job.slot.state.store(STATE_UNSUPPORTED, Ordering::Release);
                            JIT_UNSUPPORTED_TOTAL.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        tx
    })
}

// =============================================================================
// OWNED 'STATIC IR PLAN & PEEPHOLE FUSION
// =============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum CmpKind {
    Eq = 0,
    Ne = 1,
    Gt = 2,
    Gte = 3,
    Lt = 4,
    Lte = 5,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum BinOpKind {
    Add = 0,
    Sub = 1,
    Mul = 2,
    Div = 3,
    IntDiv = 4,
    Rem = 5,
    Pow = 6,
    Eq = 7,
    Ne = 8,
    Gt = 9,
    Gte = 10,
    Lt = 11,
    Lte = 12,
    StringConcat = 13,
    In = 14,
}

enum OwnedInsn {
    EmitRaw(String),
    StoreLocal(String),
    Lookup(String),
    GetAttr(String),
    GetItem,
    LoadConst(Value),
    BuildMap(usize),
    BuildList(Option<usize>),
    BuildTuple(Option<usize>),
    UnpackList(usize),
    BinOp(BinOpKind),
    Neg,
    Not,
    ApplyFilter(String, Option<u16>, LocalId),
    PerformTest(String, Option<u16>, LocalId),
    Emit,
    PushLoop(u8),
    PushWith,
    Iterate(u32),
    PushDidNotIterate,
    PopFrame,
    PopLoopFrame,
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfFalseOrPop(u32),
    JumpIfTrueOrPop(u32),
    CallFunction(String, Option<u16>),
    CallMethod(String, Option<u16>),
    DupTop,
    DiscardTop,
    Swap,
}

struct OwnedPlan {
    insns: Vec<OwnedInsn>,
    jump_targets: HashSet<usize>,
    /// Maps (loop_start_pc..=loop_end_pc) pure-loop variable names to fast local slots `0..16`.
    /// For each pc, `fast_slot_at_pc[pc]` = `Some(slot)` if `StoreLocal`/`Lookup` at `pc` uses fast slot `slot`.
    fast_slots: Vec<Option<u8>>,
    /// For each loop `PushLoop` pc, which fast slots belong to that loop (for flushing on error/bailout).
    loop_slot_names: Vec<Option<String>>,
}

fn lower_to_owned_plan(instructions: &Instructions<'_>) -> Option<OwnedPlan> {
    let raw = &instructions.instructions;
    if raw.is_empty() {
        return None;
    }

    let mut insns = Vec::with_capacity(raw.len());
    let mut jump_targets = HashSet::new();

    for instr in raw {
        let owned = match instr {
            Instruction::EmitRaw(s) => OwnedInsn::EmitRaw((*s).to_owned()),
            Instruction::StoreLocal(s) => OwnedInsn::StoreLocal((*s).to_owned()),
            Instruction::Lookup(s) => OwnedInsn::Lookup((*s).to_owned()),
            Instruction::GetAttr(s) => OwnedInsn::GetAttr((*s).to_owned()),
            Instruction::GetItem => OwnedInsn::GetItem,
            Instruction::LoadConst(v) => OwnedInsn::LoadConst(v.clone()),
            Instruction::BuildMap(n) => OwnedInsn::BuildMap(*n),
            Instruction::BuildList(n) => OwnedInsn::BuildList(*n),
            Instruction::BuildTuple(n) => OwnedInsn::BuildTuple(*n),
            Instruction::UnpackList(n) => OwnedInsn::UnpackList(*n),
            Instruction::Add => OwnedInsn::BinOp(BinOpKind::Add),
            Instruction::Sub => OwnedInsn::BinOp(BinOpKind::Sub),
            Instruction::Mul => OwnedInsn::BinOp(BinOpKind::Mul),
            Instruction::Div => OwnedInsn::BinOp(BinOpKind::Div),
            Instruction::IntDiv => OwnedInsn::BinOp(BinOpKind::IntDiv),
            Instruction::Rem => OwnedInsn::BinOp(BinOpKind::Rem),
            Instruction::Pow => OwnedInsn::BinOp(BinOpKind::Pow),
            Instruction::Neg => OwnedInsn::Neg,
            Instruction::Eq => OwnedInsn::BinOp(BinOpKind::Eq),
            Instruction::Ne => OwnedInsn::BinOp(BinOpKind::Ne),
            Instruction::Gt => OwnedInsn::BinOp(BinOpKind::Gt),
            Instruction::Gte => OwnedInsn::BinOp(BinOpKind::Gte),
            Instruction::Lt => OwnedInsn::BinOp(BinOpKind::Lt),
            Instruction::Lte => OwnedInsn::BinOp(BinOpKind::Lte),
            Instruction::Not => OwnedInsn::Not,
            Instruction::StringConcat => OwnedInsn::BinOp(BinOpKind::StringConcat),
            Instruction::In => OwnedInsn::BinOp(BinOpKind::In),
            Instruction::ApplyFilter(name, argc, lid) => {
                OwnedInsn::ApplyFilter((*name).to_owned(), *argc, *lid)
            }
            Instruction::PerformTest(name, argc, lid) => {
                OwnedInsn::PerformTest((*name).to_owned(), *argc, *lid)
            }
            Instruction::Emit => OwnedInsn::Emit,
            Instruction::PushLoop(flags) => {
                if (*flags & LOOP_FLAG_RECURSIVE) != 0 {
                    return None;
                }
                OwnedInsn::PushLoop(*flags)
            }
            Instruction::PushWith => OwnedInsn::PushWith,
            Instruction::Iterate(t) => {
                jump_targets.insert(*t as usize);
                OwnedInsn::Iterate(*t)
            }
            Instruction::PushDidNotIterate => OwnedInsn::PushDidNotIterate,
            Instruction::PopFrame => OwnedInsn::PopFrame,
            Instruction::PopLoopFrame => OwnedInsn::PopLoopFrame,
            Instruction::Jump(t) => {
                jump_targets.insert(*t as usize);
                OwnedInsn::Jump(*t)
            }
            Instruction::JumpIfFalse(t) => {
                jump_targets.insert(*t as usize);
                OwnedInsn::JumpIfFalse(*t)
            }
            Instruction::JumpIfFalseOrPop(t) => {
                jump_targets.insert(*t as usize);
                OwnedInsn::JumpIfFalseOrPop(*t)
            }
            Instruction::JumpIfTrueOrPop(t) => {
                jump_targets.insert(*t as usize);
                OwnedInsn::JumpIfTrueOrPop(*t)
            }
            Instruction::CallFunction(name, argc) => {
                if *name == "super" || *name == "loop" {
                    return None;
                }
                OwnedInsn::CallFunction((*name).to_owned(), *argc)
            }
            Instruction::CallMethod(name, argc) => OwnedInsn::CallMethod((*name).to_owned(), *argc),
            Instruction::DupTop => OwnedInsn::DupTop,
            Instruction::DiscardTop => OwnedInsn::DiscardTop,
            Instruction::Swap => OwnedInsn::Swap,
            // Unsupported opcodes (macros, blocks, includes, capture, autoescape switching, etc.) -> Tier 0
            _ => return None,
        };
        insns.push(owned);
    }

    // Analyze pure single-level loops for fast loop-local slots (eliminates BTreeMap lookups in hot loops!).
    let mut fast_slots = vec![None; insns.len()];
    let mut loop_slot_names: Vec<Option<String>> = vec![None; 16];
    let mut next_slot: u8 = 0;

    let mut i = 0;
    while i < insns.len() {
        if let OwnedInsn::PushLoop(_) = insns[i] {
            // Find matching PopLoopFrame at depth 0
            let mut depth = 1usize;
            let mut end_pc = None;
            let mut has_side_effect_call = false;
            for j in (i + 1)..insns.len() {
                match &insns[j] {
                    OwnedInsn::PushLoop(_) | OwnedInsn::PushWith => {
                        depth += 1;
                        has_side_effect_call = true; // nested frame: keep simple & safe
                    }
                    OwnedInsn::PopLoopFrame | OwnedInsn::PopFrame => {
                        depth -= 1;
                        if depth == 0 {
                            end_pc = Some(j);
                            break;
                        }
                    }
                    OwnedInsn::CallFunction(_, _)
                    | OwnedInsn::CallMethod(_, _)
                    | OwnedInsn::PerformTest(_, _, _) => {
                        has_side_effect_call = true;
                    }
                    OwnedInsn::ApplyFilter(name, Some(1), _)
                        if matches!(name.as_str(), "upper" | "lower") => {}
                    OwnedInsn::ApplyFilter(_, _, _) => {
                        has_side_effect_call = true;
                    }
                    _ => {}
                }
            }
            if let Some(end) = end_pc {
                if !has_side_effect_call && next_slot < 12 {
                    // Only promote variables that are unconditionally stored immediately after Iterate
                    // (e.g. `Iterate -> StoreLocal("r")` or `Iterate -> UnpackList(2) -> StoreLocal("k") -> StoreLocal("v")`)
                    // and never stored conditionally inside the loop.
                    let mut loop_vars: HashMap<String, u8> = HashMap::new();
                    let mut store_counts: HashMap<String, usize> = HashMap::new();
                    for j in (i + 1)..end {
                        if let OwnedInsn::StoreLocal(ref name) = insns[j] {
                            *store_counts.entry(name.clone()).or_insert(0) += 1;
                        }
                    }
                    // Verify stores happen right at the loop header (immediately after Iterate or UnpackList)
                    let mut header_ok = true;
                    if i + 2 < end {
                        if let OwnedInsn::Iterate(_) = insns[i + 1] {
                            let mut h = i + 2;
                            if let OwnedInsn::UnpackList(_) = insns[h] {
                                h += 1;
                            }
                            while h < end {
                                if let OwnedInsn::StoreLocal(ref name) = insns[h] {
                                    if store_counts.get(name).copied() == Some(1)
                                        && name != "loop"
                                        && next_slot < 16
                                    {
                                        let s = next_slot;
                                        next_slot += 1;
                                        loop_vars.insert(name.clone(), s);
                                        loop_slot_names[s as usize] = Some(name.clone());
                                        fast_slots[h] = Some(s);
                                    } else {
                                        header_ok = false;
                                    }
                                    h += 1;
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                    if header_ok && !loop_vars.is_empty() {
                        for j in (i + 1)..end {
                            if let OwnedInsn::Lookup(ref name) = insns[j] {
                                if let Some(&s) = loop_vars.get(name) {
                                    fast_slots[j] = Some(s);
                                }
                            }
                        }
                    }
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }

    Some(OwnedPlan {
        insns,
        jump_targets,
        fast_slots,
        loop_slot_names,
    })
}

// =============================================================================
// RUNTIME CONTEXT & DIRECT OUTPUT BUFFER
// =============================================================================

#[repr(C)]
struct JitOutBuf {
    ptr: *mut u8,
    len: usize,
    cap: usize,
}

#[repr(C)]
struct JitRuntime<'a, 'out, 'template, 'env> {
    /// Offset 0..24: Directly read/written by Cranelift native code for inline EmitRaw!
    out_buf: JitOutBuf,
    /// True if `out_buf` directly aliases `Output`'s underlying `String`'s `Vec<u8>`.
    /// False if `out_buf` aliases `scratch` (which flushes into `out`).
    is_direct_string: bool,
    scratch: Vec<u8>,
    state: &'a mut State<'template, 'env>,
    out: &'a mut Output<'out>,
    stack: Stack,
    consts_ptr: *const Value,
    consts_len: usize,
    strict_undefined: bool,
    html_escape: bool,
    hot_filters_ok: bool,
    loaded_filters: [Option<&'env Value>; MAX_LOCALS],
    loaded_tests: [Option<&'env Value>; MAX_LOCALS],
    fast_locals: [Value; 16],
    slot_store_pcs: [Option<u32>; 16],
    error: Option<Error>,
}

impl Drop for JitRuntime<'_, '_, '_, '_> {
    fn drop(&mut self) {
        // Unwind-safe length synchronization back to the backing String/Vec.
        self.sync_out_len_to_backing();
    }
}

impl<'a, 'out, 'template, 'env> JitRuntime<'a, 'out, 'template, 'env> {
    #[inline(always)]
    fn sync_out_len_to_backing(&mut self) {
        if self.is_direct_string {
            if let Some(s) = self.out.direct_string_mut() {
                unsafe {
                    s.as_mut_vec().set_len(self.out_buf.len);
                }
            }
        } else {
            unsafe {
                self.scratch.set_len(self.out_buf.len);
            }
        }
    }

    #[inline(always)]
    fn refresh_out_buf_from_backing(&mut self) {
        if self.is_direct_string {
            if let Some(s) = self.out.direct_string_mut() {
                let v = unsafe { s.as_mut_vec() };
                self.out_buf.ptr = v.as_mut_ptr();
                self.out_buf.len = v.len();
                self.out_buf.cap = v.capacity();
            }
        } else {
            self.out_buf.ptr = self.scratch.as_mut_ptr();
            self.out_buf.len = self.scratch.len();
            self.out_buf.cap = self.scratch.capacity();
        }
    }

    #[inline(always)]
    fn ensure_cap(&mut self, additional: usize) -> Result<(), Error> {
        if self.out_buf.len + additional <= self.out_buf.cap {
            return Ok(());
        }
        self.ensure_cap_cold(additional)
    }

    #[cold]
    fn ensure_cap_cold(&mut self, additional: usize) -> Result<(), Error> {
        self.sync_out_len_to_backing();
        if self.is_direct_string {
            if let Some(s) = self.out.direct_string_mut() {
                s.reserve(additional);
            }
        } else {
            // Flush scratch buffer to `out`
            if !self.scratch.is_empty() {
                let text = unsafe { std::str::from_utf8_unchecked(&self.scratch) };
                self.out.write_str(text).map_err(Error::from)?;
                self.scratch.clear();
            }
            if self.scratch.capacity() < additional {
                self.scratch.reserve(additional);
            }
        }
        self.refresh_out_buf_from_backing();
        Ok(())
    }

    fn flush_to_output(&mut self) -> Result<(), Error> {
        self.sync_out_len_to_backing();
        if !self.is_direct_string && !self.scratch.is_empty() {
            let text = unsafe { std::str::from_utf8_unchecked(&self.scratch) };
            self.out.write_str(text).map_err(Error::from)?;
            self.scratch.clear();
            self.refresh_out_buf_from_backing();
        }
        Ok(())
    }

    #[inline(always)]
    fn push_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.ensure_cap(bytes.len())?;
        unsafe {
            ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.out_buf.ptr.add(self.out_buf.len),
                bytes.len(),
            );
            self.out_buf.len += bytes.len();
        }
        Ok(())
    }

    /// Fast inline ASCII HTML escaper matching `minijinja::utils::HtmlEscape` byte-for-byte.
    #[inline(always)]
    fn push_html_escaped_str(&mut self, s: &str) -> Result<(), Error> {
        let bytes = s.as_bytes();
        let mut start = 0usize;
        // Fast scan: if no special chars in [b'"'..=b'>'], single memcpy!
        for (i, &b) in bytes.iter().enumerate() {
            if b.wrapping_sub(b'"') <= b'>' - b'"' {
                let esc: &[u8] = match b {
                    b'<' => b"&lt;",
                    b'>' => b"&gt;",
                    b'&' => b"&amp;",
                    b'"' => b"&quot;",
                    b'\'' => b"&#x27;",
                    b'/' => b"&#x2f;",
                    _ => continue,
                };
                if start < i {
                    self.push_bytes(&bytes[start..i])?;
                }
                self.push_bytes(esc)?;
                start = i + 1;
            }
        }
        if start < bytes.len() {
            self.push_bytes(&bytes[start..])?;
        }
        Ok(())
    }

    /// Single-pass ASCII uppercase/lowercase + HTML escape directly into `out_buf` (zero temp String!).
    #[inline(always)]
    fn push_case_escaped_str(&mut self, s: &str, upper: bool) -> Result<(), Error> {
        if !s.is_ascii() {
            let converted = if upper {
                s.to_uppercase()
            } else {
                s.to_lowercase()
            };
            return if self.html_escape {
                self.push_html_escaped_str(&converted)
            } else {
                self.push_bytes(converted.as_bytes())
            };
        }
        let bytes = s.as_bytes();
        // Worst case: every byte escapes to 6 bytes (`&#x27;`), reserve conservatively or grow on demand
        if !self.html_escape {
            self.ensure_cap(bytes.len())?;
            unsafe {
                let dst = self.out_buf.ptr.add(self.out_buf.len);
                if upper {
                    for (i, &b) in bytes.iter().enumerate() {
                        *dst.add(i) = b.to_ascii_uppercase();
                    }
                } else {
                    for (i, &b) in bytes.iter().enumerate() {
                        *dst.add(i) = b.to_ascii_lowercase();
                    }
                }
                self.out_buf.len += bytes.len();
            }
            return Ok(());
        }
        // HTML escape + ASCII case conversion in one pass
        self.ensure_cap(bytes.len() * 6)?;
        unsafe {
            let mut dst = self.out_buf.ptr.add(self.out_buf.len);
            let start_dst = dst;
            for &b in bytes {
                if b.wrapping_sub(b'"') <= b'>' - b'"' {
                    let esc: &[u8] = match b {
                        b'<' => b"&lt;",
                        b'>' => b"&gt;",
                        b'&' => b"&amp;",
                        b'"' => b"&quot;",
                        b'\'' => b"&#x27;",
                        b'/' => b"&#x2f;",
                        _ => {
                            *dst = if upper {
                                b.to_ascii_uppercase()
                            } else {
                                b.to_ascii_lowercase()
                            };
                            dst = dst.add(1);
                            continue;
                        }
                    };
                    ptr::copy_nonoverlapping(esc.as_ptr(), dst, esc.len());
                    dst = dst.add(esc.len());
                } else {
                    *dst = if upper {
                        b.to_ascii_uppercase()
                    } else {
                        b.to_ascii_lowercase()
                    };
                    dst = dst.add(1);
                }
            }
            self.out_buf.len += dst.offset_from(start_dst) as usize;
        }
        Ok(())
    }

    #[inline(always)]
    fn emit_value_fast(&mut self, value: &Value) -> Result<(), Error> {
        if self.strict_undefined
            && matches!(value.0, ValueRepr::Undefined(UndefinedType::Default, _))
        {
            return Err(Error::undefined(value));
        }
        match &value.0 {
            ValueRepr::String(s, crate::value::StringType::Safe) => self.push_bytes(s.as_bytes()),
            ValueRepr::String(s, crate::value::StringType::Normal) => {
                if self.html_escape {
                    self.push_html_escaped_str(s)
                } else {
                    self.push_bytes(s.as_bytes())
                }
            }
            ValueRepr::SmallStr(s) => {
                let st = s.as_str();
                if self.html_escape {
                    self.push_html_escaped_str(st)
                } else {
                    self.push_bytes(st.as_bytes())
                }
            }
            ValueRepr::I64(n) => {
                #[cfg(feature = "speedups")]
                {
                    let mut buf = itoa::Buffer::new();
                    self.push_bytes(buf.format(*n).as_bytes())
                }
                #[cfg(not(feature = "speedups"))]
                {
                    let s = n.to_string();
                    self.push_bytes(s.as_bytes())
                }
            }
            ValueRepr::U64(n) => {
                #[cfg(feature = "speedups")]
                {
                    let mut buf = itoa::Buffer::new();
                    self.push_bytes(buf.format(*n).as_bytes())
                }
                #[cfg(not(feature = "speedups"))]
                {
                    let s = n.to_string();
                    self.push_bytes(s.as_bytes())
                }
            }
            ValueRepr::Bool(b) => self.push_bytes(if *b { b"True" } else { b"False" }),
            ValueRepr::None => self.push_bytes(b"None"),
            ValueRepr::Undefined(_, _) => Ok(()),
            _ => {
                // Flush direct buffer, delegate complex types (F64, Object, I128, Bytes, Invalid)
                // to exact upstream `write_escaped` for 100% compatibility!
                self.flush_to_output()?;
                if self.is_direct_string {
                    self.sync_out_len_to_backing();
                }
                let rv = write_escaped(self.out, self.state.auto_escape(), value);
                self.refresh_out_buf_from_backing();
                rv
            }
        }
    }

    #[cold]
    fn set_err(&mut self, mut err: Error, pc: u32) -> i32 {
        for slot in 0..16 {
            if let Some(store_pc) = self.slot_store_pcs[slot] {
                if !self.fast_locals[slot].is_undefined() {
                    if let Some(Instruction::StoreLocal(name)) =
                        self.state.instructions.get(store_pc)
                    {
                        self.state.ctx.store(
                            #[cfg(feature = "macros")]
                            &mut self.state.closures,
                            name,
                            self.fast_locals[slot].clone(),
                        );
                    }
                }
            }
        }
        process_err(&mut err, pc, self.state);
        self.error = Some(err);
        1
    }

    #[inline(always)]
    fn get_const(&self, idx: usize) -> &Value {
        unsafe { &*self.consts_ptr.add(idx) }
    }

    #[inline(always)]
    fn undef_origin(&mut self, _pc: u32) -> crate::value::UndefinedOrigin {
        #[cfg(feature = "debug")]
        {
            if self.state.env().debug() {
                self.state.make_undefined_origin(_pc)
            } else {
                crate::value::UndefinedOrigin::NONE
            }
        }
        #[cfg(not(feature = "debug"))]
        {
            crate::value::UndefinedOrigin::NONE
        }
    }
}

// =============================================================================
// EXTERN "C" RUNTIME HELPERS CALLED BY CRANELIFT NATIVE CODE
// =============================================================================

unsafe extern "C" fn jit_rt_grow_out(rt: *mut JitRuntime, additional: usize, pc: u32) -> i32 {
    let rt = &mut *rt;
    match rt.ensure_cap_cold(additional) {
        Ok(()) => 0,
        Err(e) => rt.set_err(e, pc),
    }
}

unsafe extern "C" fn jit_rt_emit_raw(
    rt: *mut JitRuntime,
    ptr: *const u8,
    len: usize,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let slice = std::slice::from_raw_parts(ptr, len);
    match rt.push_bytes(slice) {
        Ok(()) => 0,
        Err(e) => rt.set_err(e, pc),
    }
}

unsafe extern "C" fn jit_rt_emit_top(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    let val = rt.stack.pop();
    match rt.emit_value_fast(&val) {
        Ok(()) => 0,
        Err(e) => rt.set_err(e, pc),
    }
}

unsafe extern "C" fn jit_rt_lookup(
    rt: *mut JitRuntime,
    name_ptr: *const u8,
    name_len: usize,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let name = std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len));
    let val = match rt.state.lookup(name) {
        Some(v) => match v.validate() {
            Ok(valid) => valid,
            Err(e) => return rt.set_err(e, pc),
        },
        None => Value::undefined_with_origin(rt.undef_origin(pc)),
    };
    rt.stack.push(val);
    0
}

unsafe extern "C" fn jit_rt_lookup_slot(rt: *mut JitRuntime, slot: u32) {
    let rt = &mut *rt;
    let val = rt.fast_locals[slot as usize].clone();
    rt.stack.push(val);
}

unsafe extern "C" fn jit_rt_store_local_pc(rt: *mut JitRuntime, pc: u32) {
    let rt = &mut *rt;
    let val = rt.stack.pop();
    if let Some(Instruction::StoreLocal(name)) = rt.state.instructions.get(pc) {
        rt.state.ctx.store(
            #[cfg(feature = "macros")]
            &mut rt.state.closures,
            name,
            val,
        );
    }
}

unsafe extern "C" fn jit_rt_store_slot(rt: *mut JitRuntime, slot: u32) {
    let rt = &mut *rt;
    rt.fast_locals[slot as usize] = rt.stack.pop();
}

unsafe extern "C" fn jit_rt_get_attr(
    rt: *mut JitRuntime,
    attr_ptr: *const u8,
    attr_len: usize,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let attr = std::str::from_utf8_unchecked(std::slice::from_raw_parts(attr_ptr, attr_len));
    let a = rt.stack.pop();
    let v = match a.get_attr_fast(attr) {
        Some(val) => match val.validate() {
            Ok(valid) => valid,
            Err(e) => return rt.set_err(e, pc),
        },
        None => match rt.state.undefined_behavior().handle_undefined(&a, rt.undef_origin(pc)) {
            Ok(u) => u,
            Err(e) => return rt.set_err(e, pc),
        },
    };
    rt.stack.push(v);
    0
}

unsafe extern "C" fn jit_rt_get_item(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    let idx = rt.stack.pop();
    let container = rt.stack.pop();
    let v = match container.get_item_opt(&idx) {
        Some(val) => match val.validate() {
            Ok(valid) => valid,
            Err(e) => return rt.set_err(e, pc),
        },
        None => match rt.state.undefined_behavior().handle_undefined(&container, rt.undef_origin(pc)) {
            Ok(u) => u,
            Err(e) => return rt.set_err(e, pc),
        },
    };
    rt.stack.push(v);
    0
}

unsafe extern "C" fn jit_rt_load_const(rt: *mut JitRuntime, const_idx: u32) {
    let rt = &mut *rt;
    let v = rt.get_const(const_idx as usize).clone();
    rt.stack.push(v);
}

unsafe extern "C" fn jit_rt_build_list(rt: *mut JitRuntime, n: i64) {
    let rt = &mut *rt;
    let count = if n < 0 {
        rt.stack.pop().as_usize().unwrap()
    } else {
        n as usize
    };
    let mut v = Vec::with_capacity(count);
    for _ in 0..count {
        v.push(rt.stack.pop());
    }
    v.reverse();
    rt.stack.push(Value::from(v));
}

unsafe extern "C" fn jit_rt_build_tuple(rt: *mut JitRuntime, n: i64) {
    let rt = &mut *rt;
    let count = if n < 0 {
        rt.stack.pop().as_usize().unwrap()
    } else {
        n as usize
    };
    let mut v = Vec::with_capacity(count);
    for _ in 0..count {
        v.push(rt.stack.pop());
    }
    v.reverse();
    rt.stack.push(Value::from(crate::value::Tuple::from(v)));
}

unsafe extern "C" fn jit_rt_build_map(rt: *mut JitRuntime, pair_count: usize) {
    let rt = &mut *rt;
    let mut map = crate::value::value_map_with_capacity(pair_count);
    let mut pairs = Vec::with_capacity(pair_count);
    for _ in 0..pair_count {
        let val = rt.stack.pop();
        let key = rt.stack.pop();
        pairs.push((key, val));
    }
    for (k, v) in pairs.into_iter().rev() {
        map.insert(k, v);
    }
    rt.stack.push(Value::from(map));
}

unsafe extern "C" fn jit_rt_unpack_list(rt: *mut JitRuntime, count: usize, pc: u32) -> i32 {
    let rt = &mut *rt;
    match Executor::unpack_list(&mut rt.stack, count) {
        Ok(()) => 0,
        Err(e) => rt.set_err(e, pc),
    }
}

unsafe extern "C" fn jit_rt_binop(rt: *mut JitRuntime, op_u8: u32, pc: u32) -> i32 {
    let rt = &mut *rt;
    let b = rt.stack.pop();
    let a = rt.stack.pop();
    let res = match op_u8 as u8 {
        0 => {
            if a.kind() == crate::value::ValueKind::String
                && b.kind() == crate::value::ValueKind::String
                && ops::needs_markup_concat(rt.state, &a, &b)
            {
                ops::markup_concat(rt.state, &a, &b)
            } else {
                ops::add(&a, &b)
            }
        }
        1 => ops::sub(&a, &b),
        2 => ops::mul(&a, &b),
        3 => ops::div(&a, &b),
        4 => ops::int_div(&a, &b),
        5 => ops::rem(&a, &b),
        6 => ops::pow(&a, &b),
        7..=12 => {
            let ub = rt.state.undefined_behavior();
            if let Err(e) = ub.assert_value_not_undefined(&a) {
                Err(e)
            } else if let Err(e) = ub.assert_value_not_undefined(&b) {
                Err(e)
            } else {
                Ok(Value::from(match op_u8 as u8 {
                    7 => a == b,
                    8 => a != b,
                    9 => a > b,
                    10 => a >= b,
                    11 => a < b,
                    12 => a <= b,
                    _ => unreachable!(),
                }))
            }
        }
        13 => {
            let ub = rt.state.undefined_behavior();
            if let Err(e) = ub.assert_value_not_undefined(&a) {
                Err(e)
            } else if let Err(e) = ub.assert_value_not_undefined(&b) {
                Err(e)
            } else if ops::needs_markup_concat(rt.state, &a, &b) {
                ops::markup_concat(rt.state, &a, &b)
            } else {
                Ok(ops::string_concat(a, &b))
            }
        }
        14 => {
            if let Err(e) = rt.state.undefined_behavior().assert_iterable(&b) {
                Err(e)
            } else if let Err(e) = rt.state.undefined_behavior().assert_value_not_undefined(&a) {
                Err(e)
            } else {
                ops::contains(Some(rt.state), &b, &a)
            }
        }
        _ => unreachable!(),
    };
    match res {
        Ok(v) => {
            rt.stack.push(v);
            0
        }
        Err(e) => rt.set_err(e, pc),
    }
}

unsafe extern "C" fn jit_rt_neg(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    let a = rt.stack.pop();
    match ops::neg(&a) {
        Ok(v) => {
            rt.stack.push(v);
            0
        }
        Err(e) => rt.set_err(e, pc),
    }
}

unsafe extern "C" fn jit_rt_not(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    let a = rt.stack.pop();
    match rt.state.undefined_behavior().is_true(&a) {
        Ok(t) => {
            rt.stack.push(Value::from(!t));
            0
        }
        Err(e) => rt.set_err(e, pc),
    }
}

unsafe extern "C" fn jit_rt_push_loop(rt: *mut JitRuntime, flags: u32, pc: u32) -> i32 {
    let rt = &mut *rt;
    let a = rt.stack.pop();
    match Executor::push_loop(rt.state, a, flags as u8, pc, None) {
        Ok(()) => 0,
        Err(e) => rt.set_err(e, pc),
    }
}

unsafe extern "C" fn jit_rt_push_with(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    match rt.state.ctx.push_frame(crate::vm::context::Frame::default()) {
        Ok(()) => 0,
        Err(e) => rt.set_err(e, pc),
    }
}

/// Returns: 1 = pushed next item, 0 = loop exhausted (jump to target), -1 = error.
unsafe extern "C" fn jit_rt_iterate(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    match rt.state.ctx.next_loop_item() {
        Some(item) => match item.validate() {
            Ok(v) => {
                rt.stack.push(v);
                1
            }
            Err(e) => {
                rt.set_err(e, pc);
                -1
            }
        },
        None => 0,
    }
}

/// Fused Iterate + StoreLocal into fast slot! Zero Stack push/pop, zero BTreeMap insert!
/// Returns: 1 = stored item into fast slot, 0 = loop exhausted, -1 = error.
unsafe extern "C" fn jit_rt_iterate_slot(rt: *mut JitRuntime, slot: u32, pc: u32) -> i32 {
    let rt = &mut *rt;
    match rt.state.ctx.next_loop_item() {
        Some(item) => match item.validate() {
            Ok(v) => {
                rt.fast_locals[slot as usize] = v;
                1
            }
            Err(e) => {
                rt.set_err(e, pc);
                -1
            }
        },
        None => 0,
    }
}

unsafe extern "C" fn jit_rt_push_did_not_iterate(rt: *mut JitRuntime) {
    let rt = &mut *rt;
    let did_not = rt
        .state
        .ctx
        .current_loop()
        .unwrap()
        .did_not_iterate();
    rt.stack.push(Value::from(did_not));
}

unsafe extern "C" fn jit_rt_pop_frame(rt: *mut JitRuntime) {
    let rt = &mut *rt;
    rt.state.ctx.pop_frame();
}

/// Pops top of stack and returns: 1 = truthy, 0 = falsy, -1 = error.
unsafe extern "C" fn jit_rt_pop_is_true(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    let a = rt.stack.pop();
    match rt.state.undefined_behavior().is_true(&a) {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(e) => {
            rt.set_err(e, pc);
            -1
        }
    }
}

/// Peeks top of stack for JumpIfFalseOrPop (if false: keep on stack and return 0; if true: pop and return 1).
unsafe extern "C" fn jit_rt_jump_if_false_or_pop(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    let truthy = match rt.state.undefined_behavior().is_true(rt.stack.peek()) {
        Ok(b) => b,
        Err(e) => {
            rt.set_err(e, pc);
            return -1;
        }
    };
    if truthy {
        rt.stack.pop();
        1
    } else {
        0
    }
}

/// Peeks top of stack for JumpIfTrueOrPop (if true: keep on stack and return 1; if false: pop and return 0).
unsafe extern "C" fn jit_rt_jump_if_true_or_pop(rt: *mut JitRuntime, pc: u32) -> i32 {
    let rt = &mut *rt;
    let truthy = match rt.state.undefined_behavior().is_true(rt.stack.peek()) {
        Ok(b) => b,
        Err(e) => {
            rt.set_err(e, pc);
            return -1;
        }
    };
    if truthy {
        1
    } else {
        rt.stack.pop();
        0
    }
}

unsafe extern "C" fn jit_rt_dup_top(rt: *mut JitRuntime) {
    let rt = &mut *rt;
    let v = rt.stack.peek().clone();
    rt.stack.push(v);
}

unsafe extern "C" fn jit_rt_discard_top(rt: *mut JitRuntime) {
    let rt = &mut *rt;
    rt.stack.pop();
}

unsafe extern "C" fn jit_rt_swap(rt: *mut JitRuntime) {
    let rt = &mut *rt;
    let a = rt.stack.pop();
    let b = rt.stack.pop();
    rt.stack.push(a);
    rt.stack.push(b);
}

unsafe extern "C" fn jit_rt_apply_filter(
    rt: *mut JitRuntime,
    name_ptr: *const u8,
    name_len: usize,
    arg_count: i32,
    local_id: u32,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let name = std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len));
    let norm = normalize_filter_test_name(name);
    let idx = local_id as u8;
    let filter = if idx == !0 {
        rt.state.env().get_filter(norm.as_ref())
    } else if let Some(Some(f)) = rt.loaded_filters.get(idx as usize) {
        Some(*f)
    } else {
        let f = rt.state.env().get_filter(norm.as_ref());
        if let Some(fv) = f {
            rt.loaded_filters[idx as usize] = Some(fv);
        }
        f
    };
    let filter = match filter {
        Some(f) => f,
        None => {
            return rt.set_err(
                Error::new(
                    ErrorKind::UnknownFilter,
                    format!("filter {} is unknown", norm.as_ref()),
                ),
                pc,
            );
        }
    };
    let opt_argc = if arg_count < 0 {
        None
    } else {
        Some(arg_count as u16)
    };
    let args = rt.stack.get_call_args(opt_argc);
    let n = args.len();
    let rv = match filter.call(rt.state, args) {
        Ok(v) => v,
        Err(e) => return rt.set_err(e, pc),
    };
    rt.stack.drop_top(n);
    rt.stack.push(rv);
    0
}

unsafe extern "C" fn jit_rt_perform_test(
    rt: *mut JitRuntime,
    name_ptr: *const u8,
    name_len: usize,
    arg_count: i32,
    local_id: u32,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let name = std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len));
    let norm = normalize_filter_test_name(name);
    let idx = local_id as u8;
    let test = if idx == !0 {
        rt.state.env().get_test(norm.as_ref())
    } else if let Some(Some(t)) = rt.loaded_tests.get(idx as usize) {
        Some(*t)
    } else {
        let t = rt.state.env().get_test(norm.as_ref());
        if let Some(tv) = t {
            rt.loaded_tests[idx as usize] = Some(tv);
        }
        t
    };
    let test = match test {
        Some(t) => t,
        None => {
            return rt.set_err(
                Error::new(
                    ErrorKind::UnknownTest,
                    format!("test {} is unknown", norm.as_ref()),
                ),
                pc,
            );
        }
    };
    let opt_argc = if arg_count < 0 {
        None
    } else {
        Some(arg_count as u16)
    };
    let args = rt.stack.get_call_args(opt_argc);
    let n = args.len();
    let rv = match test.call(rt.state, args) {
        Ok(v) => v,
        Err(e) => return rt.set_err(e, pc),
    };
    rt.stack.drop_top(n);
    rt.stack.push(Value::from(rv.is_true()));
    0
}

unsafe extern "C" fn jit_rt_call_function(
    rt: *mut JitRuntime,
    name_ptr: *const u8,
    name_len: usize,
    arg_count: i32,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let name = std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len));
    let opt_argc = if arg_count < 0 {
        None
    } else {
        Some(arg_count as u16)
    };
    let func = match rt.state.lookup(name) {
        Some(f) => f,
        None => {
            return rt.set_err(
                Error::new(
                    ErrorKind::UnknownFunction,
                    format!("{} is unknown", name),
                ),
                pc,
            );
        }
    };
    let args = rt.stack.get_call_args(opt_argc);
    let n = args.len();
    let rv = match func.call(rt.state, args) {
        Ok(v) => v,
        Err(e) => return rt.set_err(e, pc),
    };
    rt.stack.drop_top(n);
    rt.stack.push(rv);
    0
}

unsafe extern "C" fn jit_rt_call_method(
    rt: *mut JitRuntime,
    name_ptr: *const u8,
    name_len: usize,
    arg_count: i32,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let name = std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len));
    let opt_argc = if arg_count < 0 {
        None
    } else {
        Some(arg_count as u16)
    };
    let args = rt.stack.get_call_args(opt_argc);
    let n = args.len();
    let target = &args[0];
    let rv = match target.call_method(rt.state, name, &args[1..]) {
        Ok(v) => v,
        Err(e) => return rt.set_err(e, pc),
    };
    rt.stack.drop_top(n);
    rt.stack.push(rv);
    0
}

// =============================================================================
// FUSED SUPER-INSTRUCTION HELPERS (ZERO STACK PUSH/POP, ZERO VALUE CLONE)
// =============================================================================

/// Fused: Lookup(slot) + Emit
unsafe extern "C" fn jit_rt_emit_slot(rt: *mut JitRuntime, slot: u32, pc: u32) -> i32 {
    let rt = &mut *rt;
    let val_ptr = &rt.fast_locals[slot as usize] as *const Value;
    match rt.emit_value_fast(&*val_ptr) {
        Ok(()) => 0,
        Err(e) => rt.set_err(e, pc),
    }
}

/// Fused: Lookup(slot) + GetAttr(attr) + Emit
unsafe extern "C" fn jit_rt_emit_slot_attr(
    rt: *mut JitRuntime,
    slot: u32,
    attr_ptr: *const u8,
    attr_len: usize,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let attr = std::str::from_utf8_unchecked(std::slice::from_raw_parts(attr_ptr, attr_len));
    let obj = &rt.fast_locals[slot as usize];
    let val = match obj.get_attr_fast(attr) {
        Some(v) => match v.validate() {
            Ok(valid) => valid,
            Err(e) => return rt.set_err(e, pc),
        },
        None => {
            let origin = rt.undef_origin(pc);
            match rt.state.undefined_behavior().handle_undefined(&rt.fast_locals[slot as usize], origin) {
                Ok(u) => u,
                Err(e) => return rt.set_err(e, pc),
            }
        },
    };
    match rt.emit_value_fast(&val) {
        Ok(()) => 0,
        Err(e) => rt.set_err(e, pc),
    }
}

/// Fused: Lookup(slot) + GetAttr(attr) + ApplyFilter("upper"|"lower", 1) + Emit
/// Zero temporary String / Arc<str> allocation on ASCII strings!
unsafe extern "C" fn jit_rt_emit_slot_attr_case(
    rt: *mut JitRuntime,
    slot: u32,
    attr_ptr: *const u8,
    attr_len: usize,
    is_upper: u32,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let attr = std::str::from_utf8_unchecked(std::slice::from_raw_parts(attr_ptr, attr_len));
    let obj = &rt.fast_locals[slot as usize];
    let val = match obj.get_attr_fast(attr) {
        Some(v) => match v.validate() {
            Ok(valid) => valid,
            Err(e) => return rt.set_err(e, pc),
        },
        None => {
            let origin = rt.undef_origin(pc);
            match rt.state.undefined_behavior().handle_undefined(&rt.fast_locals[slot as usize], origin) {
                Ok(u) => u,
                Err(e) => return rt.set_err(e, pc),
            }
        },
    };
    if rt.strict_undefined
        && matches!(val.0, ValueRepr::Undefined(UndefinedType::Default, _))
    {
        return rt.set_err(Error::undefined(&val), pc);
    }
    let upper = is_upper != 0;
    match &val.0 {
        ValueRepr::String(s, crate::value::StringType::Safe) => {
            if s.is_ascii() {
                let bytes = s.as_bytes();
                if let Err(e) = rt.ensure_cap(bytes.len()) {
                    return rt.set_err(e, pc);
                }
                let dst = rt.out_buf.ptr.add(rt.out_buf.len);
                if upper {
                    for (i, &b) in bytes.iter().enumerate() {
                        *dst.add(i) = b.to_ascii_uppercase();
                    }
                } else {
                    for (i, &b) in bytes.iter().enumerate() {
                        *dst.add(i) = b.to_ascii_lowercase();
                    }
                }
                rt.out_buf.len += bytes.len();
                0
            } else {
                let conv = if upper {
                    s.to_uppercase()
                } else {
                    s.to_lowercase()
                };
                match rt.push_bytes(conv.as_bytes()) {
                    Ok(()) => 0,
                    Err(e) => rt.set_err(e, pc),
                }
            }
        }
        ValueRepr::String(s, crate::value::StringType::Normal) => {
            match rt.push_case_escaped_str(s, upper) {
                Ok(()) => 0,
                Err(e) => rt.set_err(e, pc),
            }
        }
        ValueRepr::SmallStr(s) => match rt.push_case_escaped_str(s.as_str(), upper) {
            Ok(()) => 0,
            Err(e) => rt.set_err(e, pc),
        },
        _ => {
            // Delegate non-string values to the real built-in filter for exact error/conversion semantics
            let fname = if upper { "upper" } else { "lower" };
            let filter = match rt.state.env().get_filter(fname) {
                Some(f) => f,
                None => return rt.set_err(Error::new(ErrorKind::UnknownFilter, format!("filter {fname} is unknown")), pc + 1),
            };
            let rv = match filter.call(rt.state, &[val]) {
                Ok(v) => v,
                Err(e) => return rt.set_err(e, pc + 1),
            };
            match rt.emit_value_fast(&rv) {
                Ok(()) => 0,
                Err(e) => rt.set_err(e, pc + 2),
            }
        }
    }
}

/// Fused: Lookup(slot) + GetAttr(attr) + JumpIfFalse -> returns 1 (true), 0 (false), -1 (error)
unsafe extern "C" fn jit_rt_slot_attr_is_true(
    rt: *mut JitRuntime,
    slot: u32,
    attr_ptr: *const u8,
    attr_len: usize,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let attr = std::str::from_utf8_unchecked(std::slice::from_raw_parts(attr_ptr, attr_len));
    let obj = &rt.fast_locals[slot as usize];
    let val = match obj.get_attr_fast(attr) {
        Some(v) => match v.validate() {
            Ok(valid) => valid,
            Err(e) => {
                rt.set_err(e, pc);
                return -1;
            }
        },
        None => {
            let origin = rt.undef_origin(pc);
            match rt.state.undefined_behavior().handle_undefined(&rt.fast_locals[slot as usize], origin) {
                Ok(u) => u,
                Err(e) => {
                    rt.set_err(e, pc);
                    return -1;
                }
            }
        },
    };
    match rt.state.undefined_behavior().is_true(&val) {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(e) => {
            rt.set_err(e, pc);
            -1
        }
    }
}

/// Fused: Lookup(slot) + GetAttr(attr) + LoadConst(c) + Cmp + JumpIfFalse -> 1 (true), 0 (false), -1 (error)
unsafe extern "C" fn jit_rt_slot_attr_cmp_const(
    rt: *mut JitRuntime,
    slot: u32,
    attr_ptr: *const u8,
    attr_len: usize,
    const_idx: u32,
    cmp_kind: u32,
    pc: u32,
) -> i32 {
    let rt = &mut *rt;
    let attr = std::str::from_utf8_unchecked(std::slice::from_raw_parts(attr_ptr, attr_len));
    let obj = &rt.fast_locals[slot as usize];
    let val = match obj.get_attr_fast(attr) {
        Some(v) => match v.validate() {
            Ok(valid) => valid,
            Err(e) => {
                rt.set_err(e, pc);
                return -1;
            }
        },
        None => {
            let origin = rt.undef_origin(pc);
            match rt.state.undefined_behavior().handle_undefined(&rt.fast_locals[slot as usize], origin) {
                Ok(u) => u,
                Err(e) => {
                    rt.set_err(e, pc);
                    return -1;
                }
            }
        },
    };
    let rhs = rt.get_const(const_idx as usize);
    let ub = rt.state.undefined_behavior();
    if let Err(e) = ub.assert_value_not_undefined(&val) {
        rt.set_err(e, pc + 2);
        return -1;
    }
    if let Err(e) = ub.assert_value_not_undefined(rhs) {
        rt.set_err(e, pc + 2);
        return -1;
    }
    let res = match cmp_kind as u8 {
        0 => val == *rhs,
        1 => val != *rhs,
        2 => val > *rhs,
        3 => val >= *rhs,
        4 => val < *rhs,
        5 => val <= *rhs,
        _ => unreachable!(),
    };
    if res { 1 } else { 0 }
}

// =============================================================================
// CRANELIFT 0.116 SSA CODE GENERATOR
// =============================================================================

fn compile_plan(plan: OwnedPlan) -> Option<CompiledArtifact> {
    let mut flag_builder = settings::builder();
    flag_builder.set("opt_level", "speed").ok()?;
    let isa_builder = cranelift_native::builder().ok()?;
    let isa = isa_builder.finish(settings::Flags::new(flag_builder)).ok()?;

    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());

    macro_rules! reg_sym {
        ($name:ident) => {
            builder.symbol(stringify!($name), $name as *const u8);
        };
    }
    reg_sym!(jit_rt_grow_out);
    reg_sym!(jit_rt_emit_raw);
    reg_sym!(jit_rt_emit_top);
    reg_sym!(jit_rt_lookup);
    reg_sym!(jit_rt_lookup_slot);
    reg_sym!(jit_rt_store_local_pc);
    reg_sym!(jit_rt_store_slot);
    reg_sym!(jit_rt_get_attr);
    reg_sym!(jit_rt_get_item);
    reg_sym!(jit_rt_load_const);
    reg_sym!(jit_rt_build_list);
    reg_sym!(jit_rt_build_tuple);
    reg_sym!(jit_rt_build_map);
    reg_sym!(jit_rt_unpack_list);
    reg_sym!(jit_rt_binop);
    reg_sym!(jit_rt_neg);
    reg_sym!(jit_rt_not);
    reg_sym!(jit_rt_push_loop);
    reg_sym!(jit_rt_push_with);
    reg_sym!(jit_rt_iterate);
    reg_sym!(jit_rt_iterate_slot);
    reg_sym!(jit_rt_push_did_not_iterate);
    reg_sym!(jit_rt_pop_frame);
    reg_sym!(jit_rt_pop_is_true);
    reg_sym!(jit_rt_jump_if_false_or_pop);
    reg_sym!(jit_rt_jump_if_true_or_pop);
    reg_sym!(jit_rt_dup_top);
    reg_sym!(jit_rt_discard_top);
    reg_sym!(jit_rt_swap);
    reg_sym!(jit_rt_apply_filter);
    reg_sym!(jit_rt_perform_test);
    reg_sym!(jit_rt_call_function);
    reg_sym!(jit_rt_call_method);
    reg_sym!(jit_rt_emit_slot);
    reg_sym!(jit_rt_emit_slot_attr);
    reg_sym!(jit_rt_emit_slot_attr_case);
    reg_sym!(jit_rt_slot_attr_is_true);
    reg_sym!(jit_rt_slot_attr_cmp_const);

    let mut module = JITModule::new(builder);
    let ptr_ty = module.target_config().pointer_type();
    let mut ctx = module.make_context();

    // Signature: fn(*mut JitRuntime) -> u64 (0 = OK, 1 = Err)
    ctx.func.signature.params.push(AbiParam::new(ptr_ty));
    ctx.func.signature.returns.push(AbiParam::new(types::I64));

    let func_id = module
        .declare_function("mj_jit_entry", Linkage::Export, &ctx.func.signature)
        .ok()?;

    // Helper macro to declare imported C helpers
    macro_rules! decl_fn {
        ($name:ident, [$($p:expr),*] -> [$($r:expr),*]) => {{
            let mut sig = module.make_signature();
            $(sig.params.push(AbiParam::new($p));)*
            $(sig.returns.push(AbiParam::new($r));)*
            let fid = module.declare_function(stringify!($name), Linkage::Import, &sig).ok()?;
            module.declare_func_in_func(fid, &mut ctx.func)
        }};
    }

    let f_grow_out = decl_fn!(jit_rt_grow_out, [ptr_ty, ptr_ty, types::I32] -> [types::I32]);
    let f_emit_raw = decl_fn!(jit_rt_emit_raw, [ptr_ty, ptr_ty, ptr_ty, types::I32] -> [types::I32]);
    let f_emit_top = decl_fn!(jit_rt_emit_top, [ptr_ty, types::I32] -> [types::I32]);
    let f_lookup = decl_fn!(jit_rt_lookup, [ptr_ty, ptr_ty, ptr_ty, types::I32] -> [types::I32]);
    let f_lookup_slot = decl_fn!(jit_rt_lookup_slot, [ptr_ty, types::I32] -> []);
    let f_store_local_pc = decl_fn!(jit_rt_store_local_pc, [ptr_ty, types::I32] -> []);
    let f_store_slot = decl_fn!(jit_rt_store_slot, [ptr_ty, types::I32] -> []);
    let f_get_attr = decl_fn!(jit_rt_get_attr, [ptr_ty, ptr_ty, ptr_ty, types::I32] -> [types::I32]);
    let f_get_item = decl_fn!(jit_rt_get_item, [ptr_ty, types::I32] -> [types::I32]);
    let f_load_const = decl_fn!(jit_rt_load_const, [ptr_ty, types::I32] -> []);
    let f_build_list = decl_fn!(jit_rt_build_list, [ptr_ty, types::I64] -> []);
    let f_build_tuple = decl_fn!(jit_rt_build_tuple, [ptr_ty, types::I64] -> []);
    let f_build_map = decl_fn!(jit_rt_build_map, [ptr_ty, ptr_ty] -> []);
    let f_unpack_list = decl_fn!(jit_rt_unpack_list, [ptr_ty, ptr_ty, types::I32] -> [types::I32]);
    let f_binop = decl_fn!(jit_rt_binop, [ptr_ty, types::I32, types::I32] -> [types::I32]);
    let f_neg = decl_fn!(jit_rt_neg, [ptr_ty, types::I32] -> [types::I32]);
    let f_not = decl_fn!(jit_rt_not, [ptr_ty, types::I32] -> [types::I32]);
    let f_push_loop = decl_fn!(jit_rt_push_loop, [ptr_ty, types::I32, types::I32] -> [types::I32]);
    let f_push_with = decl_fn!(jit_rt_push_with, [ptr_ty, types::I32] -> [types::I32]);
    let f_iterate = decl_fn!(jit_rt_iterate, [ptr_ty, types::I32] -> [types::I32]);
    let f_iterate_slot = decl_fn!(jit_rt_iterate_slot, [ptr_ty, types::I32, types::I32] -> [types::I32]);
    let f_push_did_not_iterate = decl_fn!(jit_rt_push_did_not_iterate, [ptr_ty] -> []);
    let f_pop_frame = decl_fn!(jit_rt_pop_frame, [ptr_ty] -> []);
    let f_pop_is_true = decl_fn!(jit_rt_pop_is_true, [ptr_ty, types::I32] -> [types::I32]);
    let f_jif_or_pop = decl_fn!(jit_rt_jump_if_false_or_pop, [ptr_ty, types::I32] -> [types::I32]);
    let f_jit_or_pop = decl_fn!(jit_rt_jump_if_true_or_pop, [ptr_ty, types::I32] -> [types::I32]);
    let f_dup_top = decl_fn!(jit_rt_dup_top, [ptr_ty] -> []);
    let f_discard_top = decl_fn!(jit_rt_discard_top, [ptr_ty] -> []);
    let f_swap = decl_fn!(jit_rt_swap, [ptr_ty] -> []);
    let f_apply_filter = decl_fn!(jit_rt_apply_filter, [ptr_ty, ptr_ty, ptr_ty, types::I32, types::I32, types::I32] -> [types::I32]);
    let f_perform_test = decl_fn!(jit_rt_perform_test, [ptr_ty, ptr_ty, ptr_ty, types::I32, types::I32, types::I32] -> [types::I32]);
    let f_call_fn = decl_fn!(jit_rt_call_function, [ptr_ty, ptr_ty, ptr_ty, types::I32, types::I32] -> [types::I32]);
    let f_call_method = decl_fn!(jit_rt_call_method, [ptr_ty, ptr_ty, ptr_ty, types::I32, types::I32] -> [types::I32]);
    let f_emit_slot = decl_fn!(jit_rt_emit_slot, [ptr_ty, types::I32, types::I32] -> [types::I32]);
    let f_emit_slot_attr = decl_fn!(jit_rt_emit_slot_attr, [ptr_ty, types::I32, ptr_ty, ptr_ty, types::I32] -> [types::I32]);
    let f_emit_slot_attr_case = decl_fn!(jit_rt_emit_slot_attr_case, [ptr_ty, types::I32, ptr_ty, ptr_ty, types::I32, types::I32] -> [types::I32]);
    let f_slot_attr_is_true = decl_fn!(jit_rt_slot_attr_is_true, [ptr_ty, types::I32, ptr_ty, ptr_ty, types::I32] -> [types::I32]);
    let f_slot_attr_cmp_const = decl_fn!(jit_rt_slot_attr_cmp_const, [ptr_ty, types::I32, ptr_ty, ptr_ty, types::I32, types::I32, types::I32] -> [types::I32]);

    let mut raw_strings: Vec<Box<[u8]>> = Vec::new();
    let mut consts: Vec<Value> = Vec::new();

    let mut intern_str = |s: &str| -> (i64, i64) {
        let boxed: Box<[u8]> = s.as_bytes().to_vec().into_boxed_slice();
        let ptr = boxed.as_ptr() as i64;
        let len = boxed.len() as i64;
        raw_strings.push(boxed);
        (ptr, len)
    };

    let mut fctx = FunctionBuilderContext::new();
    let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fctx);

    let entry_block = fb.create_block();
    fb.append_block_params_for_function_params(entry_block);
    fb.switch_to_block(entry_block);
    let rt_ptr = fb.block_params(entry_block)[0];

    // Pre-create blocks for all jump targets and the final exit/error blocks
    let n_insns = plan.insns.len();
    let mut pc_blocks: HashMap<usize, cranelift_codegen::ir::Block> = HashMap::new();
    for &t in &plan.jump_targets {
        pc_blocks.insert(t, fb.create_block());
    }
    let exit_ok_block = fb.create_block();
    let exit_err_block = fb.create_block();

    let mut terminated = false;

    let check_err = |fb: &mut FunctionBuilder, status: ClifValue| {
        let cont = fb.create_block();
        fb.ins().brif(status, exit_err_block, &[], cont, &[]);
        fb.switch_to_block(cont);
    };

    // Emit inline native `EmitRaw` directly into `rt.out_buf` (offset 0=ptr, 8=len, 16=cap)!
    let emit_inline_raw = |fb: &mut FunctionBuilder, bytes: &[u8], s_ptr: i64, s_len: i64, pc: u32| {
        if bytes.is_empty() {
            return;
        }
        let len_val = fb.ins().iconst(ptr_ty, s_len);
        let cur_len = fb.ins().load(ptr_ty, MemFlags::trusted(), rt_ptr, 8);
        let cur_cap = fb.ins().load(ptr_ty, MemFlags::trusted(), rt_ptr, 16);
        let new_len = fb.ins().iadd(cur_len, len_val);
        let fits = fb.ins().icmp(IntCC::UnsignedLessThanOrEqual, new_len, cur_cap);

        let fast_blk = fb.create_block();
        let grow_blk = fb.create_block();
        fb.ins().brif(fits, fast_blk, &[], grow_blk, &[]);

        // Cold grow path
        fb.switch_to_block(grow_blk);
        let pc_val = fb.ins().iconst(types::I32, pc as i64);
        let call = fb.ins().call(f_grow_out, &[rt_ptr, len_val, pc_val]);
        let st = fb.inst_results(call)[0];
        fb.ins().brif(st, exit_err_block, &[], fast_blk, &[]);

        // Hot inline write path
        fb.switch_to_block(fast_blk);
        let buf_ptr = fb.ins().load(ptr_ty, MemFlags::trusted(), rt_ptr, 0);
        let cur_len2 = fb.ins().load(ptr_ty, MemFlags::trusted(), rt_ptr, 8);
        let dst = fb.ins().iadd(buf_ptr, cur_len2);

        if bytes.len() <= 32 {
            // Unrolled immediate native x86-64 stores! Zero function call!
            let mut off = 0usize;
            while off + 8 <= bytes.len() {
                let v = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
                let iv = fb.ins().iconst(types::I64, v as i64);
                fb.ins().store(MemFlags::trusted(), iv, dst, off as i32);
                off += 8;
            }
            while off + 4 <= bytes.len() {
                let v = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
                let iv = fb.ins().iconst(types::I32, v as i64);
                fb.ins().store(MemFlags::trusted(), iv, dst, off as i32);
                off += 4;
            }
            while off + 2 <= bytes.len() {
                let v = u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap());
                let iv = fb.ins().iconst(types::I16, v as i64);
                fb.ins().store(MemFlags::trusted(), iv, dst, off as i32);
                off += 2;
            }
            while off < bytes.len() {
                let iv = fb.ins().iconst(types::I8, bytes[off] as i64);
                fb.ins().store(MemFlags::trusted(), iv, dst, off as i32);
                off += 1;
            }
            let new_len2 = fb.ins().iadd(cur_len2, len_val);
            fb.ins().store(MemFlags::trusted(), new_len2, rt_ptr, 8);
        } else {
            let sp = fb.ins().iconst(ptr_ty, s_ptr);
            let pc_v = fb.ins().iconst(types::I32, pc as i64);
            let call = fb.ins().call(f_emit_raw, &[rt_ptr, sp, len_val, pc_v]);
            let st = fb.inst_results(call)[0];
            check_err(fb, st);
        }
    };

    let target_block = |t: u32, pc_blocks: &HashMap<usize, cranelift_codegen::ir::Block>| {
        let tu = t as usize;
        if tu >= n_insns {
            exit_ok_block
        } else {
            *pc_blocks.get(&tu).unwrap()
        }
    };

    let mut pc = 0usize;
    while pc < n_insns {
        if let Some(&blk) = pc_blocks.get(&pc) {
            if !terminated {
                fb.ins().jump(blk, &[]);
            }
            fb.switch_to_block(blk);
            terminated = false;
        } else if terminated {
            // Unreachable dead bytecode after unconditional Jump
            pc += 1;
            continue;
        }

        // Helper: check if `k` is NOT a jump target (safe to fuse into current super-instruction)
        let can_fuse = |k: usize| k < n_insns && !plan.jump_targets.contains(&k);

        // =====================================================================
        // PEEPHOLE SUPER-INSTRUCTION FUSION
        // =====================================================================

        // Fusion 1: Iterate(exit_pc) + StoreLocal(fast_slot)
        if let OwnedInsn::Iterate(exit_t) = &plan.insns[pc] {
            if can_fuse(pc + 1) {
                if let (OwnedInsn::StoreLocal(_), Some(slot)) =
                    (&plan.insns[pc + 1], plan.fast_slots[pc + 1])
                {
                    let slot_v = fb.ins().iconst(types::I32, slot as i64);
                    let pc_v = fb.ins().iconst(types::I32, pc as i64);
                    let call = fb.ins().call(f_iterate_slot, &[rt_ptr, slot_v, pc_v]);
                    let res = fb.inst_results(call)[0];
                    let is_err = fb.ins().icmp_imm(IntCC::SignedLessThan, res, 0);
                    let ok_blk = fb.create_block();
                    fb.ins().brif(is_err, exit_err_block, &[], ok_blk, &[]);
                    fb.switch_to_block(ok_blk);
                    let cont_blk = fb.create_block();
                    let exit_blk = target_block(*exit_t, &pc_blocks);
                    fb.ins().brif(res, cont_blk, &[], exit_blk, &[]);
                    fb.switch_to_block(cont_blk);
                    pc += 2;
                    continue;
                }
            }
        }

        // Fusions starting with Lookup(fast_slot)
        if let (OwnedInsn::Lookup(_), Some(slot)) = (&plan.insns[pc], plan.fast_slots[pc]) {
            // Fusion 2: Lookup(slot) + GetAttr(attr) + ApplyFilter("upper"|"lower", Some(1)) + Emit
            if can_fuse(pc + 1) && can_fuse(pc + 2) && can_fuse(pc + 3) {
                if let (
                    OwnedInsn::GetAttr(attr),
                    OwnedInsn::ApplyFilter(fname, Some(1), _),
                    OwnedInsn::Emit,
                ) = (&plan.insns[pc + 1], &plan.insns[pc + 2], &plan.insns[pc + 3])
                {
                    if fname == "upper" || fname == "lower" {
                        let (ap, al) = intern_str(attr);
                        let sv = fb.ins().iconst(types::I32, slot as i64);
                        let apv = fb.ins().iconst(ptr_ty, ap);
                        let alv = fb.ins().iconst(ptr_ty, al);
                        let uv = fb.ins().iconst(types::I32, if fname == "upper" { 1 } else { 0 });
                        let pcv = fb.ins().iconst(types::I32, (pc + 1) as i64);
                        let call = fb
                            .ins()
                            .call(f_emit_slot_attr_case, &[rt_ptr, sv, apv, alv, uv, pcv]);
                        let st = fb.inst_results(call)[0];
                        check_err(&mut fb, st);
                        pc += 4;
                        continue;
                    }
                }
            }

            // Fusion 3: Lookup(slot) + GetAttr(attr) + LoadConst(c) + Cmp + JumpIfFalse(t)
            if can_fuse(pc + 1) && can_fuse(pc + 2) && can_fuse(pc + 3) && can_fuse(pc + 4) {
                if let (
                    OwnedInsn::GetAttr(attr),
                    OwnedInsn::LoadConst(cval),
                    OwnedInsn::BinOp(bop),
                    OwnedInsn::JumpIfFalse(target),
                ) = (
                    &plan.insns[pc + 1],
                    &plan.insns[pc + 2],
                    &plan.insns[pc + 3],
                    &plan.insns[pc + 4],
                ) {
                    let cmp_opt = match bop {
                        BinOpKind::Eq => Some(CmpKind::Eq),
                        BinOpKind::Ne => Some(CmpKind::Ne),
                        BinOpKind::Gt => Some(CmpKind::Gt),
                        BinOpKind::Gte => Some(CmpKind::Gte),
                        BinOpKind::Lt => Some(CmpKind::Lt),
                        BinOpKind::Lte => Some(CmpKind::Lte),
                        _ => None,
                    };
                    if let Some(ck) = cmp_opt {
                        let (ap, al) = intern_str(attr);
                        let cidx = consts.len() as i64;
                        consts.push(cval.clone());
                        let sv = fb.ins().iconst(types::I32, slot as i64);
                        let apv = fb.ins().iconst(ptr_ty, ap);
                        let alv = fb.ins().iconst(ptr_ty, al);
                        let cv = fb.ins().iconst(types::I32, cidx);
                        let ckv = fb.ins().iconst(types::I32, ck as i64);
                        let pcv = fb.ins().iconst(types::I32, (pc + 1) as i64);
                        let call = fb
                            .ins()
                            .call(f_slot_attr_cmp_const, &[rt_ptr, sv, apv, alv, cv, ckv, pcv]);
                        let res = fb.inst_results(call)[0];
                        let is_err = fb.ins().icmp_imm(IntCC::SignedLessThan, res, 0);
                        let ok_blk = fb.create_block();
                        fb.ins().brif(is_err, exit_err_block, &[], ok_blk, &[]);
                        fb.switch_to_block(ok_blk);
                        let cont_blk = fb.create_block();
                        let jblk = target_block(*target, &pc_blocks);
                        fb.ins().brif(res, cont_blk, &[], jblk, &[]);
                        fb.switch_to_block(cont_blk);
                        pc += 5;
                        continue;
                    }
                }
            }

            // Fusion 4: Lookup(slot) + GetAttr(attr) + JumpIfFalse(t)
            if can_fuse(pc + 1) && can_fuse(pc + 2) {
                if let (OwnedInsn::GetAttr(attr), OwnedInsn::JumpIfFalse(target)) =
                    (&plan.insns[pc + 1], &plan.insns[pc + 2])
                {
                    let (ap, al) = intern_str(attr);
                    let sv = fb.ins().iconst(types::I32, slot as i64);
                    let apv = fb.ins().iconst(ptr_ty, ap);
                    let alv = fb.ins().iconst(ptr_ty, al);
                    let pcv = fb.ins().iconst(types::I32, (pc + 1) as i64);
                    let call = fb
                        .ins()
                        .call(f_slot_attr_is_true, &[rt_ptr, sv, apv, alv, pcv]);
                    let res = fb.inst_results(call)[0];
                    let is_err = fb.ins().icmp_imm(IntCC::SignedLessThan, res, 0);
                    let ok_blk = fb.create_block();
                    fb.ins().brif(is_err, exit_err_block, &[], ok_blk, &[]);
                    fb.switch_to_block(ok_blk);
                    let cont_blk = fb.create_block();
                    let jblk = target_block(*target, &pc_blocks);
                    fb.ins().brif(res, cont_blk, &[], jblk, &[]);
                    fb.switch_to_block(cont_blk);
                    pc += 3;
                    continue;
                }
            }

            // Fusion 5: Lookup(slot) + GetAttr(attr) + Emit
            if can_fuse(pc + 1) && can_fuse(pc + 2) {
                if let (OwnedInsn::GetAttr(attr), OwnedInsn::Emit) =
                    (&plan.insns[pc + 1], &plan.insns[pc + 2])
                {
                    let (ap, al) = intern_str(attr);
                    let sv = fb.ins().iconst(types::I32, slot as i64);
                    let apv = fb.ins().iconst(ptr_ty, ap);
                    let alv = fb.ins().iconst(ptr_ty, al);
                    let pcv = fb.ins().iconst(types::I32, (pc + 1) as i64);
                    let call = fb
                        .ins()
                        .call(f_emit_slot_attr, &[rt_ptr, sv, apv, alv, pcv]);
                    let st = fb.inst_results(call)[0];
                    check_err(&mut fb, st);
                    pc += 3;
                    continue;
                }
            }

            // Fusion 6: Lookup(slot) + Emit
            if can_fuse(pc + 1) {
                if let OwnedInsn::Emit = &plan.insns[pc + 1] {
                    let sv = fb.ins().iconst(types::I32, slot as i64);
                    let pcv = fb.ins().iconst(types::I32, (pc + 1) as i64);
                    let call = fb.ins().call(f_emit_slot, &[rt_ptr, sv, pcv]);
                    let st = fb.inst_results(call)[0];
                    check_err(&mut fb, st);
                    pc += 2;
                    continue;
                }
            }
        }

        // =====================================================================
        // STANDARD INSTRUCTION LOWERING
        // =====================================================================
        match &plan.insns[pc] {
            OwnedInsn::EmitRaw(s) => {
                let (sp, sl) = intern_str(s);
                emit_inline_raw(&mut fb, s.as_bytes(), sp, sl, pc as u32);
            }
            OwnedInsn::Emit => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_emit_top, &[rt_ptr, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::Lookup(name) => {
                if let Some(slot) = plan.fast_slots[pc] {
                    let sv = fb.ins().iconst(types::I32, slot as i64);
                    fb.ins().call(f_lookup_slot, &[rt_ptr, sv]);
                } else {
                    let (np, nl) = intern_str(name);
                    let npv = fb.ins().iconst(ptr_ty, np);
                    let nlv = fb.ins().iconst(ptr_ty, nl);
                    let pcv = fb.ins().iconst(types::I32, pc as i64);
                    let call = fb.ins().call(f_lookup, &[rt_ptr, npv, nlv, pcv]);
                    let st = fb.inst_results(call)[0];
                    check_err(&mut fb, st);
                }
            }
            OwnedInsn::StoreLocal(_) => {
                if let Some(slot) = plan.fast_slots[pc] {
                    let sv = fb.ins().iconst(types::I32, slot as i64);
                    fb.ins().call(f_store_slot, &[rt_ptr, sv]);
                } else {
                    let pcv = fb.ins().iconst(types::I32, pc as i64);
                    fb.ins().call(f_store_local_pc, &[rt_ptr, pcv]);
                }
            }
            OwnedInsn::GetAttr(attr) => {
                let (ap, al) = intern_str(attr);
                let apv = fb.ins().iconst(ptr_ty, ap);
                let alv = fb.ins().iconst(ptr_ty, al);
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_get_attr, &[rt_ptr, apv, alv, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::GetItem => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_get_item, &[rt_ptr, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::LoadConst(v) => {
                let cidx = consts.len() as i64;
                consts.push(v.clone());
                let cv = fb.ins().iconst(types::I32, cidx);
                fb.ins().call(f_load_const, &[rt_ptr, cv]);
            }
            OwnedInsn::BuildList(n) => {
                let nv = fb.ins().iconst(types::I64, n.map(|x| x as i64).unwrap_or(-1));
                fb.ins().call(f_build_list, &[rt_ptr, nv]);
            }
            OwnedInsn::BuildTuple(n) => {
                let nv = fb.ins().iconst(types::I64, n.map(|x| x as i64).unwrap_or(-1));
                fb.ins().call(f_build_tuple, &[rt_ptr, nv]);
            }
            OwnedInsn::BuildMap(n) => {
                let nv = fb.ins().iconst(ptr_ty, *n as i64);
                fb.ins().call(f_build_map, &[rt_ptr, nv]);
            }
            OwnedInsn::UnpackList(n) => {
                let nv = fb.ins().iconst(ptr_ty, *n as i64);
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_unpack_list, &[rt_ptr, nv, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::BinOp(op) => {
                let opv = fb.ins().iconst(types::I32, *op as i64);
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_binop, &[rt_ptr, opv, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::Neg => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_neg, &[rt_ptr, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::Not => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_not, &[rt_ptr, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::PushLoop(flags) => {
                let fv = fb.ins().iconst(types::I32, *flags as i64);
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_push_loop, &[rt_ptr, fv, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::PushWith => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_push_with, &[rt_ptr, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::Iterate(target) => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_iterate, &[rt_ptr, pcv]);
                let res = fb.inst_results(call)[0];
                let is_err = fb.ins().icmp_imm(IntCC::SignedLessThan, res, 0);
                let ok_blk = fb.create_block();
                fb.ins().brif(is_err, exit_err_block, &[], ok_blk, &[]);
                fb.switch_to_block(ok_blk);
                let cont_blk = fb.create_block();
                let jblk = target_block(*target, &pc_blocks);
                fb.ins().brif(res, cont_blk, &[], jblk, &[]);
                fb.switch_to_block(cont_blk);
            }
            OwnedInsn::PushDidNotIterate => {
                fb.ins().call(f_push_did_not_iterate, &[rt_ptr]);
            }
            OwnedInsn::PopFrame | OwnedInsn::PopLoopFrame => {
                fb.ins().call(f_pop_frame, &[rt_ptr]);
            }
            OwnedInsn::Jump(target) => {
                let jblk = target_block(*target, &pc_blocks);
                fb.ins().jump(jblk, &[]);
                terminated = true;
            }
            OwnedInsn::JumpIfFalse(target) => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_pop_is_true, &[rt_ptr, pcv]);
                let res = fb.inst_results(call)[0];
                let is_err = fb.ins().icmp_imm(IntCC::SignedLessThan, res, 0);
                let ok_blk = fb.create_block();
                fb.ins().brif(is_err, exit_err_block, &[], ok_blk, &[]);
                fb.switch_to_block(ok_blk);
                let cont_blk = fb.create_block();
                let jblk = target_block(*target, &pc_blocks);
                fb.ins().brif(res, cont_blk, &[], jblk, &[]);
                fb.switch_to_block(cont_blk);
            }
            OwnedInsn::JumpIfFalseOrPop(target) => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_jif_or_pop, &[rt_ptr, pcv]);
                let res = fb.inst_results(call)[0];
                let is_err = fb.ins().icmp_imm(IntCC::SignedLessThan, res, 0);
                let ok_blk = fb.create_block();
                fb.ins().brif(is_err, exit_err_block, &[], ok_blk, &[]);
                fb.switch_to_block(ok_blk);
                let cont_blk = fb.create_block();
                let jblk = target_block(*target, &pc_blocks);
                fb.ins().brif(res, cont_blk, &[], jblk, &[]);
                fb.switch_to_block(cont_blk);
            }
            OwnedInsn::JumpIfTrueOrPop(target) => {
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb.ins().call(f_jit_or_pop, &[rt_ptr, pcv]);
                let res = fb.inst_results(call)[0];
                let is_err = fb.ins().icmp_imm(IntCC::SignedLessThan, res, 0);
                let ok_blk = fb.create_block();
                fb.ins().brif(is_err, exit_err_block, &[], ok_blk, &[]);
                fb.switch_to_block(ok_blk);
                let cont_blk = fb.create_block();
                let jblk = target_block(*target, &pc_blocks);
                fb.ins().brif(res, jblk, &[], cont_blk, &[]);
                fb.switch_to_block(cont_blk);
            }
            OwnedInsn::DupTop => {
                fb.ins().call(f_dup_top, &[rt_ptr]);
            }
            OwnedInsn::DiscardTop => {
                fb.ins().call(f_discard_top, &[rt_ptr]);
            }
            OwnedInsn::Swap => {
                fb.ins().call(f_swap, &[rt_ptr]);
            }
            OwnedInsn::ApplyFilter(name, argc, lid) => {
                let (np, nl) = intern_str(name);
                let npv = fb.ins().iconst(ptr_ty, np);
                let nlv = fb.ins().iconst(ptr_ty, nl);
                let acv = fb.ins().iconst(types::I32, argc.map(|x| x as i64).unwrap_or(-1));
                let lv = fb.ins().iconst(types::I32, *lid as i64);
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb
                    .ins()
                    .call(f_apply_filter, &[rt_ptr, npv, nlv, acv, lv, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::PerformTest(name, argc, lid) => {
                let (np, nl) = intern_str(name);
                let npv = fb.ins().iconst(ptr_ty, np);
                let nlv = fb.ins().iconst(ptr_ty, nl);
                let acv = fb.ins().iconst(types::I32, argc.map(|x| x as i64).unwrap_or(-1));
                let lv = fb.ins().iconst(types::I32, *lid as i64);
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb
                    .ins()
                    .call(f_perform_test, &[rt_ptr, npv, nlv, acv, lv, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::CallFunction(name, argc) => {
                let (np, nl) = intern_str(name);
                let npv = fb.ins().iconst(ptr_ty, np);
                let nlv = fb.ins().iconst(ptr_ty, nl);
                let acv = fb.ins().iconst(types::I32, argc.map(|x| x as i64).unwrap_or(-1));
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb
                    .ins()
                    .call(f_call_fn, &[rt_ptr, npv, nlv, acv, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
            OwnedInsn::CallMethod(name, argc) => {
                let (np, nl) = intern_str(name);
                let npv = fb.ins().iconst(ptr_ty, np);
                let nlv = fb.ins().iconst(ptr_ty, nl);
                let acv = fb.ins().iconst(types::I32, argc.map(|x| x as i64).unwrap_or(-1));
                let pcv = fb.ins().iconst(types::I32, pc as i64);
                let call = fb
                    .ins()
                    .call(f_call_method, &[rt_ptr, npv, nlv, acv, pcv]);
                let st = fb.inst_results(call)[0];
                check_err(&mut fb, st);
            }
        }
        pc += 1;
    }

    if !terminated {
        fb.ins().jump(exit_ok_block, &[]);
    }

    fb.switch_to_block(exit_ok_block);
    let z = fb.ins().iconst(types::I64, 0);
    fb.ins().return_(&[z]);

    fb.switch_to_block(exit_err_block);
    let o = fb.ins().iconst(types::I64, 1);
    fb.ins().return_(&[o]);

    fb.seal_all_blocks();
    fb.finalize();

    module.define_function(func_id, &mut ctx).ok()?;
    module.clear_context(&mut ctx);
    module.finalize_definitions().ok()?;
    let code_ptr = module.get_finalized_function(func_id);
    let func: JitEntryFn = unsafe { std::mem::transmute(code_ptr) };

    let mut slot_store_pcs = [None; 16];
    for (pc_idx, slot_opt) in plan.fast_slots.iter().enumerate() {
        if let Some(slot) = *slot_opt {
            if matches!(plan.insns.get(pc_idx), Some(OwnedInsn::StoreLocal(_)))
                && slot_store_pcs[slot as usize].is_none()
            {
                slot_store_pcs[slot as usize] = Some(pc_idx as u32);
            }
        }
    }

    Some(CompiledArtifact {
        func,
        _raw_strings: raw_strings,
        consts,
        slot_store_pcs,
        module: Some(module),
    })
}

// =============================================================================
// ENTRY POINT & GUARDS
// =============================================================================

#[inline(always)]
fn passes_entry_guards(env: &Environment<'_>, out: &Output<'_>, auto_escape: &AutoEscape) -> bool {
    if !env.is_default_formatter() {
        return false;
    }
    if !env.hot_filters_unmodified() {
        return false;
    }
    #[cfg(feature = "fuel")]
    if env.fuel().is_some() {
        return false;
    }
    if out.has_span_recorder() || out.is_capturing() {
        return false;
    }
    matches!(auto_escape, AutoEscape::None | AutoEscape::Html)
}

pub(crate) fn eval_with_jit<'env, 'template>(
    env: &'env Environment<'env>,
    instructions: &'template Instructions<'env>,
    root: Value,
    blocks: &'template BTreeMap<&'env str, Instructions<'env>>,
    out: &mut Output,
    auto_escape: AutoEscape,
    jit_slot: &Arc<JitSlot>,
) -> Result<(Option<Value>, State<'template, 'env>), Error> {
    maybe_register_stats_atexit();
    let thresh = jit_threshold();
    if thresh == 0 {
        return Executor::eval(env, instructions, root, blocks, out, auto_escape);
    }
    if !passes_entry_guards(env, out, &auto_escape) {
        JIT_TIER0_GUARD_SKIPS_TOTAL.fetch_add(1, Ordering::Relaxed);
        return Executor::eval(env, instructions, root, blocks, out, auto_escape);
    }

    let mut st = jit_slot.state.load(Ordering::Acquire);
    if st == STATE_COLD {
        let h = jit_slot.heat.fetch_add(1, Ordering::Relaxed) + 1;
        if (h == thresh || (h > thresh && (h & 63) == 0))
            && jit_slot
                .state
                .compare_exchange(STATE_COLD, STATE_QUEUED, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            match lower_to_owned_plan(instructions) {
                None => {
                    jit_slot.state.store(STATE_UNSUPPORTED, Ordering::Release);
                    JIT_UNSUPPORTED_TOTAL.fetch_add(1, Ordering::Relaxed);
                    st = STATE_UNSUPPORTED;
                }
                Some(plan) => {
                    if jit_is_sync() {
                        match compile_plan(plan) {
                            Some(artifact) => {
                                let raw_ptr = Box::into_raw(Box::new(artifact));
                                jit_slot.entry.store(raw_ptr, Ordering::Release);
                                jit_slot.state.store(STATE_READY, Ordering::Release);
                                JIT_COMPILES_TOTAL.fetch_add(1, Ordering::Relaxed);
                                st = STATE_READY;
                            }
                            None => {
                                jit_slot.state.store(STATE_UNSUPPORTED, Ordering::Release);
                                JIT_UNSUPPORTED_TOTAL.fetch_add(1, Ordering::Relaxed);
                                st = STATE_UNSUPPORTED;
                            }
                        }
                    } else {
                        let job = CompileJob {
                            slot: Arc::clone(jit_slot),
                            plan,
                        };
                        if compiler_sender().try_send(job).is_err() {
                            // Queue full: reset to COLD so compile storms never block or OOM
                            jit_slot.state.store(STATE_COLD, Ordering::Release);
                        }
                    }
                }
            }
        }
    }

    if st == STATE_READY {
        jit_slot.heat.fetch_add(1, Ordering::Relaxed);
        jit_slot.active_readers.fetch_add(1, Ordering::Acquire);
        let _guard = ReaderGuard(jit_slot);
        let ptr = jit_slot.entry.load(Ordering::Acquire);
        if !ptr.is_null() {
            let artifact = unsafe { &*ptr };
            let mut state = State::new(
                crate::vm::Context::new_with_frame(
                    env,
                    ok!(crate::vm::context::Frame::new_checked(root)),
                ),
                auto_escape.clone(),
                instructions,
                #[cfg(feature = "multi_template")]
                crate::vm::prepare_blocks(blocks),
            );

            let is_direct_string = out.direct_string_mut().is_some();
            let mut scratch = if is_direct_string {
                Vec::new()
            } else {
                Vec::with_capacity(8192)
            };

            let out_buf = if is_direct_string {
                let v = unsafe { out.direct_string_mut().unwrap().as_mut_vec() };
                JitOutBuf {
                    ptr: v.as_mut_ptr(),
                    len: v.len(),
                    cap: v.capacity(),
                }
            } else {
                JitOutBuf {
                    ptr: scratch.as_mut_ptr(),
                    len: 0,
                    cap: scratch.capacity(),
                }
            };

            let strict_undefined = matches!(
                env.undefined_behavior(),
                UndefinedBehavior::Strict | UndefinedBehavior::SemiStrict
            );
            let html_escape = matches!(auto_escape, AutoEscape::Html);
            let hot_filters_ok = env.hot_filters_unmodified();

            let mut rt = JitRuntime {
                out_buf,
                is_direct_string,
                scratch,
                state: &mut state,
                out,
                stack: Stack::default(),
                consts_ptr: artifact.consts.as_ptr(),
                consts_len: artifact.consts.len(),
                strict_undefined,
                html_escape,
                hot_filters_ok,
                loaded_filters: [None; MAX_LOCALS],
                loaded_tests: [None; MAX_LOCALS],
                fast_locals: std::array::from_fn(|_| Value::UNDEFINED),
                slot_store_pcs: artifact.slot_store_pcs,
                error: None,
            };

            let rc = unsafe { (artifact.func)(&mut rt as *mut JitRuntime) };
            let flush_res = rt.flush_to_output();

            if rc != 0 {
                let err = rt.error.take().unwrap_or_else(|| {
                    Error::new(ErrorKind::InvalidOperation, "JIT execution failed")
                });
                return Err(err);
            }
            if let Err(e) = flush_res {
                return Err(e);
            }
            let rv = rt.stack.try_pop();
            drop(rt);
            return Ok((rv, state));
        }
    }

    if st == STATE_UNSUPPORTED {
        JIT_TIER0_UNSUPPORTED_RENDERS_TOTAL.fetch_add(1, Ordering::Relaxed);
    } else {
        JIT_TIER0_COLD_RENDERS_TOTAL.fetch_add(1, Ordering::Relaxed);
    }
    Executor::eval(env, instructions, root, blocks, out, auto_escape)
}
