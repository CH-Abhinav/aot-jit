use std::ffi::c_void;
use std::fs;
use std::mem;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Instant;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlags};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

const NUM_OPS: usize = 16;
const NUM_CONSTS: usize = 16;

#[derive(Clone, Copy)]
struct RuleDef {
    thresh_a: f64,
    thresh_b: f64,
    consts: [f64; NUM_CONSTS],
    ops: [u32; NUM_OPS],
}

struct Dataset {
    col_a: Vec<f64>,
    col_b: Vec<f64>,
    col_c: Vec<f64>,
    col_d: Vec<f64>,
    rules: Vec<RuleDef>,
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

fn create_dataset(num_rows: usize, num_rules: usize, seed: u64) -> Dataset {
    let mut rng = SplitMix64(seed);
    let mut col_a = Vec::with_capacity(num_rows);
    let mut col_b = Vec::with_capacity(num_rows);
    let mut col_c = Vec::with_capacity(num_rows);
    let mut col_d = Vec::with_capacity(num_rows);

    for _ in 0..num_rows {
        col_a.push(rng.next_f64() * 200.0);
        col_b.push(rng.next_f64() * 200.0);
        col_c.push(rng.next_f64() * 50.0 + 1.0);
        col_d.push(rng.next_f64() * 20.0 + 0.5);
    }

    let mut rules = Vec::with_capacity(num_rules);
    for r in 0..num_rules {
        let thresh_a = 30.0 + rng.next_f64() * 70.0;
        let thresh_b = 110.0 + rng.next_f64() * 70.0;
        let mut consts = [0.0f64; NUM_CONSTS];
        for c in 0..NUM_CONSTS {
            consts[c] = 0.25 + rng.next_f64() * 1.25;
        }
        let mut ops = [0u32; NUM_OPS];
        for k in 0..NUM_OPS {
            let op = (rng.next_u64() % 3) as u32;
            let use_const = if op == 2 { 1u32 } else { (rng.next_u64() & 1) as u32 };
            let dst = ((k + r) & 3) as u32;
            let src1 = (rng.next_u64() & 3) as u32;
            let src2 = (rng.next_u64() & 3) as u32;
            let const_idx = (k & 15) as u32;
            ops[k] = op | (dst << 2) | (src1 << 4) | (src2 << 6) | (const_idx << 8) | (use_const << 12);
        }
        rules.push(RuleDef {
            thresh_a,
            thresh_b,
            consts,
            ops,
        });
    }

    Dataset {
        col_a,
        col_b,
        col_c,
        col_d,
        rules,
    }
}

#[inline(always)]
fn aot_eval_rule(ds: &Dataset, rule_id: usize, start_row: usize, len: usize) -> (i64, f64) {
    let rule = unsafe { ds.rules.get_unchecked(rule_id) };
    let ta = rule.thresh_a;
    let tb = rule.thresh_b;
    let a = &ds.col_a[start_row..start_row + len];
    let b = &ds.col_b[start_row..start_row + len];
    let c = &ds.col_c[start_row..start_row + len];
    let d = &ds.col_d[start_row..start_row + len];

    let mut matched: i64 = 0;
    let mut total_sum: f64 = 0.0;

    unsafe {
        for i in 0..len {
            let va = *a.get_unchecked(i);
            let vb = *b.get_unchecked(i);
            if va > ta && vb < tb {
                matched += 1;
                let mut regs = [va, vb, *c.get_unchecked(i), *d.get_unchecked(i)];
                for k in 0..NUM_OPS {
                    let ins = *rule.ops.get_unchecked(k);
                    let op = ins & 3;
                    let dst = ((ins >> 2) & 3) as usize;
                    let src1 = ((ins >> 4) & 3) as usize;
                    let rhs = if (ins & (1 << 12)) != 0 {
                        let cidx = ((ins >> 8) & 15) as usize;
                        *rule.consts.get_unchecked(cidx)
                    } else {
                        let src2 = ((ins >> 6) & 3) as usize;
                        *regs.get_unchecked(src2)
                    };
                    let lhs = *regs.get_unchecked(src1);
                    let res = match op {
                        0 => lhs + rhs,
                        1 => lhs - rhs,
                        _ => lhs * rhs,
                    };
                    *regs.get_unchecked_mut(dst) = res;
                }
                total_sum += regs[0] + regs[1] + regs[2] + regs[3];
            }
        }
    }
    (matched, total_sum)
}

type JitRuleFn = unsafe extern "C" fn(
    *const f64,
    *const f64,
    *const f64,
    *const f64,
    usize,
    usize,
    *mut f64,
) -> i64;

struct CraneliftCompiler {
    module: JITModule,
    ctx: cranelift_codegen::Context,
    fb_ctx: FunctionBuilderContext,
    counter: usize,
}

impl CraneliftCompiler {
    fn new() -> Self {
        let mut flag_builder = settings::builder();
        flag_builder.set("opt_level", "speed").unwrap();
        let isa_builder = cranelift_native::builder().unwrap();
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .unwrap();
        let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        let module = JITModule::new(builder);
        let ctx = module.make_context();
        let fb_ctx = FunctionBuilderContext::new();
        Self {
            module,
            ctx,
            fb_ctx,
            counter: 0,
        }
    }

