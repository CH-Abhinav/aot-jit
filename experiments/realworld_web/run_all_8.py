import glob
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time

BASE = os.path.dirname(os.path.abspath(__file__))
RUST_DIR = os.path.join(BASE, "rust_suite")
JAVA_DIR = os.path.join(BASE, "java_suite")


def discover_java_home():
    if os.environ.get("JAVA_HOME"):
        return os.environ["JAVA_HOME"]
    java_bin = shutil.which("java")
    if java_bin:
        return os.path.dirname(os.path.dirname(os.path.realpath(java_bin)))
    raise RuntimeError("JAVA_HOME is not set and 'java' was not found on PATH")


def shared_lib_name(stem):
    if os.name == "nt":
        return f"{stem}.dll"
    if sys.platform == "darwin":
        return f"lib{stem}.dylib"
    return f"lib{stem}.so"


def build_java_cp():
    jars = sorted(glob.glob(os.path.join(JAVA_DIR, "target", "libs", "*.jar")))
    entries = [os.path.join(JAVA_DIR, "target", "realworld-java-1.0.jar"), *jars]
    if not os.path.exists(entries[0]):
        entries[0] = os.path.join(JAVA_DIR, "target", "classes")
    return os.pathsep.join(entries)


JDK25 = discover_java_home()
JAVA_BIN = os.path.join(JDK25, "bin", "java.exe" if os.name == "nt" else "java")
JAVA_CP = build_java_cp()
JAVA_CLASSES = os.path.join(JAVA_DIR, "target", "classes")
LIB_SO = os.path.join(RUST_DIR, "target", "release", shared_lib_name("website_core"))

TMP_DIR = tempfile.gettempdir()
SEED_DB = os.path.join(TMP_DIR, "store_seed.db")
BENCH_DB = os.path.join(TMP_DIR, "store_bench.db")

ENV = os.environ.copy()
ENV["JAVA_HOME"] = JDK25
ENV["PATH"] = f"{os.path.join(JDK25, 'bin')}{os.pathsep}{ENV.get('PATH', '')}"
flags = "-C target-cpu=native"
if os.name != "nt":
    server_lib = os.path.join(JDK25, "lib", "server")
    if os.path.isdir(server_lib):
        ENV["LD_LIBRARY_PATH"] = f"{server_lib}:{ENV.get('LD_LIBRARY_PATH', '')}".rstrip(":")
        flags = f"{flags} -C link-arg=-Wl,-rpath,{server_lib}"
else:
    server_bin = os.path.join(JDK25, "bin", "server")
    if os.path.isdir(server_bin):
        ENV["PATH"] = f"{server_bin}{os.pathsep}{ENV['PATH']}"
ENV["RUSTFLAGS"] = flags

def reset_db():
    for suffix in ("", "-wal", "-shm"):
        p = BENCH_DB + suffix
        if os.path.exists(p):
            os.remove(p)
    shutil.copyfile(SEED_DB, BENCH_DB)

