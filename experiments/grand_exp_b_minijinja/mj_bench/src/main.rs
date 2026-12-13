use minijinja::value::{Enumerator, Object, ObjectRepr, Value};
use minijinja::{context, AutoEscape, Environment, State, UndefinedBehavior};
use serde::Serialize;
use std::fmt::Write as _;
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

// =============================================================================
// ZERO-DEP SHA-256 (FIPS 180-4) FOR EXACT BYTE-FOR-BYTE PARITY
// =============================================================================
struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(Self::K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
        self.h[4] = self.h[4].wrapping_add(e);
        self.h[5] = self.h[5].wrapping_add(f);
        self.h[6] = self.h[6].wrapping_add(g);
        self.h[7] = self.h[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let blk = self.buf;
                self.compress(&blk);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&data[..64]);
            self.compress(&blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len * 8;
        self.update(&[0x80]);
        if self.buf_len > 56 {
            let pad = [0u8; 64];
            self.update(&pad[..64 - self.buf_len]);
        }
        let pad = [0u8; 64];
        self.update(&pad[..56 - self.buf_len]);
        self.update(&bit_len.to_be_bytes());
        let mut out = String::with_capacity(64);
        for word in self.h {
            let _ = write!(&mut out, "{:08x}", word);
        }
        out
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize_hex()
}

// =============================================================================
// STATS & RSS HELPERS
// =============================================================================
struct Stats {
    median: f64,
    mean: f64,
    sd: f64,
    ci95: f64,
    p95: f64,
    p99: f64,
    p999: f64,
    max: f64,
}

fn compute_stats(samples: &[f64]) -> Stats {
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = s.len() as f64;
    let mean = s.iter().sum::<f64>() / n;
    let var = if s.len() > 1 {
        s.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / (n - 1.0)
    } else {
        0.0
    };
    let sd = var.sqrt();
    let ci95 = 1.96 * sd / n.sqrt();
    let pct = |p: f64| -> f64 {
        let idx = ((p / 100.0) * (s.len().saturating_sub(1) as f64)).round() as usize;
        s[idx.min(s.len() - 1)]
    };
    Stats {
        median: pct(50.0),
        mean,
        sd,
        ci95,
        p95: pct(95.0),
        p99: pct(99.0),
        p999: pct(99.9),
        max: *s.last().unwrap_or(&0.0),
    }
}

fn peak_rss_mib() -> f64 {
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                let kb: f64 = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                return kb / 1024.0;
            }
        }
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct ProcessMemoryCounters {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn K32GetProcessMemoryInfo(
                process: *mut std::ffi::c_void,
                ppsmem_counters: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }
        let mut pmc = unsafe { std::mem::zeroed::<ProcessMemoryCounters>() };
        pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        if ok != 0 {
            return (pmc.peak_working_set_size as f64) / (1024.0 * 1024.0);
        }
    }
    0.0
}

#[cfg(feature = "jit")]
fn set_mode(threshold: Option<u64>, sync: Option<bool>) {
    minijinja::set_jit_threshold(threshold);
    minijinja::set_jit_sync(sync);
}

#[cfg(not(feature = "jit"))]
fn set_mode(_threshold: Option<u64>, _sync: Option<bool>) {}

#[cfg(feature = "jit")]
fn get_jit_stats() -> (u64, u64, u64, u64) {
    let s = minijinja::jit_stats();
    (s.compiles, s.evictions, s.bailouts, s.unsupported)
}

#[cfg(not(feature = "jit"))]
fn get_jit_stats() -> (u64, u64, u64, u64) {
    (0, 0, 0, 0)
}

#[cfg(feature = "jit")]
fn reset_jit_stats() {
    minijinja::reset_jit_stats();
}

#[cfg(not(feature = "jit"))]
fn reset_jit_stats() {}

// =============================================================================
// SHARED 50K-ROW HTML TABLE DATA MODEL (SERDE + ZERO-COPY MINIJINJA OBJECT)
// =============================================================================
#[derive(Clone, Debug, Serialize)]
struct Row {
    id: i64,
    name: String,
    region: String,
    active: bool,
    score: i64,
}

fn generate_rows(n: usize) -> Vec<Row> {
    let regions = ["us-east", "eu-west", "ap-south", "us-west", "sa-east"];
    let mut rows = Vec::with_capacity(n);
    for i in 0..n {
        let name = if i % 7 == 0 {
            format!("Alice <O'Brien> & Co #{}", i)
        } else {
            format!("user_account_{:06}", i)
        };
        rows.push(Row {
            id: i as i64,
            name,
            region: regions[i % regions.len()].to_string(),
            active: (i % 3) != 0,
            score: ((i * 37 + 13) % 100) as i64,
        });
    }
    rows
}

