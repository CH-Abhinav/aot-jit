mod cranelift_backend;
mod ir;
mod jit_exec;
mod jvm_backend;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::datasource::MemTable;
use datafusion::execution::session_state::SessionStateBuilder;
use datafusion::prelude::*;
use serde::{Deserialize, Serialize};

use crate::jit_exec::{JitBackendKind, KernelCache, WholeStageJitRule};

fn resolve_java_classpath() -> String {
    if let Ok(cp) = std::env::var("GRAND_EXP_A_JAVA_CP") {
        if !cp.trim().is_empty() {
            return cp;
        }
    }
    let rel = PathBuf::from("java");
    if rel.join("WholeStageJitCompiler.class").exists() {
        return rel.to_string_lossy().into_owned();
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("java")
        .to_string_lossy()
        .into_owned()
}

fn tpch_data_path(filename: &str) -> String {
    let base = std::env::var_os("TPCH_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tpch_sf1"));
    base.join(filename).to_string_lossy().into_owned()
}

const SQL_Q1: &str = "SELECT l_returnflag, l_linestatus, \
    SUM(l_quantity) AS sum_qty, \
    SUM(l_extendedprice) AS sum_base_price, \
    SUM(l_extendedprice * (1.0 - l_discount)) AS sum_disc_price, \
    SUM(l_extendedprice * (1.0 - l_discount) * (1.0 + l_tax)) AS sum_charge, \
    AVG(l_quantity) AS avg_qty, \
    AVG(l_extendedprice) AS avg_price, \
    AVG(l_discount) AS avg_disc, \
    COUNT(*) AS count_order \
    FROM lineitem \
    WHERE l_shipdate <= DATE '1998-09-02' \
    GROUP BY l_returnflag, l_linestatus \
    ORDER BY l_returnflag, l_linestatus";

const SQL_Q6: &str = "SELECT SUM(l_extendedprice * l_discount) AS revenue \
    FROM lineitem \
    WHERE l_shipdate >= DATE '1994-01-01' \
      AND l_shipdate < DATE '1995-01-01' \
      AND l_discount >= 0.05 \
      AND l_discount <= 0.07 \
      AND l_quantity < 24.0";

const SQL_Q12: &str = "SELECT l_shipmode, \
    SUM(CASE WHEN o_orderpriority = '1-URGENT' OR o_orderpriority = '2-HIGH' THEN 1 ELSE 0 END) AS high_line_count, \
    SUM(CASE WHEN o_orderpriority <> '1-URGENT' AND o_orderpriority <> '2-HIGH' THEN 1 ELSE 0 END) AS low_line_count \
    FROM orders JOIN lineitem ON o_orderkey = l_orderkey \
    WHERE l_shipmode IN ('MAIL', 'SHIP') \
      AND l_commitdate < l_receiptdate \
      AND l_shipdate < l_commitdate \
      AND l_receiptdate >= DATE '1994-01-01' \
      AND l_receiptdate < DATE '1995-01-01' \
    GROUP BY l_shipmode \
    ORDER BY l_shipmode";

const SQL_Q_ADHOC: &str = "SELECT l_returnflag, l_shipmode, \
    SUM((l_extendedprice * (1.0 - l_discount) * (1.0 + l_tax) - l_quantity * 12.5) * (1.0 + l_discount * 0.25) + l_quantity * l_tax * 3.0) AS complex_metric, \
    AVG(l_extendedprice * (1.0 - l_discount * 0.5) + l_quantity) AS avg_adj, \
    COUNT(*) AS cnt \
    FROM lineitem \
    WHERE l_shipdate >= DATE '1993-01-01' \
      AND l_shipdate < DATE '1997-01-01' \
      AND l_quantity >= 10.0 \
      AND l_quantity <= 40.0 \
      AND l_discount > 0.02 \
    GROUP BY l_returnflag, l_shipmode \
    ORDER BY l_returnflag, l_shipmode";

fn query_sql(name: &str) -> &'static str {
    match name {
        "Q1" => SQL_Q1,
        "Q6" => SQL_Q6,
        "Q12" => SQL_Q12,
        "Q_ADHOC" => SQL_Q_ADHOC,
        _ => panic!("Unknown query: {}", name),
    }
}