def get_peak_rss_mb(pid):
    if os.name == "nt":
        try:
            import ctypes
            import ctypes.wintypes as wt

            class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
                _fields_ = [
                    ("cb", wt.DWORD),
                    ("PageFaultCount", wt.DWORD),
                    ("PeakWorkingSetSize", ctypes.c_size_t),
                    ("WorkingSetSize", ctypes.c_size_t),
                    ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                    ("PagefileUsage", ctypes.c_size_t),
                    ("PeakPagefileUsage", ctypes.c_size_t),
                ]

            k32 = ctypes.windll.kernel32
            k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
            k32.OpenProcess.restype = wt.HANDLE
            k32.K32GetProcessMemoryInfo.argtypes = [
                wt.HANDLE,
                ctypes.POINTER(PROCESS_MEMORY_COUNTERS),
                wt.DWORD,
            ]
            k32.K32GetProcessMemoryInfo.restype = wt.BOOL
            k32.CloseHandle.argtypes = [wt.HANDLE]
            k32.CloseHandle.restype = wt.BOOL

            PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
            PROCESS_VM_READ = 0x0010
            h = k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, False, pid)
            if not h:
                h = k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
            if h:
                try:
                    pmc = PROCESS_MEMORY_COUNTERS()
                    pmc.cb = ctypes.sizeof(pmc)
                    if k32.K32GetProcessMemoryInfo(h, ctypes.byref(pmc), pmc.cb):
                        return float(pmc.PeakWorkingSetSize) / (1024.0 * 1024.0)
                finally:
                    k32.CloseHandle(h)
        except Exception:
            pass
        return -1.0

    # Also check child process if cargo spawned rust_server
    pids = [pid]
    try:
        out = subprocess.check_output(["pgrep", "-P", str(pid)], text=True).strip()
        for line in out.splitlines():
            if line.strip().isdigit():
                pids.append(int(line.strip()))
    except Exception:
        pass
    # Prefer the leaf child (actual server binary) if present
    target_pid = pids[-1]
    try:
        with open(f"/proc/{target_pid}/status") as f:
            for line in f:
                if line.startswith("VmHWM:"):
                    kb = int(line.split()[1])
                    return kb / 1024.0
    except Exception:
        pass
    return -1.0

def kill_tree(proc):
    if os.name == "nt":
        try:
            proc.terminate()
        except Exception:
            pass
    else:
        try:
            os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
        except Exception:
            pass
    try:
        proc.wait(timeout=3)
    except Exception:
        if os.name == "nt":
            try:
                proc.kill()
            except Exception:
                pass
        else:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
            except Exception:
                pass
    time.sleep(0.3)

def rust_bin(name):
    exe = f"{name}.exe" if os.name == "nt" else name
    return os.path.join(RUST_DIR, "target", "release", exe)