#[derive(Debug)]
struct ZeroCopyRow {
    id: i64,
    name: Arc<str>,
    region: &'static str,
    active: bool,
    score: i64,
}

impl Object for ZeroCopyRow {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Map
    }

    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        match key.as_str()? {
            "id" => Some(Value::from(self.id)),
            "name" => Some(Value::from(self.name.as_ref())),
            "region" => Some(Value::from(self.region)),
            "active" => Some(Value::from(self.active)),
            "score" => Some(Value::from(self.score)),
            _ => None,
        }
    }

    fn enumerate(self: &Arc<Self>) -> Enumerator {
        Enumerator::Str(&["id", "name", "region", "active", "score"])
    }
}

#[derive(Debug)]
struct ZeroCopyRowSeq {
    rows: Vec<Value>,
}

impl ZeroCopyRowSeq {
    fn from_rows(rows: &[Row]) -> Value {
        let regions = ["us-east", "eu-west", "ap-south", "us-west", "sa-east"];
        let vals = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                Value::from_object(ZeroCopyRow {
                    id: r.id,
                    name: Arc::from(r.name.as_str()),
                    region: regions[i % regions.len()],
                    active: r.active,
                    score: r.score,
                })
            })
            .collect();
        Value::from_object(ZeroCopyRowSeq { rows: vals })
    }
}

impl Object for ZeroCopyRowSeq {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Seq
    }

    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        self.rows.get(key.as_usize()?).cloned()
    }

    fn enumerate(self: &Arc<Self>) -> Enumerator {
        Enumerator::Seq(self.rows.len())
    }
}

const TABLE_TEMPLATE: &str = "<table><tbody>{% for r in rows %}<tr class=\"{% if r.active %}ok{% else %}off{% endif %}\"><td>{{ r.id }}</td><td>{{ r.name }}</td><td>{{ r.region | upper }}</td><td>{% if r.score >= 80 %}HIGH{% else %}STD{% endif %}</td></tr>{% endfor %}</tbody></table>";

// =============================================================================
// B1: OFFICIAL UPSTREAM MINIJINJA BENCHMARKS (INTERLEAVED 30 PAIRED TRIALS)
// =============================================================================
fn minijinja_root() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("MINIJINJA_DIR") {
        if !p.trim().is_empty() {
            return std::path::PathBuf::from(p);
        }
    }
    let rel = std::path::Path::new("../../../.work/minijinja");
    if rel.exists() {
        return rel.to_path_buf();
    }
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../.work/minijinja")
}

