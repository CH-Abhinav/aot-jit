use std::slice;
use std::time::Instant;

// 16-op dynamic rule representation (serialized for both Rust AOT VM and Java ClassFile JIT).
// Each rule filters rows with:
//   (a[i] > thresh_a) && (b[i] < thresh_b)
// and for surviving rows evaluates a 16-op expression over (a, b, c, d) using
// a 4-register bytecode program (16 instructions) so every rule has a genuinely
// distinct AST / instruction sequence and distinct constants.
//
// Instruction encoding (packed u32):
//   bits  0..2  : op   (0 = ADD, 1 = SUB, 2 = MUL, 3 = FMA_LIKE/ADD_CONST)
//   bits  2..4  : dst  (0..3 -> r0..r3)
//   bits  4..6  : src1 (0..3 -> r0..r3)
//   bits  6..8  : src2 (0..3 -> r0..r3)
//   bits  8..12 : const_idx (0..15 -> rule.consts[const_idx])
//   bit  12     : use_const (1 -> rhs is rule.consts[const_idx], 0 -> rhs is regs[src2])

pub const NUM_OPS: usize = 16;
pub const NUM_CONSTS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RuleDef {
    pub thresh_a: f64,
    pub thresh_b: f64,
    pub consts: [f64; NUM_CONSTS],
    pub ops: [u32; NUM_OPS],
}

#[repr(C)]
pub struct Dataset {
    pub num_rows: usize,
    pub col_a: *const f64,
    pub col_b: *const f64,
    pub col_c: *const f64,
    pub col_d: *const f64,
    pub num_rules: usize,
    pub rules: *const RuleDef,
}

struct OwnedDataset {
    col_a: Vec<f64>,
    col_b: Vec<f64>,
    col_c: Vec<f64>,
    col_d: Vec<f64>,
    rules: Vec<RuleDef>,
    meta: Dataset,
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
        // Uniform in [0.0, 1.0)
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

#[no_mangle]
pub extern "C" fn create_dataset(num_rows: usize, num_rules: usize, seed: u64) -> *mut Dataset {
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
        // Selectivity ~35-55% per rule
        let thresh_a = 30.0 + rng.next_f64() * 70.0;
        let thresh_b = 110.0 + rng.next_f64() * 70.0;

        let mut consts = [0.0f64; NUM_CONSTS];
        for c in 0..NUM_CONSTS {
            // Keep magnitudes bounded so 16 ops never overflow or hit Inf/NaN
            consts[c] = 0.25 + rng.next_f64() * 1.25;
        }

        let mut ops = [0u32; NUM_OPS];
        for k in 0..NUM_OPS {
            let op = (rng.next_u64() % 3) as u32; // 0=ADD, 1=SUB, 2=MUL
            // Avoid explosive repeated squaring: if op==MUL, multiply by bounded const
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

    let mut owned = Box::new(OwnedDataset {
        col_a,
        col_b,
        col_c,
        col_d,
        rules,
        meta: Dataset {
            num_rows,
            col_a: std::ptr::null(),
            col_b: std::ptr::null(),
            col_c: std::ptr::null(),
            col_d: std::ptr::null(),
            num_rules,
            rules: std::ptr::null(),
        },
    });

    owned.meta.col_a = owned.col_a.as_ptr();
    owned.meta.col_b = owned.col_b.as_ptr();
    owned.meta.col_c = owned.col_c.as_ptr();
    owned.meta.col_d = owned.col_d.as_ptr();
    owned.meta.rules = owned.rules.as_ptr();

    let ptr = &mut owned.meta as *mut Dataset;
    let _ = Box::into_raw(owned);
    ptr
}

/// Fast zero-allocation Rust AOT flat-bytecode interpreter over off-heap columnar slices.
#[inline(always)]
unsafe fn eval_rule_inner(
    ds: &Dataset,
    rule_id: usize,
    start_row: usize,
    len: usize,
) -> (i64, f64) {
    let rule = &*ds.rules.add(rule_id);
    let ta = rule.thresh_a;
    let tb = rule.thresh_b;
    let a = slice::from_raw_parts(ds.col_a.add(start_row), len);
    let b = slice::from_raw_parts(ds.col_b.add(start_row), len);
    let c = slice::from_raw_parts(ds.col_c.add(start_row), len);
    let d = slice::from_raw_parts(ds.col_d.add(start_row), len);

    let mut matched: i64 = 0;
    let mut total_sum: f64 = 0.0;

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
    (matched, total_sum)
}

#[no_mangle]
pub unsafe extern "C" fn aot_eval_rule(
    ds_ptr: *const Dataset,
    rule_id: usize,
    start_row: usize,
    len: usize,
    out_sum: *mut f64,
) -> i64 {
    let ds = &*ds_ptr;
    let (matched, sum) = eval_rule_inner(ds, rule_id, start_row, len);
    *out_sum = sum;
    matched
}

/// Pure Rust AOT benchmark driver (zero FFI crossings) to verify FFM overhead vs native Rust loop.
#[no_mangle]
pub unsafe extern "C" fn bench_pure_rust_stream(
    ds_ptr: *const Dataset,
    req_rules: *const i32,
    req_starts: *const i32,
    num_reqs: usize,
    batch_len: usize,
    out_total_matched: *mut i64,
    out_total_sum: *mut f64,
    out_latencies_ns: *mut i64,
) -> i64 {
    let ds = &*ds_ptr;
    let rules = slice::from_raw_parts(req_rules, num_reqs);
    let starts = slice::from_raw_parts(req_starts, num_reqs);
    let lats = slice::from_raw_parts_mut(out_latencies_ns, num_reqs);

    let mut total_matched: i64 = 0;
    let mut total_sum: f64 = 0.0;

    let t0 = Instant::now();
    for i in 0..num_reqs {
        let rt0 = Instant::now();
        let (m, s) = eval_rule_inner(ds, rules[i] as usize, starts[i] as usize, batch_len);
        let dt = rt0.elapsed().as_nanos() as i64;
        *lats.get_unchecked_mut(i) = dt;
        total_matched += m;
        total_sum += s;
    }
    let total_ns = t0.elapsed().as_nanos() as i64;
    *out_total_matched = total_matched;
    *out_total_sum = total_sum;
    total_ns
}
