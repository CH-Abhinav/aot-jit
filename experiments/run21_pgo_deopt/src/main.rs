use std::hint::black_box;
use std::mem;
use std::time::Instant;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlags};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

const BATCH_LEN: usize = 10_000;
const MONO_BATCHES: usize = 1000;
const BI_BATCHES: usize = 500;
const MEGA_BATCHES: usize = 500;
const TOTAL_BATCHES: usize = MONO_BATCHES + BI_BATCHES + MEGA_BATCHES;

trait Op: Sync {
    fn apply(&self, x: f64) -> f64;
}

struct Op0;
struct Op1;
struct Op2;
struct Op3;
struct Op4;
struct Op5;
struct Op6;
struct Op7;

impl Op for Op0 { #[inline(never)] fn apply(&self, x: f64) -> f64 { x * 1.15 + 3.25 } }
impl Op for Op1 { #[inline(never)] fn apply(&self, x: f64) -> f64 { x * 0.85 - 1.75 } }
impl Op for Op2 { #[inline(never)] fn apply(&self, x: f64) -> f64 { x * 1.05 + 0.50 } }
impl Op for Op3 { #[inline(never)] fn apply(&self, x: f64) -> f64 { x * 0.95 + 2.10 } }
impl Op for Op4 { #[inline(never)] fn apply(&self, x: f64) -> f64 { x * 1.25 - 4.00 } }
impl Op for Op5 { #[inline(never)] fn apply(&self, x: f64) -> f64 { x * 0.75 + 5.50 } }
impl Op for Op6 { #[inline(never)] fn apply(&self, x: f64) -> f64 { x * 1.10 - 0.90 } }
impl Op for Op7 { #[inline(never)] fn apply(&self, x: f64) -> f64 { x * 0.90 + 1.25 } }

#[derive(Clone, Copy)]
enum ClosedOp {
    O0, O1, O2, O3, O4, O5, O6, O7,
}

impl ClosedOp {
    #[inline(always)]
    fn apply(self, x: f64) -> f64 {
        match self {
            ClosedOp::O0 => x * 1.15 + 3.25,
            ClosedOp::O1 => x * 0.85 - 1.75,
            ClosedOp::O2 => x * 1.05 + 0.50,
            ClosedOp::O3 => x * 0.95 + 2.10,
            ClosedOp::O4 => x * 1.25 - 4.00,
            ClosedOp::O5 => x * 0.75 + 5.50,
            ClosedOp::O6 => x * 1.10 - 0.90,
            ClosedOp::O7 => x * 0.90 + 1.25,
        }
    }
}

extern "C" fn fn_op0(x: f64) -> f64 { x * 1.15 + 3.25 }
extern "C" fn fn_op1(x: f64) -> f64 { x * 0.85 - 1.75 }
extern "C" fn fn_op2(x: f64) -> f64 { x * 1.05 + 0.50 }
extern "C" fn fn_op3(x: f64) -> f64 { x * 0.95 + 2.10 }
extern "C" fn fn_op4(x: f64) -> f64 { x * 1.25 - 4.00 }
extern "C" fn fn_op5(x: f64) -> f64 { x * 0.75 + 5.50 }
extern "C" fn fn_op6(x: f64) -> f64 { x * 1.10 - 0.90 }
extern "C" fn fn_op7(x: f64) -> f64 { x * 0.90 + 1.25 }

#[inline(never)]
fn eval_dyn_batch(vals: &[f64], ops: &[&dyn Op]) -> f64 {
    let mut sum = 0.0;
    for i in 0..vals.len() {
        sum += unsafe { ops.get_unchecked(i).apply(*vals.get_unchecked(i)) };
    }
    sum
}

#[inline(never)]
fn eval_enum_batch(vals: &[f64], ops: &[ClosedOp]) -> f64 {
    let mut sum = 0.0;
    for i in 0..vals.len() {
        sum += unsafe { ops.get_unchecked(i).apply(*vals.get_unchecked(i)) };
    }
    sum
}

type CraneliftBatchFn = unsafe extern "C" fn(*const f64, *const usize, usize) -> f64;

fn build_cranelift_indirect_driver() -> (JITModule, CraneliftBatchFn) {
    let mut flag_builder = settings::builder();
    flag_builder.set("opt_level", "speed").unwrap();
    let isa_builder = cranelift_native::builder().unwrap();
    let isa = isa_builder.finish(settings::Flags::new(flag_builder)).unwrap();
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut ctx = module.make_context();
    let mut fb_ctx = FunctionBuilderContext::new();
    let ptr_ty = module.target_config().pointer_type();

    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // vals: *const f64
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // fn_ptrs: *const usize
    ctx.func.signature.params.push(AbiParam::new(types::I64)); // len
    ctx.func.signature.returns.push(AbiParam::new(types::F64));

    let mut op_sig = module.make_signature();
    op_sig.params.push(AbiParam::new(types::F64));
    op_sig.returns.push(AbiParam::new(types::F64));

    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let sig_ref = b.import_signature(op_sig);
        let entry = b.create_block();
        let hdr = b.create_block();
        let body = b.create_block();
        let exit = b.create_block();

        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let vals = b.block_params(entry)[0];
        let fn_ptrs = b.block_params(entry)[1];
        let len = b.block_params(entry)[2];

        let vi = Variable::from_u32(0);
        let vsum = Variable::from_u32(1);
        b.declare_var(vi, types::I64);
        b.declare_var(vsum, types::F64);
        let z_i = b.ins().iconst(types::I64, 0);
        let z_f = b.ins().f64const(0.0);
        b.def_var(vi, z_i);
        b.def_var(vsum, z_f);
        b.ins().jump(hdr, &[]);

        b.switch_to_block(hdr);
        let i = b.use_var(vi);
        let done = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
        b.ins().brif(done, exit, &[], body, &[]);

        b.switch_to_block(body);
        let off = b.ins().ishl_imm(i, 3);
        let pv = b.ins().iadd(vals, off);
        let pf = b.ins().iadd(fn_ptrs, off);
        let x = b.ins().load(types::F64, MemFlags::trusted(), pv, 0);
        let fptr = b.ins().load(ptr_ty, MemFlags::trusted(), pf, 0);
        let call = b.ins().call_indirect(sig_ref, fptr, &[x]);
        let res = b.inst_results(call)[0];
        let cur_s = b.use_var(vsum);
        let next_s = b.ins().fadd(cur_s, res);
        b.def_var(vsum, next_s);
        let next_i = b.ins().iadd_imm(i, 1);
        b.def_var(vi, next_i);
        b.ins().jump(hdr, &[]);

        b.switch_to_block(exit);
        let final_s = b.use_var(vsum);
        b.ins().return_(&[final_s]);

        b.seal_all_blocks();
        b.finalize();
    }