fn run_b1() {
    println!("=== B1: Upstream Official minijinja Benchmarks (30 interleaved paired trials) ===");

    let mj_root = minijinja_root();
    let all_elements_src =
        std::fs::read_to_string(mj_root.join("benchmarks/inputs/all_elements.html"))
            .expect("all_elements.html");
    let footer_src =
        std::fs::read_to_string(mj_root.join("benchmarks/inputs/footer.html"))
            .expect("footer.html");
    let map_items_src =
        std::fs::read_to_string(mj_root.join("benchmarks/inputs/map_items.jinja"))
            .expect("map_items.jinja");
    let tuple_ops_src =
        "{% for i in range(200) %}{% set pair = (i, i + 1) %}{{ pair[0] }}{% endfor %}";

    let build_env = || {
        let mut env = Environment::new();
        env.add_template_owned("footer.html", footer_src.clone())
            .unwrap();
        env.add_template_owned("all_elements.html", all_elements_src.clone())
            .unwrap();
        env.add_template_owned("map_items.jinja", map_items_src.clone())
            .unwrap();
        env.add_template_owned("tuple_ops", tuple_ops_src.to_string())
            .unwrap();
        env.add_filter("asset_url", |_: &State, value: String| Ok(value));
        env.add_function("current_year", |_: &State| Ok(2022));
        env
    };

    let stock_env = build_env();
    let jit_env = build_env();

    let all_ctx = context! {
        DEBUG => false,
        site => context! {
            nav => vec![
                context!{url => "/", is_active => true, title => "Index"},
                context!{url => "/doc", is_active => false, title => "Docs"},
                context!{url => "/help", is_active => false, title => "Help"},
            ]
        },
        items => (0..200).skip(3).collect::<Vec<_>>(),
    };
    let map_ctx = context! {
        employees => Value::from_pairs((0..10000).map(|i| (i, format!("Person{i}")))),
    };

    // Parity check + warmup JIT (T=1 sync for warmup of jit_env)
    set_mode(Some(0), Some(false));
    let s_all = stock_env
        .get_template("all_elements.html")
        .unwrap()
        .render(&all_ctx)
        .unwrap();
    let s_map = stock_env
        .get_template("map_items.jinja")
        .unwrap()
        .render(&map_ctx)
        .unwrap();
    let s_tup = stock_env
        .get_template("tuple_ops")
        .unwrap()
        .render(())
        .unwrap();

    set_mode(Some(1), Some(true));
    let j_all = jit_env
        .get_template("all_elements.html")
        .unwrap()
        .render(&all_ctx)
        .unwrap();
    let j_map = jit_env
        .get_template("map_items.jinja")
        .unwrap()
        .render(&map_ctx)
        .unwrap();
    let j_tup = jit_env
        .get_template("tuple_ops")
        .unwrap()
        .render(())
        .unwrap();

    assert_eq!(sha256_hex(s_all.as_bytes()), sha256_hex(j_all.as_bytes()));
    assert_eq!(sha256_hex(s_map.as_bytes()), sha256_hex(j_map.as_bytes()));
    assert_eq!(sha256_hex(s_tup.as_bytes()), sha256_hex(j_tup.as_bytes()));

    let rounds = 30usize;
    let bench_pair = |name: &str,
                      iters_per_trial: usize,
                      sha: &str,
                      run_stock: &dyn Fn(),
                      run_jit: &dyn Fn()| {
        let mut stock_us = Vec::with_capacity(rounds);
        let mut jit_us = Vec::with_capacity(rounds);
        // Warmup 3 rounds
        for _ in 0..3 {
            set_mode(Some(0), Some(false));
            for _ in 0..iters_per_trial {
                run_stock();
            }
            set_mode(Some(1), Some(true));
            for _ in 0..iters_per_trial {
                run_jit();
            }
        }
        for r in 0..rounds {
            if r % 2 == 0 {
                set_mode(Some(0), Some(false));
                let t0 = Instant::now();
                for _ in 0..iters_per_trial {
                    run_stock();
                }
                stock_us.push(t0.elapsed().as_secs_f64() * 1e6 / iters_per_trial as f64);

                set_mode(Some(1), Some(true));
                let t1 = Instant::now();
                for _ in 0..iters_per_trial {
                    run_jit();
                }
                jit_us.push(t1.elapsed().as_secs_f64() * 1e6 / iters_per_trial as f64);
            } else {
                set_mode(Some(1), Some(true));
                let t1 = Instant::now();
                for _ in 0..iters_per_trial {
                    run_jit();
                }
                jit_us.push(t1.elapsed().as_secs_f64() * 1e6 / iters_per_trial as f64);

                set_mode(Some(0), Some(false));
                let t0 = Instant::now();
                for _ in 0..iters_per_trial {
                    run_stock();
                }
                stock_us.push(t0.elapsed().as_secs_f64() * 1e6 / iters_per_trial as f64);
            }
        }
        let st = compute_stats(&stock_us);
        let jt = compute_stats(&jit_us);
        println!(
            "B1 {:<16} | Stock: med {:8.2} us (mean {:8.2} +/- {:5.2}, sd {:5.2}) | JIT: med {:8.2} us (mean {:8.2} +/- {:5.2}, sd {:5.2}) | Speedup: {:.2}x | SHA256: {}..",
            name,
            st.median,
            st.mean,
            st.ci95,
            st.sd,
            jt.median,
            jt.mean,
            jt.ci95,
            jt.sd,
            st.median / jt.median,
            &sha[..16]
        );
    };

    let st_all_tmpl = stock_env.get_template("all_elements.html").unwrap();
    let jt_all_tmpl = jit_env.get_template("all_elements.html").unwrap();
    bench_pair(
        "render (all_elem)",
        50,
        &sha256_hex(s_all.as_bytes()),
        &|| {
            std::hint::black_box(st_all_tmpl.render(&all_ctx).unwrap());
        },
        &|| {
            std::hint::black_box(jt_all_tmpl.render(&all_ctx).unwrap());
        },
    );

    let st_map_tmpl = stock_env.get_template("map_items.jinja").unwrap();
    let jt_map_tmpl = jit_env.get_template("map_items.jinja").unwrap();
    bench_pair(
        "loop_map_items",
        10,
        &sha256_hex(s_map.as_bytes()),
        &|| {
            st_map_tmpl
                .render_captured_to(map_ctx.clone(), std::io::sink())
                .unwrap();
        },
        &|| {
            jt_map_tmpl
                .render_captured_to(map_ctx.clone(), std::io::sink())
                .unwrap();
        },
    );

    let st_tup_tmpl = stock_env.get_template("tuple_ops").unwrap();
    let jt_tup_tmpl = jit_env.get_template("tuple_ops").unwrap();
    bench_pair(
        "tuple_ops",
        200,
        &sha256_hex(s_tup.as_bytes()),
        &|| {
            st_tup_tmpl.render_captured_to((), std::io::sink()).unwrap();
        },
        &|| {
            jt_tup_tmpl.render_captured_to((), std::io::sink()).unwrap();
        },
    );
}

