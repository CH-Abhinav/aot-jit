use std::env;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn seed_db(path: &str) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}-wal", path));
    let _ = std::fs::remove_file(format!("{}-shm", path));

    let mut conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE products (
             id INTEGER PRIMARY KEY,
             category_id INTEGER NOT NULL,
             price REAL NOT NULL,
             stock INTEGER NOT NULL,
             rating REAL NOT NULL,
             views INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX idx_products_cat ON products(category_id, id);",
    )
    .unwrap();

    let tx = conn.transaction().unwrap();
    {
        let mut stmt = tx
            .prepare("INSERT INTO products (id, category_id, price, stock, rating, views) VALUES (?1, ?2, ?3, ?4, ?5, 0)")
            .unwrap();
        let mut s: u64 = 0xCAFEBABE00112233;
        for id in 1..=10_000i64 {
            s = s.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            let r = z ^ (z >> 31);
            let cat_id = ((id - 1) % 200) + 1;
            let price = 5.0 + ((r & 0xFFFF) as f64 / 65535.0) * 495.0;
            let stock = 1000 + ((r >> 16) % 5000) as i32;
            let rating = 1.0 + (((r >> 32) & 0xFFFF) as f64 / 65535.0) * 4.0;
            stmt.execute(params![id, cat_id, price, stock, rating]).unwrap();
        }
    }
    tx.commit().unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    println!("SEEDED {} (10,000 products, 200 categories, WAL mode)", path);
}

async fn read_http_response(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Result<(u16, Vec<u8>), ()> {
    buf.clear();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await.map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let hdr = std::str::from_utf8(&buf[..header_end]).map_err(|_| ())?;
    let status: u16 = hdr
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut content_len: usize = 0;
    for line in hdr.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            content_len = v.trim().parse().unwrap_or(0);
        }
    }

    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).await.map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    Ok((status, buf[header_end..header_end + content_len].to_vec()))
}

fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("seed") {
        let default_db = env::temp_dir().join("store_seed.db").to_string_lossy().into_owned();
        let path = args.get(2).map(|s| s.as_str()).unwrap_or(&default_db);
        seed_db(path);
        return;
    }

    let addr = args.get(1).map(|s| s.as_str()).unwrap_or("127.0.0.1:8080");
    let conns: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(32);
    let warmup_secs: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(3);
    let run_secs: u64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(8);

    // 1. Parity check on GET /cat/42 before load test
    {
        let mut s = TcpStream::connect(addr).await.expect("connect failed");
        s.set_nodelay(true).unwrap();
        s.write_all(b"GET /cat/42 HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n")
            .await
            .unwrap();
        let mut buf = Vec::with_capacity(8192);
        let (st, body) = read_http_response(&mut s, &mut buf).await.unwrap();
        println!(
            "PARITY_CHECK status={} bytes={} fnv64={:016x}",
            st,
            body.len(),
            fnv1a_64(&body)
        );
    }

    let total_reqs = Arc::new(AtomicU64::new(0));
    let total_reads = Arc::new(AtomicU64::new(0));
    let total_writes = Arc::new(AtomicU64::new(0));
    let total_errs = Arc::new(AtomicU64::new(0));

    let start_all = Instant::now();
    let measure_start = start_all + Duration::from_secs(warmup_secs);
    let measure_end = measure_start + Duration::from_secs(run_secs);

    let mut handles = Vec::with_capacity(conns);
    for tid in 0..conns {
        let addr = addr.to_string();
        let total_reqs = Arc::clone(&total_reqs);
        let total_reads = Arc::clone(&total_reads);
        let total_writes = Arc::clone(&total_writes);
        let total_errs = Arc::clone(&total_errs);

        handles.push(tokio::spawn(async move {
            let mut stream = TcpStream::connect(&addr).await.expect("worker connect failed");
            stream.set_nodelay(true).unwrap();
            let mut buf = Vec::with_capacity(8192);
            let mut lats_us: Vec<f64> = Vec::with_capacity(16384);
            let mut seq: u64 = (tid as u64).wrapping_mul(1_000_003) + 17;

            while Instant::now() < measure_end {
                seq = seq.wrapping_add(1);
                // Exact 95% reads / 5% writes
                let is_write = (seq % 20) == 0;
                let req = if is_write {
                    let item_id = ((seq * 131) % 10_000) + 1;
                    format!(
                        "POST /buy/{} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n",
                        item_id
                    )
                } else {
                    let cat_id = ((seq * 73) % 200) + 1;
                    format!(
                        "GET /cat/{} HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n",
                        cat_id
                    )
                };

                let t0 = Instant::now();
                if stream.write_all(req.as_bytes()).await.is_err() {
                    total_errs.fetch_add(1, Ordering::Relaxed);
                    break;
                }
                match read_http_response(&mut stream, &mut buf).await {
                    Ok((200, _)) => {
                        let now = Instant::now();
                        if now >= measure_start && now < measure_end {
                            lats_us.push(t0.elapsed().as_nanos() as f64 / 1e3);
                            total_reqs.fetch_add(1, Ordering::Relaxed);
                            if is_write {
                                total_writes.fetch_add(1, Ordering::Relaxed);
                            } else {
                                total_reads.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    _ => {
                        if Instant::now() >= measure_start {
                            total_errs.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
            lats_us
        }));
    }

    let mut all_lats = Vec::new();
    for h in handles {
        all_lats.extend(h.await.unwrap());
    }
    all_lats.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = all_lats.len().max(1);
    let reqs = total_reqs.load(Ordering::Relaxed);
    let rds = total_reads.load(Ordering::Relaxed);
    let wrs = total_writes.load(Ordering::Relaxed);
    let errs = total_errs.load(Ordering::Relaxed);
    let rps = reqs as f64 / run_secs as f64;
    let p50 = all_lats[n / 2];
    let p95 = all_lats[(n as f64 * 0.95) as usize];
    let p99 = all_lats[(n as f64 * 0.99) as usize];
    let p999 = all_lats[((n as f64 * 0.999) as usize).min(n - 1)];
    println!(
        "RESULT rps={:.0} reqs={} reads={} writes={} errs={} p50_ms={:.2} p95_ms={:.2} p99_ms={:.2} p999_ms={:.2}",
        rps, reqs, rds, wrs, errs, p50 / 1e3, p95 / 1e3, p99 / 1e3, p999 / 1e3
    );
}