    let id = module.declare_function("eval_indirect", Linkage::Local, &ctx.func.signature).unwrap();
    module.define_function(id, &mut ctx).unwrap();
    module.finalize_definitions().unwrap();
    let ptr = module.get_finalized_function(id);
    let f: CraneliftBatchFn = unsafe { mem::transmute(ptr) };
    (module, f)
}

fn summarize(label: &str, lats: &[f64]) {
    let mut s = lats.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = s.len();
    let p50 = s[n / 2];
    let p99 = s[(n as f64 * 0.99) as usize];
    let max = s[n - 1];
    println!("{:<32} | P50: {:>7.2} us | P99: {:>7.2} us | Max: {:>8.2} us", label, p50, p99, max);
}

fn main() {
    let vals: Vec<f64> = (0..BATCH_LEN).map(|i| ((i * 37) % 1000) as f64 * 0.1 + 1.0).collect();

    let all_dyn: [&dyn Op; 8] = [&Op0, &Op1, &Op2, &Op3, &Op4, &Op5, &Op6, &Op7];
    let all_enum = [
        ClosedOp::O0, ClosedOp::O1, ClosedOp::O2, ClosedOp::O3,
        ClosedOp::O4, ClosedOp::O5, ClosedOp::O6, ClosedOp::O7,
    ];
    let all_fn: [usize; 8] = [
        fn_op0 as *const () as usize, fn_op1 as *const () as usize, fn_op2 as *const () as usize, fn_op3 as *const () as usize,
        fn_op4 as *const () as usize, fn_op5 as *const () as usize, fn_op6 as *const () as usize, fn_op7 as *const () as usize,
    ];

    let mono_dyn: Vec<&dyn Op> = (0..BATCH_LEN).map(|_| all_dyn[0]).collect();
    let bi_dyn: Vec<&dyn Op> = (0..BATCH_LEN).map(|i| all_dyn[i & 1]).collect();
    let mega_dyn: Vec<&dyn Op> = (0..BATCH_LEN).map(|i| all_dyn[i & 7]).collect();

    let mono_enum: Vec<ClosedOp> = (0..BATCH_LEN).map(|_| all_enum[0]).collect();
    let bi_enum: Vec<ClosedOp> = (0..BATCH_LEN).map(|i| all_enum[i & 1]).collect();
    let mega_enum: Vec<ClosedOp> = (0..BATCH_LEN).map(|i| all_enum[i & 7]).collect();

    let mono_fn: Vec<usize> = (0..BATCH_LEN).map(|_| all_fn[0]).collect();
    let bi_fn: Vec<usize> = (0..BATCH_LEN).map(|i| all_fn[i & 1]).collect();
    let mega_fn: Vec<usize> = (0..BATCH_LEN).map(|i| all_fn[i & 7]).collect();

    let (_cl_mod, cl_eval) = build_cranelift_indirect_driver();

    println!("=== Run 21 (Rust AOT & Cranelift): Polymorphic Phase-Shift (10k rows/batch, 2000 batches) ===");

    // 1. Pure Rust AOT dyn Op
    {
        let mut lats = Vec::with_capacity(TOTAL_BATCHES);
        let mut total_sum = 0.0;
        for b in 0..TOTAL_BATCHES {
            let ops = if b < MONO_BATCHES { &mono_dyn } else if b < MONO_BATCHES + BI_BATCHES { &bi_dyn } else { &mega_dyn };
            let t0 = Instant::now();
            total_sum += black_box(eval_dyn_batch(&vals, ops));
            lats.push(t0.elapsed().as_nanos() as f64 / 1e3);
        }
        println!("\n[Pure Rust AOT: &[&dyn Op] vtable] total_sum = {:.4}", total_sum);
        summarize("  Phase 1: Monomorphic (100..999)", &lats[100..MONO_BATCHES]);
        summarize("  Phase 2: Bimorphic  (1100..1499)", &lats[MONO_BATCHES + 100..MONO_BATCHES + BI_BATCHES]);
        summarize("  Phase 3: Megamorphic(1600..1999)", &lats[MONO_BATCHES + BI_BATCHES + 100..]);
        println!("  Transition spikes: batch 1000 = {:.2} us | batch 1500 = {:.2} us", lats[1000], lats[1500]);
    }

    // 2. Pure Rust AOT closed enum match
    {
        let mut lats = Vec::with_capacity(TOTAL_BATCHES);
        let mut total_sum = 0.0;
        for b in 0..TOTAL_BATCHES {
            let ops = if b < MONO_BATCHES { &mono_enum } else if b < MONO_BATCHES + BI_BATCHES { &bi_enum } else { &mega_enum };
            let t0 = Instant::now();
            total_sum += black_box(eval_enum_batch(&vals, ops));
            lats.push(t0.elapsed().as_nanos() as f64 / 1e3);
        }
        println!("\n[Pure Rust AOT: Closed enum match] total_sum = {:.4}", total_sum);
        summarize("  Phase 1: Monomorphic (100..999)", &lats[100..MONO_BATCHES]);
        summarize("  Phase 2: Bimorphic  (1100..1499)", &lats[MONO_BATCHES + 100..MONO_BATCHES + BI_BATCHES]);
        summarize("  Phase 3: Megamorphic(1600..1999)", &lats[MONO_BATCHES + BI_BATCHES + 100..]);
        println!("  Transition spikes: batch 1000 = {:.2} us | batch 1500 = {:.2} us", lats[1000], lats[1500]);
    }

    // 3. Rust + Cranelift 0.116 call_indirect (zero PGO)
    {
        let mut lats = Vec::with_capacity(TOTAL_BATCHES);
        let mut total_sum = 0.0;
        for b in 0..TOTAL_BATCHES {
            let fns = if b < MONO_BATCHES { &mono_fn } else if b < MONO_BATCHES + BI_BATCHES { &bi_fn } else { &mega_fn };
            let t0 = Instant::now();
            total_sum += black_box(unsafe { cl_eval(vals.as_ptr(), fns.as_ptr(), BATCH_LEN) });
            lats.push(t0.elapsed().as_nanos() as f64 / 1e3);
        }
        println!("\n[Rust + Cranelift 0.116: call_indirect (0 PGO)] total_sum = {:.4}", total_sum);
        summarize("  Phase 1: Monomorphic (100..999)", &lats[100..MONO_BATCHES]);
        summarize("  Phase 2: Bimorphic  (1100..1499)", &lats[MONO_BATCHES + 100..MONO_BATCHES + BI_BATCHES]);
        summarize("  Phase 3: Megamorphic(1600..1999)", &lats[MONO_BATCHES + BI_BATCHES + 100..]);
        println!("  Transition spikes: batch 1000 = {:.2} us | batch 1500 = {:.2} us", lats[1000], lats[1500]);
    }
}