// =============================================================================
// B2: 50,000-ROW HTML TABLE (SERDE CONTEXT VS ZERO-COPY OBJECT)
// =============================================================================
fn run_b2() {
    println!("\n=== B2: 50,000-Row Dynamic HTML Table (30 interleaved paired trials) ===");
    let rows = generate_rows(50_000);
    let serde_ctx = context!(rows => minijinja::value::Serde(&rows));
    let zc_ctx = context!(rows => ZeroCopyRowSeq::from_rows(&rows));

    let mut stock_env = Environment::new();
    stock_env.set_auto_escape_callback(|_| AutoEscape::Html);
    stock_env.add_template("table.html", TABLE_TEMPLATE).unwrap();

    let mut jit_env = Environment::new();
    jit_env.set_auto_escape_callback(|_| AutoEscape::Html);
    jit_env.add_template("table.html", TABLE_TEMPLATE).unwrap();

    let st_tmpl = stock_env.get_template("table.html").unwrap();
    let jt_tmpl = jit_env.get_template("table.html").unwrap();

    set_mode(Some(0), Some(false));
    let s_serde = st_tmpl.render(&serde_ctx).unwrap();
    let s_zc = st_tmpl.render(&zc_ctx).unwrap();

    set_mode(Some(1), Some(true));
    let t_comp0 = Instant::now();
    let j_serde = jt_tmpl.render(&serde_ctx).unwrap();
    let first_with_compile_ms = t_comp0.elapsed().as_secs_f64() * 1e3;
    let j_zc = jt_tmpl.render(&zc_ctx).unwrap();

    let sha_s = sha256_hex(s_serde.as_bytes());
    let sha_j = sha256_hex(j_serde.as_bytes());
    let sha_sz = sha256_hex(s_zc.as_bytes());
    let sha_jz = sha256_hex(j_zc.as_bytes());
    assert_eq!(sha_s, sha_j, "B2a Serde parity mismatch");
    assert_eq!(sha_s, sha_sz, "B2b Stock ZeroCopy parity mismatch");
    assert_eq!(sha_s, sha_jz, "B2b JIT ZeroCopy parity mismatch");

    let out_mib = s_serde.len() as f64 / (1024.0 * 1024.0);
    println!(
        "Output size: {} bytes ({:.2} MiB) | SHA-256: {} | First JIT render+compile: {:.2} ms",
        s_serde.len(),
        out_mib,
        sha_s,
        first_with_compile_ms
    );

    let rounds = 30usize;
    for (label, ctx) in [("B2a Serde Structs", &serde_ctx), ("B2b ZeroCopy Object", &zc_ctx)] {
        let mut stock_ms = Vec::with_capacity(rounds);
        let mut jit_ms = Vec::with_capacity(rounds);
        // Warmup 2 rounds
        for _ in 0..2 {
            set_mode(Some(0), Some(false));
            std::hint::black_box(st_tmpl.render(ctx).unwrap());
            set_mode(Some(1), Some(true));
            std::hint::black_box(jt_tmpl.render(ctx).unwrap());
        }
        for r in 0..rounds {
            if r % 2 == 0 {
                set_mode(Some(0), Some(false));
                let t0 = Instant::now();
                std::hint::black_box(st_tmpl.render(ctx).unwrap());
                stock_ms.push(t0.elapsed().as_secs_f64() * 1e3);

                set_mode(Some(1), Some(true));
                let t1 = Instant::now();
                std::hint::black_box(jt_tmpl.render(ctx).unwrap());
                jit_ms.push(t1.elapsed().as_secs_f64() * 1e3);
            } else {
                set_mode(Some(1), Some(true));
                let t1 = Instant::now();
                std::hint::black_box(jt_tmpl.render(ctx).unwrap());
                jit_ms.push(t1.elapsed().as_secs_f64() * 1e3);

                set_mode(Some(0), Some(false));
                let t0 = Instant::now();
                std::hint::black_box(st_tmpl.render(ctx).unwrap());
                stock_ms.push(t0.elapsed().as_secs_f64() * 1e3);
            }
        }
        let st = compute_stats(&stock_ms);
        let jt = compute_stats(&jit_ms);
        println!(
            "{:<20} | Stock: med {:6.2} ms (mean {:6.2} +/- {:4.2}, sd {:4.2}, {:6.1} MiB/s) | JIT: med {:6.2} ms (mean {:6.2} +/- {:4.2}, sd {:4.2}, {:6.1} MiB/s) | Speedup: {:.2}x",
            label,
            st.median,
            st.mean,
            st.ci95,
            st.sd,
            out_mib / (st.median / 1e3),
            jt.median,
            jt.mean,
            jt.ci95,
            jt.sd,
            out_mib / (jt.median / 1e3),
            st.median / jt.median
        );
    }
    println!("Peak RSS after B2: {:.1} MiB", peak_rss_mib());
}