    fn compile_rule(&mut self, rule: &RuleDef) -> *const u8 {
        self.module.clear_context(&mut self.ctx);
        let ptr_ty = self.module.target_config().pointer_type();

        for _ in 0..7 {
            self.ctx.func.signature.params.push(AbiParam::new(ptr_ty));
        }
        self.ctx.func.signature.returns.push(AbiParam::new(types::I64));

        {
            let mut builder = FunctionBuilder::new(&mut self.ctx.func, &mut self.fb_ctx);
            let entry = builder.create_block();
            let loop_hdr = builder.create_block();
            let loop_body = builder.create_block();
            let check_b = builder.create_block();
            let compute_blk = builder.create_block();
            let loop_next = builder.create_block();
            let loop_exit = builder.create_block();

            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);
            builder.seal_block(entry);

            let col_a = builder.block_params(entry)[0];
            let col_b = builder.block_params(entry)[1];
            let col_c = builder.block_params(entry)[2];
            let col_d = builder.block_params(entry)[3];
            let start_row = builder.block_params(entry)[4];
            let len = builder.block_params(entry)[5];
            let out_sum = builder.block_params(entry)[6];

            let end_row = builder.ins().iadd(start_row, len);

            let v_i = Variable::from_u32(0);
            let v_matched = Variable::from_u32(1);
            let v_sum = Variable::from_u32(2);
            builder.declare_var(v_i, types::I64);
            builder.declare_var(v_matched, types::I64);
            builder.declare_var(v_sum, types::F64);

            builder.def_var(v_i, start_row);
            let zero_i = builder.ins().iconst(types::I64, 0);
            let zero_f = builder.ins().f64const(0.0);
            builder.def_var(v_matched, zero_i);
            builder.def_var(v_sum, zero_f);

            let c_ta = builder.ins().f64const(rule.thresh_a);
            let c_tb = builder.ins().f64const(rule.thresh_b);

            builder.ins().jump(loop_hdr, &[]);

            builder.switch_to_block(loop_hdr);
            let cur_i = builder.use_var(v_i);
            let done = builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, cur_i, end_row);
            builder.ins().brif(done, loop_exit, &[], loop_body, &[]);

            builder.switch_to_block(loop_body);
            let off = builder.ins().ishl_imm(cur_i, 3);
            let pa = builder.ins().iadd(col_a, off);
            let va = builder.ins().load(types::F64, MemFlags::trusted(), pa, 0);
            let cond_a = builder.ins().fcmp(FloatCC::GreaterThan, va, c_ta);
            builder.ins().brif(cond_a, check_b, &[], loop_next, &[]);

            builder.switch_to_block(check_b);
            let pb = builder.ins().iadd(col_b, off);
            let vb = builder.ins().load(types::F64, MemFlags::trusted(), pb, 0);
            let cond_b = builder.ins().fcmp(FloatCC::LessThan, vb, c_tb);
            builder.ins().brif(cond_b, compute_blk, &[], loop_next, &[]);

