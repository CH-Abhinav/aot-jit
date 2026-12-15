use std::env;
use std::mem;
use std::time::Instant;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlags};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

const NUM_ROWS: usize = 20_000_000;
const BATCH_SIZE: usize = 8_192;
const WARMUP: usize = 5;
const TRIALS: usize = 20;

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

#[no_mangle]
#[inline(never)]
pub extern "C" fn eval_chunk_aot(
    a: *const f64,
    b: *const f64,
    c: *const f64,
    d: *const f64,
    out: *mut f64,
    len: usize,
) {
    unsafe {
        let sa = std::slice::from_raw_parts(a, len);
        let sb = std::slice::from_raw_parts(b, len);
        let sc = std::slice::from_raw_parts(c, len);
        let sd = std::slice::from_raw_parts(d, len);
        let sout = std::slice::from_raw_parts_mut(out, len);
        for i in 0..len {
            let va = *sa.get_unchecked(i);
            let vb = *sb.get_unchecked(i);
            let vc = *sc.get_unchecked(i);
            let vd = *sd.get_unchecked(i);
            let t1 = (va * 1.15 + vb * 0.85) - (vc * 0.42 + vd * 0.18);
            let t2 = (va + vb) - vc * 0.25;
            let t3 = vd * 2.5 - va * 0.3;
            *sout.get_unchecked_mut(i) = (t1 * t2 + t3) * 0.5;
        }
    }
}

type ChunkFn = unsafe extern "C" fn(*const f64, *const f64, *const f64, *const f64, *mut f64, usize);

fn build_cranelift_scalar() -> (JITModule, ChunkFn) {
    let mut fb = settings::builder();
    fb.set("opt_level", "speed").unwrap();
    let isa = cranelift_native::builder().unwrap().finish(settings::Flags::new(fb)).unwrap();
    let mut module = JITModule::new(JITBuilder::with_isa(isa, cranelift_module::default_libcall_names()));
    let mut ctx = module.make_context();
    let mut fbc = FunctionBuilderContext::new();
    let ptr = module.target_config().pointer_type();
    for _ in 0..6 {
        ctx.func.signature.params.push(AbiParam::new(ptr));
    }

    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
        let entry = b.create_block();
        let hdr = b.create_block();
        let body = b.create_block();
        let exit = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let pa = b.block_params(entry)[0];
        let pb = b.block_params(entry)[1];
        let pc = b.block_params(entry)[2];
        let pd = b.block_params(entry)[3];
        let pout = b.block_params(entry)[4];
        let len = b.block_params(entry)[5];

        let c115 = b.ins().f64const(1.15);
        let c085 = b.ins().f64const(0.85);
        let c042 = b.ins().f64const(0.42);
        let c018 = b.ins().f64const(0.18);
        let c025 = b.ins().f64const(0.25);
        let c250 = b.ins().f64const(2.5);
        let c030 = b.ins().f64const(0.3);
        let c050 = b.ins().f64const(0.5);

        let vi = Variable::from_u32(0);
        b.declare_var(vi, types::I64);
        let z = b.ins().iconst(types::I64, 0);
        b.def_var(vi, z);
        b.ins().jump(hdr, &[]);

        b.switch_to_block(hdr);
        let i = b.use_var(vi);
        let done = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
        b.ins().brif(done, exit, &[], body, &[]);

        b.switch_to_block(body);
        let off = b.ins().ishl_imm(i, 3);
        let aa = b.ins().iadd(pa, off);
        let ab = b.ins().iadd(pb, off);
        let ac = b.ins().iadd(pc, off);
        let ad = b.ins().iadd(pd, off);
        let va = b.ins().load(types::F64, MemFlags::trusted(), aa, 0);
        let vb = b.ins().load(types::F64, MemFlags::trusted(), ab, 0);
        let vc = b.ins().load(types::F64, MemFlags::trusted(), ac, 0);
        let vd = b.ins().load(types::F64, MemFlags::trusted(), ad, 0);

        let m1 = b.ins().fmul(va, c115);
        let m2 = b.ins().fmul(vb, c085);
        let p1 = b.ins().fadd(m1, m2);
        let m3 = b.ins().fmul(vc, c042);
        let m4 = b.ins().fmul(vd, c018);
        let p2 = b.ins().fadd(m3, m4);
        let t1 = b.ins().fsub(p1, p2);

        let ab_sum = b.ins().fadd(va, vb);
        let mc = b.ins().fmul(vc, c025);
        let t2 = b.ins().fsub(ab_sum, mc);

        let md = b.ins().fmul(vd, c250);
        let ma = b.ins().fmul(va, c030);
        let t3 = b.ins().fsub(md, ma);

        let t12 = b.ins().fmul(t1, t2);
        let t123 = b.ins().fadd(t12, t3);
        let res = b.ins().fmul(t123, c050);

        let po = b.ins().iadd(pout, off);
        b.ins().store(MemFlags::trusted(), res, po, 0);
        let ni = b.ins().iadd_imm(i, 1);
        b.def_var(vi, ni);
        b.ins().jump(hdr, &[]);

        b.switch_to_block(exit);
        b.ins().return_(&[]);
        b.seal_all_blocks();
        b.finalize();
    }

    let id = module.declare_function("cl_scalar", Linkage::Local, &ctx.func.signature).unwrap();
    module.define_function(id, &mut ctx).unwrap();
    module.finalize_definitions().unwrap();
    let f: ChunkFn = unsafe { mem::transmute(module.get_finalized_function(id)) };
    (module, f)
}