fn read_vm_hwm_mb() -> f64 {
    #[cfg(target_os = "linux")]
    if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
        for line in s.lines() {
            if line.starts_with("VmHWM:") {
                let kb: f64 = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|v| v.parse().ok())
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

fn make_context(
    engine: &str,
    threads: usize,
    cache: Arc<Mutex<KernelCache>>,
    capture_disasm: bool,
) -> SessionContext {
    let cfg = SessionConfig::new().with_target_partitions(threads);
    match engine {
        "stock_df" => SessionContext::new_with_config(cfg),
        "df_cranelift" => {
            let rule = Arc::new(WholeStageJitRule::new(
                JitBackendKind::Cranelift,
                resolve_java_classpath(),
                cache,
                capture_disasm,
            ));
            let state = SessionStateBuilder::new()
                .with_config(cfg)
                .with_default_features()
                .with_physical_optimizer_rule(rule)
                .build();
            SessionContext::new_with_state(state)
        }
        "df_java25_c2" => {
            let rule = Arc::new(WholeStageJitRule::new(
                JitBackendKind::Java25C2,
                resolve_java_classpath(),
                cache,
                false,
            ));
            let state = SessionStateBuilder::new()
                .with_config(cfg)
                .with_default_features()
                .with_physical_optimizer_rule(rule)
                .build();
            SessionContext::new_with_state(state)
        }
        _ => panic!("Unknown engine: {}", engine),
    }
}

async fn load_mem_table(
    parquet_path: &str,
    threads: usize,
) -> datafusion::error::Result<Arc<MemTable>> {
    let loader_ctx = SessionContext::new_with_config(SessionConfig::new().with_target_partitions(threads));
    let df = loader_ctx
        .read_parquet(parquet_path, ParquetReadOptions::default())
        .await?;
    let schema = Arc::new(df.schema().as_arrow().clone());
    let all_batches = df.collect().await?;

    // Distribute batches evenly across `threads` partitions
    let mut parts: Vec<Vec<RecordBatch>> = vec![Vec::new(); threads];
    for (i, b) in all_batches.into_iter().enumerate() {
        if b.num_rows() > 0 {
            parts[i % threads].push(b);
        }
    }
    Ok(Arc::new(MemTable::try_new(schema, parts)?))
}

fn batches_to_json(batches: &[RecordBatch]) -> Vec<Vec<serde_json::Value>> {
    let mut rows = Vec::new();
    for b in batches {
        for r in 0..b.num_rows() {
            let mut row = Vec::with_capacity(b.num_columns());
            for c in 0..b.num_columns() {
                let col = b.column(c);
                if col.is_null(r) {
                    row.push(serde_json::Value::Null);
                    continue;
                }
                let val = match col.data_type() {
                    DataType::Float64 => {
                        let v = col.as_any().downcast_ref::<Float64Array>().unwrap().value(r);
                        serde_json::json!(v)
                    }
                    DataType::Int64 => {
                        let v = col.as_any().downcast_ref::<Int64Array>().unwrap().value(r);
                        serde_json::json!(v)
                    }
                    DataType::Int32 => {
                        let v = col.as_any().downcast_ref::<Int32Array>().unwrap().value(r);
                        serde_json::json!(v)
                    }
                    DataType::UInt64 => {
                        let v = col.as_any().downcast_ref::<UInt64Array>().unwrap().value(r);
                        serde_json::json!(v)
                    }
                    DataType::Utf8View => {
                        let v = col.as_any().downcast_ref::<StringViewArray>().unwrap().value(r);
                        serde_json::json!(v)
                    }
                    DataType::Utf8 => {
                        let v = col.as_any().downcast_ref::<StringArray>().unwrap().value(r);
                        serde_json::json!(v)
                    }
                    _ => serde_json::json!(format!("{:?}", col.data_type())),
                };
                row.push(val);
            }
            rows.push(row);
        }
    }
    rows
}

#[derive(Deserialize)]
struct WorkerReq {
    #[serde(default)]
    engine: String,
    query: String,
    #[serde(default)]
    clear_cache: bool,
    #[serde(default)]
    return_rows: bool,
}

#[derive(Serialize)]
struct WorkerResp {
    wall_ms: f64,
    compile_us: f64,
    cache_hit: bool,
    peak_rss_mb: f64,
    num_rows: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows: Option<Vec<Vec<serde_json::Value>>>,
}

async fn run_verify() -> datafusion::error::Result<()> {
    let threads = 2usize;
    let li_path = tpch_data_path("lineitem.parquet");
    let ord_path = tpch_data_path("orders.parquet");
    let li_nulls_path = tpch_data_path("lineitem_nulls.parquet");
    let li_mem = load_mem_table(&li_path, threads).await?;
    let ord_mem = load_mem_table(&ord_path, threads).await?;
    let li_nulls_mem = load_mem_table(&li_nulls_path, threads).await?;

    let cache_cl = Arc::new(Mutex::new(KernelCache::new()));
    let cache_jv = Arc::new(Mutex::new(KernelCache::new()));

    let ctx_stock = make_context("stock_df", threads, Arc::new(Mutex::new(KernelCache::new())), false);
    let ctx_cl = make_context("df_cranelift", threads, cache_cl.clone(), true);
    let ctx_jv = make_context("df_java25_c2", threads, cache_jv.clone(), false);

    for ctx in [&ctx_stock, &ctx_cl, &ctx_jv] {
        ctx.register_table("lineitem", li_mem.clone())?;
        ctx.register_table("orders", ord_mem.clone())?;
        ctx.register_table("lineitem_nulls", li_nulls_mem.clone())?;
    }

    // 1. EXPLAIN plans before & after WholeStageJitRule
    println!("=== EXPLAIN PLANS BEFORE & AFTER WholeStageJitRule ===");
    for q in ["Q1", "Q6", "Q12", "Q_ADHOC"] {
        let sql = query_sql(q);
        let p_before = ctx_stock.sql(sql).await?.create_physical_plan().await?;
        let p_after = ctx_cl.sql(sql).await?.create_physical_plan().await?;
        println!("\n--- {} BEFORE (Stock DataFusion) ---", q);
        println!("{}", datafusion::physical_plan::displayable(p_before.as_ref()).indent(true));
        println!("--- {} AFTER (DataFusion + WholeStageJitRule) ---", q);
        println!("{}", datafusion::physical_plan::displayable(p_after.as_ref()).indent(true));
    }

    // Print Cranelift ISA & vcode sample from Q1/Q6
    {
        let g = cache_cl.lock().unwrap();
        println!("\n=== CRANELIFT ISA & VCODE DISASSEMBLY SAMPLE ===");
        println!("ISA: {}", g.metrics.last_isa_desc);
        let lines: Vec<&str> = g.metrics.last_disasm.lines().take(55).collect();
        println!("{}", lines.join("\n"));
    }

    // 2. Boot JVM and log boot time
    let java_cp = resolve_java_classpath();
    let rt = jvm_backend::get_or_boot_jvm(&java_cp).expect("JVM boot failed");
    println!("\n=== EMBEDDED JAVA 25 JVM BOOT ===");
    println!("JVM boot_ms: {:.3} ms", rt.boot_ms);

    // 3. Parity checks across Q1, Q6, Q12, Q_ADHOC, and 5%-NULL Q1_NULLS & Q6_NULLS
    let null_q1 = SQL_Q1.replace("FROM lineitem", "FROM lineitem_nulls");
    let null_q6 = SQL_Q6.replace("FROM lineitem", "FROM lineitem_nulls");

    let tests: Vec<(&str, &str)> = vec![
        ("Q1", SQL_Q1),
        ("Q6", SQL_Q6),
        ("Q12", SQL_Q12),
        ("Q_ADHOC", SQL_Q_ADHOC),
        ("Q1_NULLS_5PCT", null_q1.as_str()),
        ("Q6_NULLS_5PCT", null_q6.as_str()),
    ];

    println!("\n=== EXACT PARITY CHECK (Stock DF vs DF+Cranelift vs DF+Java25C2) ===");
    let mut all_ok = true;
    for (name, sql) in tests {
        let r_stock = batches_to_json(&ctx_stock.sql(sql).await?.collect().await?);
        let r_cl = batches_to_json(&ctx_cl.sql(sql).await?.collect().await?);
        let r_jv = batches_to_json(&ctx_jv.sql(sql).await?.collect().await?);

        let diff_cl = max_parity_diff(&r_stock, &r_cl);
        let diff_jv = max_parity_diff(&r_stock, &r_jv);
        let ok_cl = diff_cl.map(|d| d <= 1e-6).unwrap_or(false);
        let ok_jv = diff_jv.map(|d| d <= 1e-6).unwrap_or(false);
        if !ok_cl || !ok_jv {
            all_ok = false;
        }
        println!(
            "{}: rows={} | Cranelift max_rel_diff={:?} ({}) | Java25C2 max_rel_diff={:?} ({})",
            name,
            r_stock.len(),
            diff_cl,
            if ok_cl { "PASS" } else { "FAIL" },
            diff_jv,
            if ok_jv { "PASS" } else { "FAIL" }
        );
        if name == "Q1" || name == "Q6" || name == "Q12" || name == "Q6_NULLS_5PCT" {
            println!("  Stock DF rows: {}", serde_json::to_string(&r_stock).unwrap());
        }
    }
    if !all_ok {
        eprintln!("PARITY FAILURE DETECTED!");
        std::process::exit(2);
    }
    println!("\nALL PARITY CHECKS PASSED (including 5%-NULL Arrow validity bitmap control)!");
    Ok(())
}

fn max_parity_diff(a: &[Vec<serde_json::Value>], b: &[Vec<serde_json::Value>]) -> Option<f64> {
    if a.len() != b.len() {
        return None;
    }
    let mut max_d = 0.0f64;
    for (ra, rb) in a.iter().zip(b.iter()) {
        if ra.len() != rb.len() {
            return None;
        }
        for (va, vb) in ra.iter().zip(rb.iter()) {
            match (va, vb) {
                (serde_json::Value::Null, serde_json::Value::Null) => {}
                (serde_json::Value::String(sa), serde_json::Value::String(sb)) => {
                    if sa != sb { return None; }
                }
                (serde_json::Value::Number(na), serde_json::Value::Number(nb)) => {
                    if let (Some(ia), Some(ib)) = (na.as_i64(), nb.as_i64()) {
                        if ia != ib { return None; }
                    } else if let (Some(fa), Some(fb)) = (na.as_f64(), nb.as_f64()) {
                        let abs_d = (fa - fb).abs();
                        let rel_d = abs_d / fa.abs().max(1.0);
                        if rel_d > max_d { max_d = rel_d; }
                    } else {
                        return None;
                    }
                }
                _ => return None,
            }
        }
    }
    Some(max_d)
}

async fn run_worker(_engine: &str, threads: usize, mode: &str) -> datafusion::error::Result<()> {
    let cache_stock = Arc::new(Mutex::new(KernelCache::new()));
    let cache_cl = Arc::new(Mutex::new(KernelCache::new()));
    let cache_jv = Arc::new(Mutex::new(KernelCache::new()));

    let ctx_stock = make_context("stock_df", threads, cache_stock.clone(), false);
    let ctx_cl = make_context("df_cranelift", threads, cache_cl.clone(), false);
    let ctx_jv = make_context("df_java25_c2", threads, cache_jv.clone(), false);

    let li_path = tpch_data_path("lineitem.parquet");
    let ord_path = tpch_data_path("orders.parquet");
    if mode == "mem" {
        let li_mem = load_mem_table(&li_path, threads).await?;
        let ord_mem = load_mem_table(&ord_path, threads).await?;
        for ctx in [&ctx_stock, &ctx_cl, &ctx_jv] {
            ctx.register_table("lineitem", li_mem.clone())?;
            ctx.register_table("orders", ord_mem.clone())?;
        }
    } else {
        for ctx in [&ctx_stock, &ctx_cl, &ctx_jv] {
            ctx.register_parquet("lineitem", &li_path, ParquetReadOptions::default()).await?;
            ctx.register_parquet("orders", &ord_path, ParquetReadOptions::default()).await?;
        }
    }

    let java_cp = resolve_java_classpath();
    let rt = jvm_backend::get_or_boot_jvm(&java_cp).expect("JVM boot failed");

    println!(
        "{}",
        serde_json::json!({
            "ready": true,
            "engine": "rust_df_all",
            "threads": threads,
            "mode": mode,
            "jvm_boot_ms": rt.boot_ms,
            "peak_rss_mb": read_vm_hwm_mb()
        })
    );
    io::stdout().flush().unwrap();

    let stdin = io::stdin();
    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) if !l.trim().is_empty() => l,
            _ => break,
        };
        let req: WorkerReq = serde_json::from_str(&line).expect("Invalid worker JSON request");
        let (ctx, cache) = match req.engine.as_str() {
            "stock_df" => (&ctx_stock, &cache_stock),
            "df_cranelift" => (&ctx_cl, &cache_cl),
            "df_java25_c2" => (&ctx_jv, &cache_jv),
            other => panic!("Unknown engine in worker: {}", other),
        };
        if req.clear_cache {
            cache.lock().unwrap().clear();
        }
        let sql = query_sql(&req.query);
        let t0 = Instant::now();
        let batches = ctx.sql(sql).await?.collect().await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1e3;

        let (compile_us, cache_hit) = {
            let g = cache.lock().unwrap();
            (g.metrics.last_compile_us, g.metrics.last_cache_hit)
        };
        let num_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
        let rows = if req.return_rows {
            Some(batches_to_json(&batches))
        } else {
            None
        };

        let resp = WorkerResp {
            wall_ms,
            compile_us,
            cache_hit,
            peak_rss_mb: read_vm_hwm_mb(),
            num_rows,
            rows,
        };
        println!("{}", serde_json::to_string(&resp).unwrap());
        io::stdout().flush().unwrap();
    }
    Ok(())
}