            builder.switch_to_block(compute_blk);
            let m_cur = builder.use_var(v_matched);
            let m_next = builder.ins().iadd_imm(m_cur, 1);
            builder.def_var(v_matched, m_next);

            let pc = builder.ins().iadd(col_c, off);
            let pd = builder.ins().iadd(col_d, off);
            let vc = builder.ins().load(types::F64, MemFlags::trusted(), pc, 0);
            let vd = builder.ins().load(types::F64, MemFlags::trusted(), pd, 0);

            let mut regs = [va, vb, vc, vd];
            for k in 0..NUM_OPS {
                let ins = rule.ops[k];
                let op = ins & 3;
                let dst = ((ins >> 2) & 3) as usize;
                let src1 = ((ins >> 4) & 3) as usize;
                let rhs = if (ins & (1 << 12)) != 0 {
                    let cidx = ((ins >> 8) & 15) as usize;
                    builder.ins().f64const(rule.consts[cidx])
                } else {
                    let src2 = ((ins >> 6) & 3) as usize;
                    regs[src2]
                };
                let lhs = regs[src1];
                regs[dst] = match op {
                    0 => builder.ins().fadd(lhs, rhs),
                    1 => builder.ins().fsub(lhs, rhs),
                    _ => builder.ins().fmul(lhs, rhs),
                };
            }

            let s01 = builder.ins().fadd(regs[0], regs[1]);
            let s012 = builder.ins().fadd(s01, regs[2]);
            let s0123 = builder.ins().fadd(s012, regs[3]);
            let sum_cur = builder.use_var(v_sum);
            let sum_next = builder.ins().fadd(sum_cur, s0123);
            builder.def_var(v_sum, sum_next);
            builder.ins().jump(loop_next, &[]);

            builder.switch_to_block(loop_next);
            let next_i = builder.ins().iadd_imm(cur_i, 1);
            builder.def_var(v_i, next_i);
            builder.ins().jump(loop_hdr, &[]);

            builder.switch_to_block(loop_exit);
            let final_sum = builder.use_var(v_sum);
            let final_matched = builder.use_var(v_matched);
            builder.ins().store(MemFlags::trusted(), final_sum, out_sum, 0);
            builder.ins().return_(&[final_matched]);

            builder.seal_all_blocks();
            builder.finalize();
        }

        self.counter += 1;
        let name = format!("rule_jit_{}", self.counter);
        let id = self
            .module
            .declare_function(&name, Linkage::Local, &self.ctx.func.signature)
            .unwrap();
        self.module.define_function(id, &mut self.ctx).unwrap();
        self.module.finalize_definitions().unwrap();
        self.module.get_finalized_function(id)
    }
}

struct Workload {
    name: &'static str,
    num_rules: usize,
    num_reqs: usize,
    batch_len: usize,
    req_rules: Vec<usize>,
    req_starts: Vec<usize>,
}

fn load_workload(name: &'static str, path: &str) -> Workload {
    let bytes = fs::read(path).expect("failed to read workload bin");
    let read_i32 = |off: usize| -> i32 {
        i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
    };
    let num_rules = read_i32(0) as usize;
    let num_reqs = read_i32(4) as usize;
    let batch_len = read_i32(8) as usize;
    let mut req_rules = Vec::with_capacity(num_reqs);
    let mut req_starts = Vec::with_capacity(num_reqs);
    let mut off = 12;
    for _ in 0..num_reqs {
        req_rules.push(read_i32(off) as usize);
        off += 4;
    }
    for _ in 0..num_reqs {
        req_starts.push(read_i32(off) as usize);
        off += 4;
    }
    Workload {
        name,
        num_rules,
        num_reqs,
        batch_len,
        req_rules,
        req_starts,
    }
}

struct BenchResult {
    engine: String,
    total_ms: f64,
    req_per_sec: f64,
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    p999_us: f64,
    max_us: f64,
    jit_classes: usize,
    jit_pct: f64,
    matched: i64,
    sum: f64,
}