// =============================================================================
// B3: MULTI-TENANT ZIPFIAN STREAM (K=1000, M=100,000, ZIPF s=1.25)
// =============================================================================
fn build_zipf_cdf(k: usize, s: f64) -> Vec<f64> {
    let mut weights = Vec::with_capacity(k);
    let mut sum = 0.0;
    for i in 1..=k {
        let w = 1.0 / (i as f64).powf(s);
        sum += w;
        weights.push(sum);
    }
    for w in &mut weights {
        *w /= sum;
    }
    weights
}

fn sample_zipf(cdf: &[f64], rng: &mut u64) -> usize {
    *rng ^= *rng << 13;
    *rng ^= *rng >> 7;
    *rng ^= *rng << 17;
    let u = (*rng as f64) / (u64::MAX as f64);
    match cdf.binary_search_by(|x| x.partial_cmp(&u).unwrap()) {
        Ok(i) | Err(i) => i.min(cdf.len() - 1),
    }
}

fn run_b3_single(mode: &str) {
    let k = 1_000usize;
    let m = 100_000usize;
    let cdf = build_zipf_cdf(k, 1.25);

    // Pre-generate 5 row-count buckets (100, 200, 300, 400, 500 rows) as zero-copy Objects
    let row_buckets: Vec<Value> = [100usize, 200, 300, 400, 500]
        .iter()
        .map(|&n| {
            let r = generate_rows(n);
            context!(rows => ZeroCopyRowSeq::from_rows(&r))
        })
        .collect();

    // Generate K=1,000 distinct tenant templates
    let mut env = Environment::new();
    env.set_auto_escape_callback(|_| AutoEscape::Html);
    let mut names = Vec::with_capacity(k);
    for t in 0..k {
        let name = format!("tenant_{:04}.html", t);
        let src = format!(
            "<div data-tenant=\"t{:04}\"><table>{{% for r in rows %}}<tr class=\"{{% if r.active %}}a{{% else %}}i{{% endif %}}\"><td>{{{{ r.id }}}}</td><td>{{{{ r.name }}}}</td><td>{{{{ r.region | upper }}}}</td><td>{{% if r.score >= {} %}}OK{{% else %}}LO{{% endif %}}</td></tr>{{% endfor %}}</table></div>",
            t,
            50 + (t % 40)
        );
        env.add_template_owned(name.clone(), src).unwrap();
        names.push(name);
    }

    // Pre-generate exact deterministic request stream
    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    let mut stream = Vec::with_capacity(m);
    for _ in 0..m {
        stream.push(sample_zipf(&cdf, &mut rng));
    }

    reset_jit_stats();
    match mode {
        "stock" => set_mode(Some(0), Some(false)),
        "eager" => set_mode(Some(1), Some(true)),
        "tiered" => set_mode(Some(16), Some(false)),
        _ => panic!("unknown b3 mode"),
    }

    let mut latencies_us = Vec::with_capacity(m);
    let mut hasher = Sha256::new();
    let t_total0 = Instant::now();
    for (req_idx, &tid) in stream.iter().enumerate() {
        let tmpl = env.get_template(&names[tid]).unwrap();
        let ctx = &row_buckets[tid % row_buckets.len()];
        let t0 = Instant::now();
        let out = tmpl.render(ctx).unwrap();
        let us = t0.elapsed().as_secs_f64() * 1e6;
        latencies_us.push(us);
        // Hash every 100th response + total length to keep hashing overhead negligible while proving parity
        if req_idx % 100 == 0 {
            hasher.update(out.as_bytes());
        } else {
            hasher.update(&(out.len() as u64).to_le_bytes());
        }
    }
    let total_s = t_total0.elapsed().as_secs_f64();
    let st = compute_stats(&latencies_us);
    let (compiles, evictions, bailouts, unsup) = get_jit_stats();
    let sha = hasher.finalize_hex();
    println!(
        "B3 {:<8} | Total: {:6.2}s | {:8.0} req/s | P50: {:6.1}us | P95: {:6.1}us | P99: {:6.1}us | P99.9: {:7.1}us | Max: {:8.1}us | Compiles: {:4} | Evict: {:4} | Bail: {} | Unsup: {} | PeakRSS: {:5.1} MiB | SHA256: {}",
        mode,
        total_s,
        m as f64 / total_s,
        st.median,
        st.p95,
        st.p99,
        st.p999,
        st.max,
        compiles,
        evictions,
        bailouts,
        unsup,
        peak_rss_mib(),
        &sha[..16]
    );
}

