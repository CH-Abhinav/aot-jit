import json
import math
import os
import shutil
import statistics
import subprocess
import sys
import time

WORKDIR = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.abspath(os.path.join(WORKDIR, "..", ".."))
RESULTS_DIR = os.path.join(REPO_ROOT, "results")


def discover_java_home():
    if os.environ.get("JAVA_HOME"):
        return os.environ["JAVA_HOME"]
    java_bin = shutil.which("java")
    if java_bin:
        return os.path.dirname(os.path.dirname(os.path.realpath(java_bin)))
    raise RuntimeError("JAVA_HOME is not set and 'java' was not found on PATH")


def discover_python():
    for rel in (".venv/bin/python", ".venv/Scripts/python.exe"):
        cand = os.path.join(REPO_ROOT, rel)
        if os.path.isfile(cand):
            return cand
    return sys.executable


JAVA_HOME = discover_java_home()
PYTHON_BIN = discover_python()

ENGINES = [
    "stock_df",
    "df_cranelift",
    "df_java25_c2",
    "polars_eager",
    "polars_streaming",
    "duckdb",
]
QUERIES = ["Q1", "Q6", "Q12", "Q_ADHOC"]


def rust_env():
    env = os.environ.copy()
    env["JAVA_HOME"] = JAVA_HOME
    flags = "-C target-cpu=native"
    if os.name != "nt":
        server_lib = os.path.join(JAVA_HOME, "lib", "server")
        if os.path.isdir(server_lib):
            flags = f"{flags} -C link-arg=-Wl,-rpath,{server_lib}"
            env["LD_LIBRARY_PATH"] = f"{server_lib}:{env.get('LD_LIBRARY_PATH', '')}".rstrip(":")
    else:
        server_bin = os.path.join(JAVA_HOME, "bin", "server")
        if os.path.isdir(server_bin):
            env["PATH"] = f"{server_bin}{os.pathsep}{env.get('PATH', '')}"
    env["RUSTFLAGS"] = flags
    return env


def rust_binary_path():
    exe = "grand_exp_a.exe" if os.name == "nt" else "grand_exp_a"
    return os.path.join(WORKDIR, "target", "release", exe)


def build_rust_binary():
    print("Building grand_exp_a release binary...", flush=True)
    subprocess.run(
        ["cargo", "build", "--release", "--quiet"],
        cwd=WORKDIR,
        env=rust_env(),
        check=True,
    )


def worker_cmd(engine, threads, mode):
    if engine in ("stock_df", "df_cranelift", "df_java25_c2"):
        return [
            rust_binary_path(),
            "--worker", "--engine", engine, "--threads", str(threads), "--mode", mode
        ], rust_env()
    else:
        return [
            PYTHON_BIN, "py_worker.py",
            "--worker", "--engine", engine, "--threads", str(threads), "--mode", mode
        ], os.environ.copy()


def cold_cmd(engine, threads, mode, query):
    if engine in ("stock_df", "df_cranelift", "df_java25_c2"):
        return [
            rust_binary_path(),
            "--cold", "--engine", engine, "--threads", str(threads), "--mode", mode, "--query", query
        ], rust_env()
    else:
        return [
            PYTHON_BIN, "py_worker.py",
            "--cold", "--engine", engine, "--threads", str(threads), "--mode", mode, "--query", query
        ], os.environ.copy()

