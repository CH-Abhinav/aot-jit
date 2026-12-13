use std::ffi::{c_char, CStr};
use std::fmt::Write as FmtWrite;
use std::mem;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use cranelift_codegen::ir::{types, AbiParam, InstBuilder};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};
use rusqlite::{params, Connection, OpenFlags};

pub const NUM_OPS: usize = 200;
pub const DASH_ROWS: usize = 200;

#[derive(Clone, Copy)]
pub struct PricingRule {
    pub consts: [f64; NUM_OPS],
    pub ops: [u32; NUM_OPS],
}

pub fn make_pricing_rule() -> PricingRule {
    let mut consts = [0.0f64; NUM_OPS];
    let mut ops = [0u32; NUM_OPS];
    let mut s: u64 = 0x5555AAAA12349876;
    for k in 0..NUM_OPS {
        s = s.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        let r = z ^ (z >> 31);
        consts[k] = 0.98 + ((r >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))) * 0.04;
        let op = (r % 3) as u32;
        let use_const = if op == 2 { 1u32 } else { (r & 1) as u32 };
        let dst = (k & 3) as u32;
        let src1 = ((r >> 3) & 3) as u32;
        let src2 = ((r >> 5) & 3) as u32;
        ops[k] = op | (dst << 2) | (src1 << 4) | (src2 << 6) | ((k as u32) << 8) | (use_const << 16);
    }
    PricingRule { consts, ops }
}

#[inline(always)]
pub fn eval_aot_one(rule: &PricingRule, price: f64, stock: f64, rating: f64) -> f64 {
    let mut regs = [price, stock, rating, 1.0f64];
    for k in 0..NUM_OPS {
        let ins = rule.ops[k];
        let op = ins & 3;
        let dst = ((ins >> 2) & 3) as usize;
        let src1 = ((ins >> 4) & 3) as usize;
        let lhs = regs[src1];
        let rhs = if (ins & (1 << 16)) != 0 {
            rule.consts[k]
        } else {
            let src2 = ((ins >> 6) & 3) as usize;
            regs[src2]
        };
        regs[dst] = match op {
            0 => lhs + rhs,
            1 => lhs - rhs,
            _ => lhs * rhs,
        };
    }
    regs[0] + regs[1] * 0.01 + regs[2] * 0.1 + regs[3] * 0.05
}

pub type CraneliftPriceFn = unsafe extern "C" fn(f64, f64, f64) -> f64;

pub fn compile_cranelift_pricer(rule: &PricingRule) -> (JITModule, CraneliftPriceFn) {
    let mut fb = settings::builder();
    fb.set("opt_level", "speed").unwrap();
    let isa = cranelift_native::builder()
        .unwrap()
        .finish(settings::Flags::new(fb))
        .unwrap();
    let mut module = JITModule::new(JITBuilder::with_isa(
        isa,
        cranelift_module::default_libcall_names(),
    ));
    let mut ctx = module.make_context();
    let mut fbc = FunctionBuilderContext::new();

    ctx.func.signature.params.push(AbiParam::new(types::F64));
    ctx.func.signature.params.push(AbiParam::new(types::F64));
    ctx.func.signature.params.push(AbiParam::new(types::F64));
    ctx.func.signature.returns.push(AbiParam::new(types::F64));

    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fbc);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let r0 = b.block_params(entry)[0];
        let r1 = b.block_params(entry)[1];
        let r2 = b.block_params(entry)[2];
        let r3 = b.ins().f64const(1.0);
        let mut regs = [r0, r1, r2, r3];

        for k in 0..NUM_OPS {
            let ins = rule.ops[k];
            let op = ins & 3;
            let dst = ((ins >> 2) & 3) as usize;
            let src1 = ((ins >> 4) & 3) as usize;
            let lhs = regs[src1];
            let rhs = if (ins & (1 << 16)) != 0 {
                b.ins().f64const(rule.consts[k])
            } else {
                let src2 = ((ins >> 6) & 3) as usize;
                regs[src2]
            };
            regs[dst] = match op {
                0 => b.ins().fadd(lhs, rhs),
                1 => b.ins().fsub(lhs, rhs),
                _ => b.ins().fmul(lhs, rhs),
            };
        }

        let c001 = b.ins().f64const(0.01);
        let c010 = b.ins().f64const(0.1);
        let c005 = b.ins().f64const(0.05);
        let m1 = b.ins().fmul(regs[1], c001);
        let a1 = b.ins().fadd(regs[0], m1);
        let m2 = b.ins().fmul(regs[2], c010);
        let a2 = b.ins().fadd(a1, m2);
        let m3 = b.ins().fmul(regs[3], c005);
        let res = b.ins().fadd(a2, m3);
        b.ins().return_(&[res]);
        b.finalize();
    }

    let id = module
        .declare_function("cl_price200_one", Linkage::Local, &ctx.func.signature)
        .unwrap();
    module.define_function(id, &mut ctx).unwrap();
    module.finalize_definitions().unwrap();
    let ptr = module.get_finalized_function(id);
    let f: CraneliftPriceFn = unsafe { mem::transmute(ptr) };
    (module, f)
}

pub struct ProductRow {
    pub id: i64,
    pub price: f64,
    pub stock: i32,
    pub rating: f64,
}

pub struct CoreState {
    readers: Vec<Mutex<Connection>>,
    rr: AtomicUsize,
    writer: Mutex<Connection>,
    pub rule: PricingRule,
    _cl_mod: Mutex<JITModule>,
    pub cl_fn: CraneliftPriceFn,
}

unsafe impl Send for CoreState {}
unsafe impl Sync for CoreState {}