impl BenchResult {
    fn new(
        engine: String,
        total_ns: u128,
        mut lats: Vec<u64>,
        num_reqs: usize,
        jit_classes: usize,
        jit_reqs: usize,
        matched: i64,
        sum: f64,
    ) -> Self {
        lats.sort_unstable();
        let total_ms = total_ns as f64 / 1e6;
        let req_per_sec = num_reqs as f64 / (total_ns as f64 / 1e9);
        Self {
            engine,
            total_ms,
            req_per_sec,
            p50_us: lats[(num_reqs as f64 * 0.50) as usize] as f64 / 1e3,
            p95_us: lats[(num_reqs as f64 * 0.95) as usize] as f64 / 1e3,
            p99_us: lats[(num_reqs as f64 * 0.99) as usize] as f64 / 1e3,
            p999_us: lats[((num_reqs as f64 * 0.999) as usize).min(num_reqs - 1)] as f64 / 1e3,
            max_us: lats[num_reqs - 1] as f64 / 1e3,
            jit_classes,
            jit_pct: 100.0 * jit_reqs as f64 / num_reqs as f64,
            matched,
            sum,
        }
    }
}

fn print_header() {
    println!(
        "{:<42} | {:>8} | {:>9} | {:>7} | {:>7} | {:>8} | {:>8} | {:>8} | {:>6} | {:>6}",
        "Engine", "Total ms", "req/s", "P50 us", "P95 us", "P99 us", "P99.9 us", "Max us", "JIT #", "JIT %"
    );
    println!("{}", "-".repeat(134));
}

fn print_row(r: &BenchResult) {
    println!(
        "{:<42} | {:>8.2} | {:>9.0} | {:>7.2} | {:>7.2} | {:>8.2} | {:>8.2} | {:>8.1} | {:>6} | {:>5.1}%",
        r.engine, r.total_ms, r.req_per_sec, r.p50_us, r.p95_us, r.p99_us, r.p999_us, r.max_us,
        r.jit_classes, r.jit_pct
    );
}

fn run_tiered_async(
    label: String,
    ds: &Arc<Dataset>,
    wl: &Workload,
    threshold: usize,
) -> BenchResult {
    let cache: Arc<Vec<AtomicPtr<c_void>>> = Arc::new(
        (0..wl.num_rules)
            .map(|_| AtomicPtr::new(std::ptr::null_mut()))
            .collect(),
    );
    let compiled_count = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel::<usize>();

    let bg_ds = Arc::clone(ds);
    let bg_cache = Arc::clone(&cache);
    let bg_count = Arc::clone(&compiled_count);

    // Keep JITModule alive until after the timed loop finishes!
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let bg_thread = thread::spawn(move || {
        let mut compiler = CraneliftCompiler::new();
        // Pre-warm Cranelift internal allocator with 1 throwaway compile before timed loop
        let _ = compiler.compile_rule(&bg_ds.rules[0]);
        done_tx.send(()).unwrap();

        while let Ok(rid) = rx.recv() {
            let code_ptr = compiler.compile_rule(&bg_ds.rules[rid]);
            bg_cache[rid].store(code_ptr as *mut c_void, Ordering::Release);
            bg_count.fetch_add(1, Ordering::Relaxed);
        }
        // Keep `compiler` (and its executable JIT pages) alive until caller drops `tx` and joins!
        compiler
    });

    // Wait for background compiler init
    done_rx.recv().unwrap();

    let mut hits = vec![0usize; wl.num_rules];
    let mut lats = Vec::with_capacity(wl.num_reqs);
    let mut jit_reqs = 0usize;
    let mut total_matched: i64 = 0;
    let mut total_sum: f64 = 0.0;

    let col_a = ds.col_a.as_ptr();
    let col_b = ds.col_b.as_ptr();
    let col_c = ds.col_c.as_ptr();
    let col_d = ds.col_d.as_ptr();

    let t0 = Instant::now();
    for i in 0..wl.num_reqs {
        let rt0 = Instant::now();
        let rid = wl.req_rules[i];
        let start = wl.req_starts[i];
        let ptr = cache[rid].load(Ordering::Acquire);
        let (m, s) = if !ptr.is_null() {
            let f: JitRuleFn = unsafe { mem::transmute(ptr) };
            let mut out_s = 0.0f64;
            let m = unsafe { f(col_a, col_b, col_c, col_d, start, wl.batch_len, &mut out_s) };
            jit_reqs += 1;
            (m, out_s)
        } else {
            hits[rid] += 1;
            if hits[rid] == threshold {
                let _ = tx.send(rid);
            }
            aot_eval_rule(ds, rid, start, wl.batch_len)
        };
        lats.push(rt0.elapsed().as_nanos() as u64);
        total_matched += m;
        total_sum += s;
    }
    let total_ns = t0.elapsed().as_nanos();
    let final_compiled = compiled_count.load(Ordering::Relaxed);

    drop(tx);
    let _keep_alive = bg_thread.join().unwrap();

    BenchResult::new(
        label,
        total_ns,
        lats,
        wl.num_reqs,
        final_compiled,
        jit_reqs,
        total_matched,
        total_sum,
    )
}