fn build_cranelift_f64x2() -> (JITModule, ChunkFn) {
    let mut fb = settings::builder();
    fb.set("opt_level", "speed").unwrap();
    let isa = cranelift_native::builder().unwrap().finish(settings::Flags::new(fb)).unwrap();
    let mut module = JITModule::new(JITBuilder::with_isa(isa, cranelift_module::default_libcall_names()));
    let mut ctx = module.make_context();
    let mut fbc = FunctionBuilderContext::new();
    let ptr = module.target_config().pointer_type();
    for _ in 0..6 {
        ctx.func.signature.params.push(AbiParam::new(ptr));
    }

    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
        let entry = b.create_block();
        let hdr = b.create_block();
        let body = b.create_block();
        let exit = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let pa = b.block_params(entry)[0];
        let pb = b.block_params(entry)[1];
        let pc = b.block_params(entry)[2];
        let pd = b.block_params(entry)[3];
        let pout = b.block_params(entry)[4];
        let len = b.block_params(entry)[5];

        let splat = |b: &mut FunctionBuilder, v: f64| {
            let s = b.ins().f64const(v);
            b.ins().splat(types::F64X2, s)
        };
        let c115 = splat(&mut b, 1.15);
        let c085 = splat(&mut b, 0.85);
        let c042 = splat(&mut b, 0.42);
        let c018 = splat(&mut b, 0.18);
        let c025 = splat(&mut b, 0.25);
        let c250 = splat(&mut b, 2.5);
        let c030 = splat(&mut b, 0.3);
        let c050 = splat(&mut b, 0.5);

        let vi = Variable::from_u32(0);
        b.declare_var(vi, types::I64);
        let z = b.ins().iconst(types::I64, 0);
        b.def_var(vi, z);
        b.ins().jump(hdr, &[]);

        b.switch_to_block(hdr);
        let i = b.use_var(vi);
        let done = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
        b.ins().brif(done, exit, &[], body, &[]);

        b.switch_to_block(body);
        let off = b.ins().ishl_imm(i, 3);
        let aa = b.ins().iadd(pa, off);
        let ab = b.ins().iadd(pb, off);
        let ac = b.ins().iadd(pc, off);
        let ad = b.ins().iadd(pd, off);
        let po = b.ins().iadd(pout, off);

        for lane in 0..2 {
            let disp = (lane * 16) as i32;
            let va = b.ins().load(types::F64X2, MemFlags::trusted(), aa, disp);
            let vb = b.ins().load(types::F64X2, MemFlags::trusted(), ab, disp);
            let vc = b.ins().load(types::F64X2, MemFlags::trusted(), ac, disp);
            let vd = b.ins().load(types::F64X2, MemFlags::trusted(), ad, disp);

            let m1 = b.ins().fmul(va, c115);
            let m2 = b.ins().fmul(vb, c085);
            let p1 = b.ins().fadd(m1, m2);
            let m3 = b.ins().fmul(vc, c042);
            let m4 = b.ins().fmul(vd, c018);
            let p2 = b.ins().fadd(m3, m4);
            let t1 = b.ins().fsub(p1, p2);

            let ab_sum = b.ins().fadd(va, vb);
            let mc = b.ins().fmul(vc, c025);
            let t2 = b.ins().fsub(ab_sum, mc);

            let md = b.ins().fmul(vd, c250);
            let ma = b.ins().fmul(va, c030);
            let t3 = b.ins().fsub(md, ma);

            let t12 = b.ins().fmul(t1, t2);
            let t123 = b.ins().fadd(t12, t3);
            let res = b.ins().fmul(t123, c050);

            b.ins().store(MemFlags::trusted(), res, po, disp);
        }
        let ni = b.ins().iadd_imm(i, 4);
        b.def_var(vi, ni);
        b.ins().jump(hdr, &[]);

        b.switch_to_block(exit);
        b.ins().return_(&[]);
        b.seal_all_blocks();
        b.finalize();
    }

    let id = module.declare_function("cl_f64x2", Linkage::Local, &ctx.func.signature).unwrap();
    module.define_function(id, &mut ctx).unwrap();
    module.finalize_definitions().unwrap();
    let f: ChunkFn = unsafe { mem::transmute(module.get_finalized_function(id)) };
    (module, f)
}