impl CoreState {
    pub fn open(db_path: &str) -> Result<Self, rusqlite::Error> {
        let open_conn = |ro: bool| -> Result<Connection, rusqlite::Error> {
            let flags = if ro {
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
            } else {
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
            };
            let conn = Connection::open_with_flags(db_path, flags)?;
            conn.execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA synchronous=NORMAL;
                 PRAGMA busy_timeout=5000;
                 PRAGMA temp_store=MEMORY;
                 PRAGMA mmap_size=268435456;",
            )?;
            if ro {
                conn.execute_batch("PRAGMA query_only=ON;")?;
            }
            Ok(conn)
        };

        let mut readers = Vec::with_capacity(4);
        for _ in 0..4 {
            readers.push(Mutex::new(open_conn(true)?));
        }
        let writer = Mutex::new(open_conn(false)?);
        let rule = make_pricing_rule();
        let (cl_mod, cl_fn) = compile_cranelift_pricer(&rule);

        Ok(Self {
            readers,
            rr: AtomicUsize::new(0),
            writer,
            rule,
            _cl_mod: Mutex::new(cl_mod),
            cl_fn,
        })
    }

    pub fn query_cat(&self, dash_id: i32) -> Vec<ProductRow> {
        let c1 = ((dash_id - 1) % 196) + 1;
        let c2 = c1 + 3;
        let idx = self.rr.fetch_add(1, Ordering::Relaxed) & 3;
        let conn = self.readers[idx].lock().unwrap();
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, price, stock, rating FROM products WHERE category_id >= ?1 AND category_id <= ?2 ORDER BY id LIMIT 200",
            )
            .unwrap();
        let rows = stmt
            .query_map(params![c1, c2], |r| {
                Ok(ProductRow {
                    id: r.get(0)?,
                    price: r.get(1)?,
                    stock: r.get(2)?,
                    rating: r.get(3)?,
                })
            })
            .unwrap();
        let mut out = Vec::with_capacity(DASH_ROWS);
        for row in rows {
            if let Ok(p) = row {
                out.push(p);
            }
        }
        out
    }

    pub fn buy_item(&self, item_id: i32) -> Result<(), rusqlite::Error> {
        let conn = self.writer.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "UPDATE products SET stock = stock - 1, views = views + 1 WHERE id = ?1",
        )?;
        stmt.execute(params![item_id])?;
        Ok(())
    }

    pub fn render_cat_html(&self, dash_id: i32, use_cranelift: bool) -> String {
        let rows = self.query_cat(dash_id);
        let mut html = String::with_capacity(16384);
        let _ = write!(html, "<!doctype html><html><body><h1>Dashboard {}</h1><ul>", dash_id);
        for r in &rows {
            let fp = if use_cranelift {
                unsafe { (self.cl_fn)(r.price, r.stock as f64, r.rating) }
            } else {
                eval_aot_one(&self.rule, r.price, r.stock as f64, r.rating)
            };
            let cents = (fp * 100.0).round() as i64;
            let _ = write!(
                html,
                "<li data-id=\"{}\">Item #{} | ${}.{:02} | stock={}</li>",
                r.id,
                r.id,
                cents / 100,
                (cents % 100).abs(),
                r.stock
            );
        }
        html.push_str("</ul></body></html>");
        html
    }
}

static GLOBAL_CORE: OnceLock<CoreState> = OnceLock::new();

#[no_mangle]
pub unsafe extern "C" fn core_init(db_path: *const c_char) -> i32 {
    let default_db = std::env::temp_dir().join("store_bench.db").to_string_lossy().into_owned();
    let path = CStr::from_ptr(db_path).to_str().unwrap_or(&default_db);
    if GLOBAL_CORE.get().is_some() {
        return 0;
    }
    match CoreState::open(path) {
        Ok(state) => {
            let _ = GLOBAL_CORE.set(state);
            0
        }
        Err(_) => -1,
    }
}

#[no_mangle]
pub unsafe extern "C" fn core_get_cat_rows(
    dash_id: i32,
    out_ids: *mut i64,
    out_prices: *mut f64,
    out_stocks: *mut i32,
    out_ratings: *mut f64,
) -> i32 {
    let core = GLOBAL_CORE.get().expect("core_init not called");
    let rows = core.query_cat(dash_id);
    let n = rows.len().min(DASH_ROWS);
    for i in 0..n {
        *out_ids.add(i) = rows[i].id;
        *out_prices.add(i) = rows[i].price;
        *out_stocks.add(i) = rows[i].stock;
        *out_ratings.add(i) = rows[i].rating;
    }
    n as i32
}

#[no_mangle]
pub unsafe extern "C" fn core_render_cat_aot(dash_id: i32, out_buf: *mut u8, cap: usize) -> i32 {
    let core = GLOBAL_CORE.get().expect("core_init not called");
    let html = core.render_cat_html(dash_id, false);
    let bytes = html.as_bytes();
    let n = bytes.len().min(cap);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, n);
    n as i32
}

#[no_mangle]
pub unsafe extern "C" fn core_render_cat_cranelift(dash_id: i32, out_buf: *mut u8, cap: usize) -> i32 {
    let core = GLOBAL_CORE.get().expect("core_init not called");
    let html = core.render_cat_html(dash_id, true);
    let bytes = html.as_bytes();
    let n = bytes.len().min(cap);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, n);
    n as i32
}

#[no_mangle]
pub unsafe extern "C" fn core_buy_item(item_id: i32) -> i32 {
    let core = GLOBAL_CORE.get().expect("core_init not called");
    match core.buy_item(item_id) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}