def main():
    global JAVA_CP
    if not os.path.isdir(os.path.join(JAVA_DIR, "target", "libs")):
        print("Building Java suite with Maven...")
        subprocess.run(["mvn", "-q", "package"], cwd=JAVA_DIR, env=ENV, check=True)
        JAVA_CP = build_java_cp()

    rust_server_bin = rust_bin("rust_server")
    loadgen_bin = rust_bin("loadgen")
    if not (os.path.exists(LIB_SO) and os.path.exists(rust_server_bin) and os.path.exists(loadgen_bin)):
        print("Building Rust suite (cdylib + binaries)...")
        subprocess.run(["cargo", "build", "--release", "--quiet"], cwd=RUST_DIR, env=ENV, check=True)

    # 1. Seed DB once
    print("Seeding pristine SQLite WAL database...")
    subprocess.run([loadgen_bin, "seed", SEED_DB], cwd=RUST_DIR, env=ENV, check=True)

    contenders = [
        ("1. Pure Rust AOT (Axum + Tokio + rusqlite)",
         [rust_server_bin, "pure_rust_aot", BENCH_DB, JAVA_CLASSES, "18081"],
         RUST_DIR, 18081),
        ("2. Rust + Cranelift 0.116 (Axum + rusqlite)",
         [rust_server_bin, "rust_cranelift", BENCH_DB, JAVA_CLASSES, "18082"],
         RUST_DIR, 18082),
        ("3. Rust -> Java 25 Static (Axum + libjvm)",
         [rust_server_bin, "rust_to_java_static", BENCH_DB, JAVA_CLASSES, "18083"],
         RUST_DIR, 18083),
        ("4. Rust -> Java 25 C2 JIT (Axum + libjvm)",
         [rust_server_bin, "rust_to_java_c2", BENCH_DB, JAVA_CLASSES, "18084"],
         RUST_DIR, 18084),
        ("5. Pure Java 25 (Javalin VT + sqlite-jdbc)",
         [JAVA_BIN, "--enable-native-access=ALL-UNNAMED", "-Xms128m", "-Xmx256m", "-cp", JAVA_CP,
          "bench.JavalinServer", "pure_java", BENCH_DB, LIB_SO, "18085"],
         JAVA_DIR, 18085),
        ("6. Java VT -> Rust AOT (Javalin + FFM)",
         [JAVA_BIN, "--enable-native-access=ALL-UNNAMED", "-Xms128m", "-Xmx256m", "-cp", JAVA_CP,
          "bench.JavalinServer", "java_to_rust_aot", BENCH_DB, LIB_SO, "18086"],
         JAVA_DIR, 18086),
        ("7. Java VT -> Rust+Cranelift (Javalin + FFM)",
         [JAVA_BIN, "--enable-native-access=ALL-UNNAMED", "-Xms128m", "-Xmx256m", "-cp", JAVA_CP,
          "bench.JavalinServer", "java_to_rust_cranelift", BENCH_DB, LIB_SO, "18087"],
         JAVA_DIR, 18087),
        ("8. Java 25 C2 -> Rust SQLite (Javalin + FFM)",
         [JAVA_BIN, "--enable-native-access=ALL-UNNAMED", "-Xms128m", "-Xmx256m", "-cp", JAVA_CP,
          "bench.JavalinServer", "java_c2_to_rust_sqlite", BENCH_DB, LIB_SO, "18088"],
         JAVA_DIR, 18088),
    ]

    print("\n=== REAL-WORLD PART 2B: COMPUTE-HEAVY 200-OP RULE x 200-ROW DASHBOARD (95R/5W SQLite WAL, NO CACHE, 32 CONNS, 8s) ===\n")
    print(f"{'Contender':<45} | {'req/s':>7} | {'P50 ms':>6} | {'P95 ms':>6} | {'P99 ms':>6} | {'P99.9':>6} | {'Err':>3} | {'RSS MB':>6} | Parity")
    print("-" * 124)

    hashes = set()
    for name, cmd, cwd, port in contenders:
        reset_db()
        popen_kwargs = dict(
            cwd=cwd, env=ENV,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        if os.name != "nt":
            popen_kwargs["preexec_fn"] = os.setsid
        srv = subprocess.Popen(cmd, **popen_kwargs)
        ready = False
        t_start = time.time()
        while time.time() - t_start < 15.0:
            line = srv.stdout.readline()
            if not line:
                break
            if "READY" in line:
                ready = True
                break
        if not ready:
            err = srv.stderr.read()
            kill_tree(srv)
            print(f"{name:<45} | FAILED TO START: {err[:200]}")
            continue

        # Run loadgen: 32 conns, 3s warmup, 8s measure
        lg = subprocess.run(
            [loadgen_bin, f"127.0.0.1:{port}", "32", "3", "8"],
            cwd=RUST_DIR, env=ENV, capture_output=True, text=True
        )
        rss = get_peak_rss_mb(srv.pid)
        kill_tree(srv)

        parity_line = ""
        res = {}
        for line in lg.stdout.splitlines():
            if line.startswith("PARITY_CHECK"):
                parity_line = line
                for tok in line.split()[1:]:
                    k, v = tok.split("=")
                    if k == "fnv64":
                        hashes.add(v)
            elif line.startswith("RESULT"):
                for tok in line.split()[1:]:
                    k, v = tok.split("=")
                    res[k] = v

        if not res:
            print(f"{name:<45} | LOADGEN ERR: {lg.stderr[:200]}")
            continue

        fnv = [t.split("=")[1] for t in parity_line.split() if t.startswith("fnv64=")]
        fnv_s = fnv[0] if fnv else "?"
        print(
            f"{name:<45} | {res['rps']:>7} | {res['p50_ms']:>6} | {res['p95_ms']:>6} | "
            f"{res['p99_ms']:>6} | {res['p999_ms']:>6} | {res['errs']:>3} | {rss:>6.1f} | {fnv_s}"
        )
        sys.stdout.flush()

    print("\nUnique HTML parity hashes across all contenders:", hashes)

if __name__ == "__main__":
    main()