async fn run_cold_single(engine: &str, threads: usize, mode: &str, query: &str) -> datafusion::error::Result<()> {
    let cache = Arc::new(Mutex::new(KernelCache::new()));
    let ctx = make_context(engine, threads, cache.clone(), false);

    let li_path = tpch_data_path("lineitem.parquet");
    let ord_path = tpch_data_path("orders.parquet");
    if mode == "mem" {
        let li_mem = load_mem_table(&li_path, threads).await?;
        let ord_mem = load_mem_table(&ord_path, threads).await?;
        ctx.register_table("lineitem", li_mem)?;
        ctx.register_table("orders", ord_mem)?;
    } else {
        ctx.register_parquet("lineitem", &li_path, ParquetReadOptions::default()).await?;
        ctx.register_parquet("orders", &ord_path, ParquetReadOptions::default()).await?;
    }

    let sql = query_sql(query);
    let t0 = Instant::now();
    let batches = ctx.sql(sql).await?.collect().await?;
    let wall_ms = t0.elapsed().as_secs_f64() * 1e3;

    let (compile_us, cache_hit) = {
        let g = cache.lock().unwrap();
        (g.metrics.last_compile_us, g.metrics.last_cache_hit)
    };
    let jvm_boot_ms = if engine == "df_java25_c2" {
        let java_cp = resolve_java_classpath();
        jvm_backend::get_or_boot_jvm(&java_cp).map(|r| r.boot_ms).unwrap_or(0.0)
    } else {
        0.0
    };
    let num_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    println!(
        "{}",
        serde_json::json!({
            "engine": engine,
            "query": query,
            "mode": mode,
            "threads": threads,
            "cold_wall_ms": wall_ms,
            "jvm_boot_ms": jvm_boot_ms,
            "compile_us": compile_us,
            "cache_hit": cache_hit,
            "peak_rss_mb": read_vm_hwm_mb(),
            "num_rows": num_rows
        })
    );
    Ok(())
}

fn main() -> datafusion::error::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut threads = 2usize;
    let mut mode = "mem".to_string();
    let mut engine = "stock_df".to_string();
    let mut query = "Q1".to_string();
    let mut cmd = "verify".to_string();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--verify" => cmd = "verify".to_string(),
            "--worker" => cmd = "worker".to_string(),
            "--cold" => cmd = "cold".to_string(),
            "--engine" => { i += 1; engine = args[i].clone(); }
            "--threads" => { i += 1; threads = args[i].parse().unwrap(); }
            "--mode" => { i += 1; mode = args[i].clone(); }
            "--query" => { i += 1; query = args[i].clone(); }
            _ => {}
        }
        i += 1;
    }

    // Strict thread parity: pin Tokio worker_threads == threads!
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()
        .expect("Failed to build Tokio runtime");

    rt.block_on(async move {
        match cmd.as_str() {
            "verify" => run_verify().await,
            "worker" => run_worker(&engine, threads, &mode).await,
            "cold" => run_cold_single(&engine, threads, &mode, &query).await,
            _ => panic!("Unknown cmd"),
        }
    })
}