fn workload_path(filename: &str) -> String {
    let base = std::env::var_os("RUN20_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(filename).to_string_lossy().into_owned()
}

fn main() {
    let ds = Arc::new(create_dataset(65_536, 4_000, 0xCAFEBABE12345678));

    let workloads = [
        (
            load_workload("Regime 1: Small Micro-Batch Zipf (K=2000, M=200k, B=512, s=1.25)", &workload_path("run20_wl_0.bin")),
            30usize,
            100usize,
        ),
        (
            load_workload("Regime 2: Medium Micro-Batch Zipf (K=2000, M=60k, B=2048, s=1.25)", &workload_path("run20_wl_1.bin")),
            15usize,
            40usize,
        ),
        (
            load_workload("Regime 3: DataFusion Batch Zipf (K=2000, M=20k, B=8192, s=1.25)", &workload_path("run20_wl_2.bin")),
            5usize,
            15usize,
        ),
        (
            load_workload("Regime 4: Uniform All-Cold Adversarial (K=4000, M=20k, B=512)", &workload_path("run20_wl_3.bin")),
            30usize,
            100usize,
        ),
    ];

    println!("Run 20 (Cranelift Counter-Test): Pure Rust AOT vs. Pure Cranelift 0.116 vs. Tiered AOT+Cranelift\n");

    let col_a = ds.col_a.as_ptr();
    let col_b = ds.col_b.as_ptr();
    let col_c = ds.col_c.as_ptr();
    let col_d = ds.col_d.as_ptr();

    for (wl, t_low, t_hi) in &workloads {
        println!("=== {} ===", wl.name);
        print_header();

        // 1. Pure Rust AOT
        let res_aot = {
            let mut lats = Vec::with_capacity(wl.num_reqs);
            let mut total_matched = 0i64;
            let mut total_sum = 0.0f64;
            let t0 = Instant::now();
            for i in 0..wl.num_reqs {
                let rt0 = Instant::now();
                let (m, s) = aot_eval_rule(&ds, wl.req_rules[i], wl.req_starts[i], wl.batch_len);
                lats.push(rt0.elapsed().as_nanos() as u64);
                total_matched += m;
                total_sum += s;
            }
            let total_ns = t0.elapsed().as_nanos();
            BenchResult::new(
                "1. Pure Rust AOT (-C target-cpu=native)".into(),
                total_ns,
                lats,
                wl.num_reqs,
                0,
                0,
                total_matched,
                total_sum,
            )
        };
        print_row(&res_aot);

        // 2. Pure Cranelift JIT (Eager: compile every rule on first sight)
        let res_eager = {
            let mut compiler = CraneliftCompiler::new();
            let _ = compiler.compile_rule(&ds.rules[0]); // pre-warm allocator
            let mut cache: Vec<Option<JitRuleFn>> = vec![None; wl.num_rules];
            let mut compiled = 0usize;
            let mut lats = Vec::with_capacity(wl.num_reqs);
            let mut total_matched = 0i64;
            let mut total_sum = 0.0f64;
            let t0 = Instant::now();
            for i in 0..wl.num_reqs {
                let rt0 = Instant::now();
                let rid = wl.req_rules[i];
                let f = match cache[rid] {
                    Some(f) => f,
                    None => {
                        let ptr = compiler.compile_rule(&ds.rules[rid]);
                        let f: JitRuleFn = unsafe { mem::transmute(ptr) };
                        cache[rid] = Some(f);
                        compiled += 1;
                        f
                    }
                };
                let mut out_s = 0.0f64;
                let m = unsafe { f(col_a, col_b, col_c, col_d, wl.req_starts[i], wl.batch_len, &mut out_s) };
                lats.push(rt0.elapsed().as_nanos() as u64);
                total_matched += m;
                total_sum += out_s;
            }
            let total_ns = t0.elapsed().as_nanos();
            BenchResult::new(
                "2. Pure Cranelift 0.116 JIT (Eager)".into(),
                total_ns,
                lats,
                wl.num_reqs,
                compiled,
                wl.num_reqs,
                total_matched,
                total_sum,
            )
        };
        print_row(&res_eager);

        // 3. Tiered AOT + Cranelift (Sync T=t_hi)
        let res_sync = {
            let mut compiler = CraneliftCompiler::new();
            let _ = compiler.compile_rule(&ds.rules[0]);
            let mut cache: Vec<Option<JitRuleFn>> = vec![None; wl.num_rules];
            let mut hits = vec![0usize; wl.num_rules];
            let mut compiled = 0usize;
            let mut jit_reqs = 0usize;
            let mut lats = Vec::with_capacity(wl.num_reqs);
            let mut total_matched = 0i64;
            let mut total_sum = 0.0f64;
            let t0 = Instant::now();
            for i in 0..wl.num_reqs {
                let rt0 = Instant::now();
                let rid = wl.req_rules[i];
                let (m, s) = if let Some(f) = cache[rid] {
                    let mut out_s = 0.0f64;
                    let m = unsafe { f(col_a, col_b, col_c, col_d, wl.req_starts[i], wl.batch_len, &mut out_s) };
                    jit_reqs += 1;
                    (m, out_s)
                } else {
                    hits[rid] += 1;
                    if hits[rid] == *t_hi {
                        let ptr = compiler.compile_rule(&ds.rules[rid]);
                        let f: JitRuleFn = unsafe { mem::transmute(ptr) };
                        cache[rid] = Some(f);
                        compiled += 1;
                        let mut out_s = 0.0f64;
                        let m = unsafe { f(col_a, col_b, col_c, col_d, wl.req_starts[i], wl.batch_len, &mut out_s) };
                        jit_reqs += 1;
                        (m, out_s)
                    } else {
                        aot_eval_rule(&ds, rid, wl.req_starts[i], wl.batch_len)
                    }
                };
                lats.push(rt0.elapsed().as_nanos() as u64);
                total_matched += m;
                total_sum += s;
            }
            let total_ns = t0.elapsed().as_nanos();
            BenchResult::new(
                format!("3. Tiered AOT+Cranelift (Sync T={})", t_hi),
                total_ns,
                lats,
                wl.num_reqs,
                compiled,
                jit_reqs,
                total_matched,
                total_sum,
            )
        };
        print_row(&res_sync);

        // 4. Tiered AOT + Cranelift (Async T=t_low)
        let res_async_low = run_tiered_async(
            format!("4. Tiered AOT+Cranelift (Async T={})", t_low),
            &ds,
            wl,
            *t_low,
        );
        print_row(&res_async_low);

        // 5. Tiered AOT + Cranelift (Async T=t_hi)
        let res_async_hi = run_tiered_async(
            format!("5. Tiered AOT+Cranelift (Async T={})", t_hi),
            &ds,
            wl,
            *t_hi,
        );
        print_row(&res_async_hi);

        let all = [&res_aot, &res_eager, &res_sync, &res_async_low, &res_async_hi];
        let mut ok = true;
        for r in all {
            let rel_err = (r.sum - res_aot.sum).abs() / res_aot.sum.abs().max(1.0);
            if r.matched != res_aot.matched || rel_err > 1e-11 {
                ok = false;
                println!("PARITY FAIL on {}: matched={} (exp {}), rel_err={:e}", r.engine, r.matched, res_aot.matched, rel_err);
            }
        }
        if ok {
            println!("PARITY PASS: matched={} | sum={:.4} (exact match across all 5 engines)\n", res_aot.matched, res_aot.sum);
        }
    }
}