class WorkerHandle:
    def __init__(self, engine, threads, mode):
        self.engine = engine
        cmd, env = worker_cmd(engine, threads, mode)
        self.proc = subprocess.Popen(
            cmd,
            cwd=WORKDIR,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read()
            raise RuntimeError(f"Worker {engine} failed to start: {err}")
        self.init_info = json.loads(line)

    def run(self, query, engine=None, return_rows=False, clear_cache=False):
        req = json.dumps({"engine": engine or self.engine, "query": query, "return_rows": return_rows, "clear_cache": clear_cache})
        self.proc.stdin.write(req + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read()
            raise RuntimeError(f"Worker {self.engine} crashed on {query}: {err}")
        return json.loads(line)

    def close(self):
        try:
            self.proc.stdin.close()
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()

def max_parity_diff(a, b):
    if len(a) != len(b):
        return None
    max_d = 0.0
    for ra, rb in zip(a, b):
        if len(ra) != len(rb):
            return None
        for va, vb in zip(ra, rb):
            if va is None and vb is None:
                continue
            if isinstance(va, str) and isinstance(vb, str):
                if va != vb:
                    return None
            elif isinstance(va, (int, float)) and isinstance(vb, (int, float)):
                if isinstance(va, int) and isinstance(vb, int):
                    if va != vb:
                        return None
                else:
                    abs_d = abs(float(va) - float(vb))
                    rel_d = abs_d / max(abs(float(va)), 1.0)
                    if rel_d > max_d:
                        max_d = rel_d
            else:
                return None
    return max_d

def summarize_trials(samples, peak_rss_mb):
    s = sorted(samples)
    n = len(s)
    med = statistics.median(s)
    mean = statistics.mean(s)
    sd = statistics.stdev(s) if n > 1 else 0.0
    # t_0.975 for df=19 is 2.093, df=9 is 2.262
    t_crit = 2.093 if n >= 20 else 2.262
    ci95 = t_crit * sd / math.sqrt(n) if n > 1 else 0.0
    p99 = s[min(n - 1, int(math.ceil(0.99 * n)) - 1)]
    return {
        "n": n,
        "median_ms": round(med, 3),
        "mean_ms": round(mean, 3),
        "ci95_ms": round(ci95, 3),
        "sd_ms": round(sd, 3),
        "min_ms": round(s[0], 3),
        "p99_ms": round(p99, 3),
        "peak_rss_mb": round(peak_rss_mb, 1),
        "samples_ms": [round(x, 3) for x in samples],
    }

def run_interleaved_suite(mode, threads, rounds, warmups=4, check_parity=False):
    print(f"\n================ INTERLEAVED SUITE: mode={mode}, threads={threads}, rounds={rounds} ================", flush=True)
    w_rust = WorkerHandle("stock_df", threads, mode)
    print(f"  Started rust_df_all (shared MemTable) (init RSS={w_rust.init_info.get('peak_rss_mb', 0):.1f} MB)", flush=True)
    w_polars = WorkerHandle("polars_eager", threads, mode)
    print(f"  Started polars_all  (shared DataFrame) (init RSS={w_polars.init_info.get('peak_rss_mb', 0):.1f} MB)", flush=True)
    w_duck = WorkerHandle("duckdb", threads, mode)
    print(f"  Started duckdb                         (init RSS={w_duck.init_info.get('peak_rss_mb', 0):.1f} MB)", flush=True)
    workers = {
        "stock_df": w_rust,
        "df_cranelift": w_rust,
        "df_java25_c2": w_rust,
        "polars_eager": w_polars,
        "polars_streaming": w_polars,
        "duckdb": w_duck,
    }

    results = {}
    parity_report = {}
    try:
        for q in QUERIES:
            print(f"\n  --- Query {q} ({mode}, {threads}T) ---", flush=True)
            # Warmups (also capture rows on warmup #0 for parity check)
            ref_rows = None
            for w in range(warmups):
                for eng in ENGINES:
                    resp = workers[eng].run(q, engine=eng, return_rows=(check_parity and w == 0))
                    if check_parity and w == 0:
                        if eng == "stock_df":
                            ref_rows = resp["rows"]
                            parity_report.setdefault(q, {})[eng] = {"rows": len(ref_rows), "max_rel_diff": 0.0, "pass": True}
                        else:
                            d = max_parity_diff(ref_rows, resp["rows"])
                            ok = (d is not None and d <= 1e-6)
                            parity_report.setdefault(q, {})[eng] = {"rows": len(resp["rows"]), "max_rel_diff": d, "pass": ok}
                            if not ok:
                                raise RuntimeError(f"PARITY FAIL on {q} for {eng}: diff={d}, ref={ref_rows}, got={resp['rows']}")
            if check_parity:
                print(f"    6-Way Parity PASS on {q} (rows={len(ref_rows)})", flush=True)

            # Interleaved paired rounds with rotating order
            samples = {eng: [] for eng in ENGINES}
            peak_rss = {eng: 0.0 for eng in ENGINES}
            for r in range(rounds):
                rot = r % len(ENGINES)
                order = ENGINES[rot:] + ENGINES[:rot]
                for eng in order:
                    resp = workers[eng].run(q, engine=eng)
                    samples[eng].append(resp["wall_ms"])
                    peak_rss[eng] = max(peak_rss[eng], resp["peak_rss_mb"])

            results[q] = {}
            for eng in ENGINES:
                st = summarize_trials(samples[eng], peak_rss[eng])
                results[q][eng] = st
                print(
                    f"    {eng:18s}: median={st['median_ms']:7.2f} ms | mean={st['mean_ms']:7.2f} ± {st['ci95_ms']:5.2f} ms | min={st['min_ms']:7.2f} ms | p99={st['p99_ms']:7.2f} ms | RSS={st['peak_rss_mb']:6.1f} MB",
                    flush=True,
                )
    finally:
        for w in (w_rust, w_polars, w_duck):
            w.close()

    return results, parity_report

def run_cold_suite(mode, threads):
    print(f"\n================ COLD QUERY #1 SUITE: mode={mode}, threads={threads} ================", flush=True)
    cold_res = {}
    for q in QUERIES:
        cold_res[q] = {}
        print(f"  --- Cold {q} ({mode}, {threads}T) ---", flush=True)
        for eng in ENGINES:
            cmd, env = cold_cmd(eng, threads, mode, q)
            out = subprocess.check_output(cmd, cwd=WORKDIR, env=env, text=True).strip().splitlines()[-1]
            d = json.loads(out)
            cold_res[q][eng] = d
            extra = ""
            if eng == "df_cranelift":
                extra = f" | cranelift_compile={d.get('compile_us', 0)/1000.0:.2f} ms"
            elif eng == "df_java25_c2":
                extra = f" | jvm_boot={d.get('jvm_boot_ms', 0):.2f} ms | classfile_emit={d.get('compile_us', 0)/1000.0:.2f} ms"
            print(f"    {eng:18s}: cold_wall={d['cold_wall_ms']:7.2f} ms | RSS={d['peak_rss_mb']:6.1f} MB{extra}", flush=True)
    return cold_res

def main():
    from generate_tpch_sf1 import ensure_tpch_data
    ensure_tpch_data()
    build_rust_binary()

    t_start = time.time()
    all_data = {}

    # 1. Mode A (In-Memory, 2T) - 20 interleaved rounds + 6-way parity gate
    warm_mem_2t, parity_6way = run_interleaved_suite("mem", 2, rounds=20, warmups=4, check_parity=True)
    all_data["parity_6way"] = parity_6way
    all_data["warm_mem_2t"] = warm_mem_2t

    # 2. Mode B (Parquet, 2T) - 20 interleaved rounds
    warm_pq_2t, _ = run_interleaved_suite("parquet", 2, rounds=20, warmups=4, check_parity=False)
    all_data["warm_parquet_2t"] = warm_pq_2t

    # 3. Cold Query #1 (Mode A & Mode B, 2T)
    all_data["cold_mem_2t"] = run_cold_suite("mem", 2)
    all_data["cold_parquet_2t"] = run_cold_suite("parquet", 2)

    # 4. 1-Thread Control Run (Mode A, 1T, 10 interleaved rounds)
    warm_mem_1t, _ = run_interleaved_suite("mem", 1, rounds=10, warmups=3, check_parity=False)
    all_data["warm_mem_1t"] = warm_mem_1t

    all_data["total_elapsed_s"] = round(time.time() - t_start, 2)
    os.makedirs(RESULTS_DIR, exist_ok=True)
    out_path = os.path.join(RESULTS_DIR, "grand_exp_a_results.json")
    with open(out_path, "w") as f:
        json.dump(all_data, f, indent=2)
    print(f"\nDONE! Saved complete results to {out_path} in {all_data['total_elapsed_s']}s", flush=True)

if __name__ == "__main__":
    main()