// =============================================================================
// B4: ADVERSARIAL COLD TRAFFIC + MID-STREAM BAILOUT / TYPE SHIFT
// =============================================================================
fn run_b4() {
    println!("\n=== B4a: Adversarial Cold Traffic (K=2,000 unique one-shot templates) ===");
    let k = 2_000usize;
    let rows = generate_rows(50);
    let ctx = context!(rows => ZeroCopyRowSeq::from_rows(&rows));

    let make_env = || {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| AutoEscape::Html);
        for i in 0..k {
            let src = format!(
                "<section id=\"c{}\">{{% for r in rows %}}<span>{{{{ r.name }}}} ({{{{ r.region | upper }}}})</span>{{% endfor %}}</section>",
                i
            );
            env.add_template_owned(format!("cold_{}.html", i), src)
                .unwrap();
        }
        env
    };

    let mut stock_ms = Vec::new();
    let mut tiered_ms = Vec::new();
    let mut last_compiles = 0u64;
    let mut sha_stock = String::new();
    let mut sha_tiered = String::new();

    for round in 0..5 {
        let env_s = make_env();
        let env_t = make_env();

        set_mode(Some(0), Some(false));
        let mut hs = Sha256::new();
        let t0 = Instant::now();
        for i in 0..k {
            let out = env_s
                .get_template(&format!("cold_{}.html", i))
                .unwrap()
                .render(&ctx)
                .unwrap();
            if round == 0 {
                hs.update(out.as_bytes());
            }
        }
        stock_ms.push(t0.elapsed().as_secs_f64() * 1e3);
        if round == 0 {
            sha_stock = hs.finalize_hex();
        }

        reset_jit_stats();
        set_mode(Some(16), Some(false));
        let mut ht = Sha256::new();
        let t1 = Instant::now();
        for i in 0..k {
            let out = env_t
                .get_template(&format!("cold_{}.html", i))
                .unwrap()
                .render(&ctx)
                .unwrap();
            if round == 0 {
                ht.update(out.as_bytes());
            }
        }
        tiered_ms.push(t1.elapsed().as_secs_f64() * 1e3);
        if round == 0 {
            sha_tiered = ht.finalize_hex();
        }
        last_compiles = get_jit_stats().0;
    }
    assert_eq!(sha_stock, sha_tiered, "B4a parity mismatch");
    let st = compute_stats(&stock_ms);
    let tt = compute_stats(&tiered_ms);
    let delta_pct = (tt.median - st.median) / st.median * 100.0;
    println!(
        "B4a Cold K=2000 | Stock med: {:.2} ms | Tiered (T=16) med: {:.2} ms | Delta: {:+.2}% | JIT Compiles: {} | SHA256: {}..",
        st.median,
        tt.median,
        delta_pct,
        last_compiles,
        &sha_stock[..16]
    );

    println!("\n=== B4b: Mid-Stream Type Shift, Unicode, Undefined & Guard Bailout ===");
    let mut env_stock = Environment::new();
    env_stock.set_auto_escape_callback(|_| AutoEscape::Html);
    env_stock.add_template("t.html", TABLE_TEMPLATE).unwrap();

    let mut env_jit = Environment::new();
    env_jit.set_auto_escape_callback(|_| AutoEscape::Html);
    env_jit.add_template("t.html", TABLE_TEMPLATE).unwrap();

    let normal_rows = generate_rows(100);
    let normal_ctx = context!(rows => minijinja::value::Serde(&normal_rows));

    // Warm up JIT for 500 renders on normal serde structs
    set_mode(Some(16), Some(false));
    let jt = env_jit.get_template("t.html").unwrap();
    for _ in 0..500 {
        std::hint::black_box(jt.render(&normal_ctx).unwrap());
    }
    // Wait briefly for async thread if needed
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _ = jt.render(&normal_ctx).unwrap();

    // Case 1: Shift from serde rows -> Custom ZeroCopy Object mid-stream
    let zc_ctx = context!(rows => ZeroCopyRowSeq::from_rows(&normal_rows));
    set_mode(Some(0), Some(false));
    let s1 = env_stock.get_template("t.html").unwrap().render(&zc_ctx).unwrap();
    set_mode(Some(16), Some(false));
    let t0 = Instant::now();
    let j1 = jt.render(&zc_ctx).unwrap();
    let lat1 = t0.elapsed().as_secs_f64() * 1e6;
    assert_eq!(sha256_hex(s1.as_bytes()), sha256_hex(j1.as_bytes()));
    println!("B4b-1 Serde->CustomObject | Parity: OK (SHA256 {}..) | Latency: {:.1} us", &sha256_hex(s1.as_bytes())[..16], lat1);

    // Case 2: Shift to Non-ASCII Unicode + HTML XSS payload (tests upper() non-ASCII fallback & escaping)
    let uni_rows = vec![
        Row {
            id: 1,
            name: "José Müller <script>alert('xss')</script>".into(),
            region: "straße-üöäß-東京".into(),
            active: true,
            score: 99,
        },
        Row {
            id: 2,
            name: "Ωmega & \"Quotes\" / Slash".into(),
            region: "istanbul-i̇".into(),
            active: false,
            score: 10,
        },
    ];
    let uni_ctx = context!(rows => minijinja::value::Serde(&uni_rows));
    set_mode(Some(0), Some(false));
    let s2 = env_stock.get_template("t.html").unwrap().render(&uni_ctx).unwrap();
    set_mode(Some(16), Some(false));
    let t0 = Instant::now();
    let j2 = jt.render(&uni_ctx).unwrap();
    let lat2 = t0.elapsed().as_secs_f64() * 1e6;
    assert_eq!(sha256_hex(s2.as_bytes()), sha256_hex(j2.as_bytes()));
    println!("B4b-2 Non-ASCII Unicode   | Parity: OK (SHA256 {}..) | Latency: {:.1} us", &sha256_hex(s2.as_bytes())[..16], lat2);

    // Case 3: Missing key (Undefined) under Lenient AND Strict
    let missing_ctx = context!(rows => vec![context!(id => 1, active => true)]);
    set_mode(Some(0), Some(false));
    let s3_len = env_stock.get_template("t.html").unwrap().render(&missing_ctx).unwrap();
    set_mode(Some(16), Some(false));
    let t0 = Instant::now();
    let j3_len = jt.render(&missing_ctx).unwrap();
    let lat3 = t0.elapsed().as_secs_f64() * 1e6;
    assert_eq!(sha256_hex(s3_len.as_bytes()), sha256_hex(j3_len.as_bytes()));
    println!("B4b-3 MissingKey Lenient  | Parity: OK (SHA256 {}..) | Latency: {:.1} us", &sha256_hex(s3_len.as_bytes())[..16], lat3);

    // Strict undefined check on a separate env
    let mut env_strict = Environment::new();
    env_strict.set_undefined_behavior(UndefinedBehavior::Strict);
    env_strict.add_template("t.html", TABLE_TEMPLATE).unwrap();
    set_mode(Some(0), Some(false));
    let err_s = env_strict.get_template("t.html").unwrap().render(&missing_ctx).unwrap_err();
    set_mode(Some(1), Some(true));
    let t0 = Instant::now();
    let err_j = env_strict.get_template("t.html").unwrap().render(&missing_ctx).unwrap_err();
    let lat3s = t0.elapsed().as_secs_f64() * 1e6;
    assert_eq!(err_s.kind(), err_j.kind());
    assert_eq!(err_s.to_string(), err_j.to_string());
    println!("B4b-4 MissingKey Strict   | Exact Error Match ({:?}) | Latency: {:.1} us", err_j.kind(), lat3s);

    // Case 4: Custom overridden `upper` filter guard bailout
    let mut env_custom = Environment::new();
    env_custom.set_auto_escape_callback(|_| AutoEscape::Html);
    env_custom.add_filter("upper", |s: String| format!("CUSTOM_{}", s.to_uppercase()));
    env_custom.add_template("t.html", TABLE_TEMPLATE).unwrap();
    set_mode(Some(0), Some(false));
    let s4 = env_custom.get_template("t.html").unwrap().render(&normal_ctx).unwrap();
    set_mode(Some(1), Some(true));
    let t0 = Instant::now();
    let j4 = env_custom.get_template("t.html").unwrap().render(&normal_ctx).unwrap();
    let lat4 = t0.elapsed().as_secs_f64() * 1e6;
    assert_eq!(sha256_hex(s4.as_bytes()), sha256_hex(j4.as_bytes()));
    println!("B4b-5 CustomFilter Guard  | Parity: OK (SHA256 {}..) | Latency: {:.1} us", &sha256_hex(s4.as_bytes())[..16], lat4);
}