fn bench(label: &str, a: &[f64], b: &[f64], c: &[f64], d: &[f64], out: &mut [f64], f: ChunkFn) {
    let run_once = |out: &mut [f64]| {
        let mut off = 0;
        while off < NUM_ROWS {
            let len = (NUM_ROWS - off).min(BATCH_SIZE);
            unsafe {
                f(
                    a.as_ptr().add(off),
                    b.as_ptr().add(off),
                    c.as_ptr().add(off),
                    d.as_ptr().add(off),
                    out.as_mut_ptr().add(off),
                    len,
                );
            }
            off += len;
        }
    };

    for _ in 0..WARMUP {
        run_once(out);
    }

    let mut times = Vec::with_capacity(TRIALS);
    for _ in 0..TRIALS {
        let t0 = Instant::now();
        run_once(out);
        times.push(t0.elapsed().as_secs_f64() * 1e3);
    }

    let sum: f64 = out.iter().copied().sum();
    times.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let med = (times[TRIALS / 2 - 1] + times[TRIALS / 2]) * 0.5;
    let mean = times.iter().sum::<f64>() / TRIALS as f64;
    let var = times.iter().map(|t| (t - mean).powi(2)).sum::<f64>() / (TRIALS - 1) as f64;
    let sd = var.sqrt();
    let ci95 = 1.96 * sd / (TRIALS as f64).sqrt();
    let mrows = (NUM_ROWS as f64 / (med / 1e3)) / 1e6;
    println!(
        "{:<44} | Med: {:>6.2} ms | Mean: {:>6.2} +/- {:>4.2} ms | SD: {:>4.2} ms | {:>6.1}M rows/s | sum={:.4}",
        label, med, mean, ci95, sd, mrows, sum
    );
}

fn main() {
    let mode = env::args().nth(1).unwrap_or_else(|| "all".into());
    let mut rng = SplitMix64(0x123456789ABCDEF0);
    let mut a = Vec::with_capacity(NUM_ROWS);
    let mut b = Vec::with_capacity(NUM_ROWS);
    let mut c = Vec::with_capacity(NUM_ROWS);
    let mut d = Vec::with_capacity(NUM_ROWS);
    for _ in 0..NUM_ROWS {
        a.push(rng.next_f64() * 100.0 + 1.0);
        b.push(rng.next_f64() * 100.0 + 1.0);
        c.push(rng.next_f64() * 50.0 + 1.0);
        d.push(rng.next_f64() * 20.0 + 1.0);
    }
    let mut out = vec![0.0f64; NUM_ROWS];

    if mode == "avx2" {
        bench("Rust AOT (-C target-cpu=native, default AVX2)", &a, &b, &c, &d, &mut out, eval_chunk_aot);
    } else if mode == "avx512" {
        bench("Rust AOT (forced prefer-vector-width=512)", &a, &b, &c, &d, &mut out, eval_chunk_aot);
        let (_m1, cl_scalar) = build_cranelift_scalar();
        bench("Cranelift 0.116 Scalar (F64)", &a, &b, &c, &d, &mut out, cl_scalar);
        let (_m2, cl_simd) = build_cranelift_f64x2();
        bench("Cranelift 0.116 Explicit SIMD (2x F64X2)", &a, &b, &c, &d, &mut out, cl_simd);
    } else {
        bench("Rust AOT (-C target-cpu=native)", &a, &b, &c, &d, &mut out, eval_chunk_aot);
        let (_m1, cl_scalar) = build_cranelift_scalar();
        bench("Cranelift 0.116 Scalar (F64)", &a, &b, &c, &d, &mut out, cl_scalar);
        let (_m2, cl_simd) = build_cranelift_f64x2();
        bench("Cranelift 0.116 Explicit SIMD (2x F64X2)", &a, &b, &c, &d, &mut out, cl_simd);
    }
}