// =============================================================================
// B5: 2D COMPILATION-CLIFF SWEEP (N x R)
// =============================================================================
fn run_b5() {
    println!("\n=== B5: Real 2D Compilation-Cliff Sweep (Interleaved Median of 7 Trials/Cell, 5 for N=50k R>=50) ===");
    let ns = [10usize, 50, 100, 500, 1_000, 5_000, 10_000, 50_000];
    let rs = [1usize, 2, 5, 10, 25, 50, 100];

    // Warm up allocator + thread pool once before sweeping
    {
        let warm_rows = generate_rows(100);
        let warm_ctx = context!(rows => ZeroCopyRowSeq::from_rows(&warm_rows));
        let mut env_w = Environment::new();
        env_w.set_auto_escape_callback(|_| AutoEscape::Html);
        env_w.add_template("w.html", TABLE_TEMPLATE).unwrap();
        set_mode(Some(0), Some(false));
        for _ in 0..5 {
            std::hint::black_box(env_w.get_template("w.html").unwrap().render(&warm_ctx).unwrap());
        }
    }

    print!("{:<8}", "N \\ R");
    for &r in &rs {
        print!(" | {:^24}", format!("R={}", r));
    }
    println!();
    println!("{}", "-".repeat(8 + rs.len() * 27));

    for &n in &ns {
        let rows = generate_rows(n);
        let ctx = context!(rows => ZeroCopyRowSeq::from_rows(&rows));
        print!("{:<8}", n);
        for &r in &rs {
            let trials = if n >= 50_000 && r >= 50 { 5usize } else { 7usize };
            let mut s_samples = Vec::with_capacity(trials);
            let mut t_samples = Vec::with_capacity(trials);
            let mut e_samples = Vec::with_capacity(trials);

            for trial in 0..trials {
                // Rotate contender execution order every trial to cancel cloud vCPU / turbo drift
                let order = match trial % 3 {
                    0 => [0u8, 1, 2],
                    1 => [1, 2, 0],
                    _ => [2, 0, 1],
                };
                for &which in &order {
                    // Fresh Environment + cold JitSlot every single trial so compile starts cold!
                    let mut env = Environment::new();
                    env.set_auto_escape_callback(|_| AutoEscape::Html);
                    env.add_template("t.html", TABLE_TEMPLATE).unwrap();
                    let tmpl = env.get_template("t.html").unwrap();
                    match which {
                        0 => {
                            set_mode(Some(0), Some(false));
                            let t0 = Instant::now();
                            for _ in 0..r {
                                std::hint::black_box(tmpl.render(&ctx).unwrap());
                            }
                            s_samples.push(t0.elapsed().as_secs_f64() * 1e3);
                        }
                        1 => {
                            set_mode(Some(16), Some(false));
                            let t1 = Instant::now();
                            for _ in 0..r {
                                std::hint::black_box(tmpl.render(&ctx).unwrap());
                            }
                            t_samples.push(t1.elapsed().as_secs_f64() * 1e3);
                        }
                        _ => {
                            set_mode(Some(1), Some(true));
                            let t2 = Instant::now();
                            for _ in 0..r {
                                std::hint::black_box(tmpl.render(&ctx).unwrap());
                            }
                            e_samples.push(t2.elapsed().as_secs_f64() * 1e3);
                        }
                    }
                }
            }

            let ms_s = compute_stats(&s_samples).median;
            let ms_t = compute_stats(&t_samples).median;
            let ms_e = compute_stats(&e_samples).median;

            print!(
                " | {:6.2}/{:6.2} ({:.2}x/{:.2}x)",
                ms_s,
                ms_t,
                ms_s / ms_t,
                ms_s / ms_e
            );
        }
        println!();
        let _ = std::io::stdout().flush();
    }
    println!("(Cell format: Stock_med_ms / TieredT16_med_ms (Tiered_speedup / EagerT1_speedup))");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--b3" {
        run_b3_single(&args[2]);
        return;
    }
    if args.len() >= 2 && args[1] == "--only-b5" {
        run_b5();
        return;
    }
    run_b1();
    run_b2();
    run_b4();
}
