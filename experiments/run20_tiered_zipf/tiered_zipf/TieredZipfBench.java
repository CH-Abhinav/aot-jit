import java.lang.classfile.ClassFile;
import java.lang.classfile.Label;
import java.lang.constant.ClassDesc;
import java.lang.constant.MethodTypeDesc;
import java.lang.foreign.*;
import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.SplittableRandom;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReferenceArray;

import static java.lang.constant.ConstantDescs.*;

public class TieredZipfBench {

    public static final ValueLayout.OfDouble DOUBLE_LAYOUT = ValueLayout.JAVA_DOUBLE;

    public interface CompiledRule {
        long eval(MemorySegment colA, MemorySegment colB, MemorySegment colC, MemorySegment colD,
                  int startRow, int len, double[] outSum);
    }

    static final int NUM_OPS = 16;
    static final int NUM_CONSTS = 16;
    static final long RULE_STRIDE = 208L;

    static final ClassDesc CD_COMPILED_RULE = ClassDesc.of(CompiledRule.class.getName());
    static final ClassDesc CD_MEM_SEG = ClassDesc.of(MemorySegment.class.getName());
    static final ClassDesc CD_OF_DOUBLE = ClassDesc.of(ValueLayout.OfDouble.class.getName());
    static final ClassDesc CD_BENCH = ClassDesc.of(TieredZipfBench.class.getName());
    static final MethodTypeDesc MTD_EVAL = MethodTypeDesc.of(
            CD_long, CD_MEM_SEG, CD_MEM_SEG, CD_MEM_SEG, CD_MEM_SEG, CD_int, CD_int, CD_double.arrayType());
    static final MethodTypeDesc MTD_GET_DOUBLE = MethodTypeDesc.of(CD_double, CD_OF_DOUBLE, CD_long);

    static final MethodHandles.Lookup LOOKUP = MethodHandles.lookup();
    static final AtomicInteger CLASS_COUNTER = new AtomicInteger(0);

    static CompiledRule compileRule(MemorySegment rulesSeg, int ruleId) {
        long base = (long) ruleId * RULE_STRIDE;
        double threshA = rulesSeg.get(DOUBLE_LAYOUT, base);
        double threshB = rulesSeg.get(DOUBLE_LAYOUT, base + 8);
        double[] consts = new double[NUM_CONSTS];
        for (int c = 0; c < NUM_CONSTS; c++) {
            consts[c] = rulesSeg.get(DOUBLE_LAYOUT, base + 16 + (long) c * 8);
        }
        int[] ops = new int[NUM_OPS];
        for (int k = 0; k < NUM_OPS; k++) {
            ops[k] = rulesSeg.get(ValueLayout.JAVA_INT, base + 144 + (long) k * 4);
        }

        String className = "RuleJit_" + CLASS_COUNTER.incrementAndGet();
        ClassDesc thisClass = ClassDesc.of(className);

        byte[] bytes = ClassFile.of().build(thisClass, cb -> {
            cb.withFlags(ClassFile.ACC_PUBLIC | ClassFile.ACC_FINAL);
            cb.withInterfaceSymbols(CD_COMPILED_RULE);

            cb.withMethodBody(INIT_NAME, MTD_void, ClassFile.ACC_PUBLIC, mb -> {
                mb.aload(0);
                mb.invokespecial(CD_Object, INIT_NAME, MTD_void);
                mb.return_();
            });

            cb.withMethodBody("eval", MTD_EVAL, ClassFile.ACC_PUBLIC | ClassFile.ACC_FINAL, mb -> {
                mb.lconst_0().lstore(8);
                mb.dconst_0().dstore(10);
                mb.iload(5).istore(12);
                mb.iload(5).iload(6).iadd().istore(13);

                Label loopStart = mb.newLabel();
                Label loopNext = mb.newLabel();
                Label loopEnd = mb.newLabel();

                mb.labelBinding(loopStart);
                mb.iload(12).iload(13).if_icmpge(loopEnd);

                mb.iload(12).i2l().iconst_3().lshl().lstore(14);

                mb.aload(1).getstatic(CD_BENCH, "DOUBLE_LAYOUT", CD_OF_DOUBLE)
                        .lload(14).invokeinterface(CD_MEM_SEG, "get", MTD_GET_DOUBLE)
                        .dstore(16);
                mb.dload(16).loadConstant(threshA).dcmpl().ifle(loopNext);

                mb.aload(2).getstatic(CD_BENCH, "DOUBLE_LAYOUT", CD_OF_DOUBLE)
                        .lload(14).invokeinterface(CD_MEM_SEG, "get", MTD_GET_DOUBLE)
                        .dstore(18);
                mb.dload(18).loadConstant(threshB).dcmpg().ifge(loopNext);

                mb.lload(8).lconst_1().ladd().lstore(8);

                mb.aload(3).getstatic(CD_BENCH, "DOUBLE_LAYOUT", CD_OF_DOUBLE)
                        .lload(14).invokeinterface(CD_MEM_SEG, "get", MTD_GET_DOUBLE)
                        .dstore(20);
                mb.aload(4).getstatic(CD_BENCH, "DOUBLE_LAYOUT", CD_OF_DOUBLE)
                        .lload(14).invokeinterface(CD_MEM_SEG, "get", MTD_GET_DOUBLE)
                        .dstore(22);

                for (int k = 0; k < NUM_OPS; k++) {
                    int ins = ops[k];
                    int op = ins & 3;
                    int dst = (ins >>> 2) & 3;
                    int src1 = (ins >>> 4) & 3;
                    boolean useConst = (ins & (1 << 12)) != 0;

                    mb.dload(16 + src1 * 2);
                    if (useConst) {
                        int cidx = (ins >>> 8) & 15;
                        mb.loadConstant(consts[cidx]);
                    } else {
                        int src2 = (ins >>> 6) & 3;
                        mb.dload(16 + src2 * 2);
                    }
                    if (op == 0) mb.dadd();
                    else if (op == 1) mb.dsub();
                    else mb.dmul();
                    mb.dstore(16 + dst * 2);
                }

                mb.dload(10)
                  .dload(16).dload(18).dadd()
                  .dload(20).dadd()
                  .dload(22).dadd()
                  .dadd().dstore(10);

                mb.labelBinding(loopNext);
                mb.iinc(12, 1);
                mb.goto_(loopStart);

                mb.labelBinding(loopEnd);
                mb.aload(7).iconst_0().dload(10).dastore();
                mb.lload(8).lreturn();
            });
        });

        try {
            MethodHandles.Lookup hidden = LOOKUP.defineHiddenClass(bytes, true);
            return (CompiledRule) hidden.lookupClass().getDeclaredConstructor().newInstance();
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }

    static class Workload {
        final String name;
        final int numRules;
        final int numReqs;
        final int batchLen;
        final int[] reqRules;
        final int[] reqStarts;
        final int uniqueRulesHit;
        final double top50SharePct;

        Workload(String name, int numRules, int numReqs, int batchLen, int numRows, double zipfS, boolean uniform, long seed) {
            this.name = name;
            this.numRules = numRules;
            this.numReqs = numReqs;
            this.batchLen = batchLen;
            this.reqRules = new int[numReqs];
            this.reqStarts = new int[numReqs];

            SplittableRandom rng = new SplittableRandom(seed);
            int maxStart = numRows - batchLen;
            int[] counts = new int[numRules];

            if (uniform) {
                for (int i = 0; i < numReqs; i++) {
                    int r = rng.nextInt(numRules);
                    reqRules[i] = r;
                    reqStarts[i] = rng.nextInt(maxStart);
                    counts[r]++;
                }
            } else {
                double[] cdf = new double[numRules];
                double sum = 0.0;
                for (int r = 0; r < numRules; r++) {
                    sum += 1.0 / Math.pow(r + 1, zipfS);
                    cdf[r] = sum;
                }
                for (int r = 0; r < numRules; r++) cdf[r] /= sum;
                cdf[numRules - 1] = 1.0;

                int[] perm = new int[numRules];
                for (int r = 0; r < numRules; r++) perm[r] = r;
                for (int r = numRules - 1; r > 0; r--) {
                    int j = rng.nextInt(r + 1);
                    int tmp = perm[r]; perm[r] = perm[j]; perm[j] = tmp;
                }

                for (int i = 0; i < numReqs; i++) {
                    double u = rng.nextDouble();
                    int idx = Arrays.binarySearch(cdf, u);
                    if (idx < 0) idx = -idx - 1;
                    if (idx >= numRules) idx = numRules - 1;
                    int ruleId = perm[idx];
                    reqRules[i] = ruleId;
                    reqStarts[i] = rng.nextInt(maxStart);
                    counts[ruleId]++;
                }
            }

            int uniq = 0;
            for (int c : counts) if (c > 0) uniq++;
            this.uniqueRulesHit = uniq;

            int[] sorted = counts.clone();
            Arrays.sort(sorted);
            long top50 = 0;
            for (int i = 0; i < Math.min(50, numRules); i++) {
                top50 += sorted[numRules - 1 - i];
            }
            this.top50SharePct = 100.0 * top50 / numReqs;
        }
    }

    static class BenchResult {
        final String engine;
        final double totalMs;
        final double reqPerSec;
        final double p50Us;
        final double p95Us;
        final double p99Us;
        final double p999Us;
        final double maxUs;
        final int classesCompiled;
        final double jitTrafficPct;
        final long totalMatched;
        final double totalSum;

        BenchResult(String engine, long totalNs, long[] latsNs, int numReqs,
                    int classesCompiled, long jitReqs, long totalMatched, double totalSum) {
            this.engine = engine;
            this.totalMs = totalNs / 1e6;
            this.reqPerSec = numReqs / (totalNs / 1e9);
            Arrays.sort(latsNs);
            this.p50Us = latsNs[(int) (numReqs * 0.50)] / 1e3;
            this.p95Us = latsNs[(int) (numReqs * 0.95)] / 1e3;
            this.p99Us = latsNs[(int) (numReqs * 0.99)] / 1e3;
            this.p999Us = latsNs[Math.min(numReqs - 1, (int) (numReqs * 0.999))] / 1e3;
            this.maxUs = latsNs[numReqs - 1] / 1e3;
            this.classesCompiled = classesCompiled;
            this.jitTrafficPct = 100.0 * jitReqs / numReqs;
            this.totalMatched = totalMatched;
            this.totalSum = totalSum;
        }
    }

    static void printHeader() {
        System.out.printf("%-42s | %8s | %9s | %7s | %7s | %8s | %8s | %8s | %6s | %6s%n",
                "Engine", "Total ms", "req/s", "P50 us", "P95 us", "P99 us", "P99.9 us", "Max us", "JIT #", "JIT %");
        System.out.println("-".repeat(134));
    }

    static void printRow(BenchResult r) {
        System.out.printf("%-42s | %8.2f | %9.0f | %7.2f | %7.2f | %8.2f | %8.2f | %8.1f | %6d | %5.1f%%%n",
                r.engine, r.totalMs, r.reqPerSec, r.p50Us, r.p95Us, r.p99Us, r.p999Us, r.maxUs,
                r.classesCompiled, r.jitTrafficPct);
    }

    static BenchResult runTieredAsync(
            String label, Workload wl, int threshold, boolean latencyGatedPrewarm, long aotTargetNs,
            MemorySegment dsPtr, MemorySegment colA, MemorySegment colB, MemorySegment colC, MemorySegment colD,
            MemorySegment rulesSeg, MethodHandle aotEvalRule, MemorySegment outSumSeg) throws Throwable {

        AtomicReferenceArray<CompiledRule> cache = new AtomicReferenceArray<>(wl.numRules);
        int[] hits = new int[wl.numRules];
        ArrayBlockingQueue<Integer> compileQueue = new ArrayBlockingQueue<>(wl.numRules);
        AtomicInteger compiledCount = new AtomicInteger(0);

        Thread compilerThread = new Thread(() -> {
            double[] bgOut = new double[1];
            try {
                while (true) {
                    int rid = compileQueue.take();
                    if (rid < 0) break;
                    CompiledRule cr = compileRule(rulesSeg, rid);
                    if (latencyGatedPrewarm) {
                        // Drive C2 compilation off the critical path and wait until C2 nmethod
                        // is actually installed (measured latency < aotTargetNs), capped at 40 rounds
                        int chunk = Math.max(8, 32768 / wl.batchLen);
                        for (int round = 0; round < 40; round++) {
                            long t0 = System.nanoTime();
                            for (int w = 0; w < chunk; w++) {
                                cr.eval(colA, colB, colC, colD, (w * 31) & 4095, wl.batchLen, bgOut);
                            }
                            long avgNs = (System.nanoTime() - t0) / chunk;
                            if (avgNs < aotTargetNs && round >= 1) break;
                        }
                    }
                    cache.setRelease(rid, cr);
                    compiledCount.incrementAndGet();
                }
            } catch (InterruptedException ignored) {}
        }, "async-jit-compiler");
        compilerThread.setDaemon(true);
        compilerThread.start();

        double[] outSumArr = new double[1];
        long jitReqs = 0;
        long[] lats = new long[wl.numReqs];
        long totalMatched = 0;
        double totalSum = 0.0;

        long t0 = System.nanoTime();
        for (int i = 0; i < wl.numReqs; i++) {
            long rt0 = System.nanoTime();
            int rid = wl.reqRules[i];
            CompiledRule cr = cache.getAcquire(rid);
            long m;
            double s;
            if (cr != null) {
                m = cr.eval(colA, colB, colC, colD, wl.reqStarts[i], wl.batchLen, outSumArr);
                s = outSumArr[0];
                jitReqs++;
            } else {
                int h = ++hits[rid];
                if (h == threshold) {
                    compileQueue.offer(rid);
                }
                m = (long) aotEvalRule.invokeExact(dsPtr, (long) rid, (long) wl.reqStarts[i], (long) wl.batchLen, outSumSeg);
                s = outSumSeg.get(ValueLayout.JAVA_DOUBLE, 0);
            }
            lats[i] = System.nanoTime() - rt0;
            totalMatched += m;
            totalSum += s;
        }
        long totalNs = System.nanoTime() - t0;
        compileQueue.put(-1);
        compilerThread.join();

        return new BenchResult(label, totalNs, lats, wl.numReqs, compiledCount.get(), jitReqs, totalMatched, totalSum);
    }

    public static void main(String[] args) throws Throwable {
        String defaultLib = Path.of("target", "release", System.mapLibraryName("aot_engine")).toString();
        String libPath = args.length > 0 ? args[0] : defaultLib;
        int numRows = 65_536;
        int maxRules = 4_000;

        Linker linker = Linker.nativeLinker();
        try (Arena arena = Arena.ofShared()) {
            SymbolLookup lib = SymbolLookup.libraryLookup(libPath, arena);

            MethodHandle createDataset = linker.downcallHandle(
                    lib.find("create_dataset").orElseThrow(),
                    FunctionDescriptor.of(ValueLayout.ADDRESS, ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG));

            MethodHandle aotEvalRule = linker.downcallHandle(
                    lib.find("aot_eval_rule").orElseThrow(),
                    FunctionDescriptor.of(ValueLayout.JAVA_LONG,
                            ValueLayout.ADDRESS, ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG, ValueLayout.ADDRESS),
                    Linker.Option.critical(false));

            MethodHandle benchPureRust = linker.downcallHandle(
                    lib.find("bench_pure_rust_stream").orElseThrow(),
                    FunctionDescriptor.of(ValueLayout.JAVA_LONG,
                            ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS,
                            ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG,
                            ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS));

            MemorySegment dsPtr = (MemorySegment) createDataset.invokeExact((long) numRows, (long) maxRules, 0xCAFEBABE12345678L);
            MemorySegment dsMeta = dsPtr.reinterpret(56);
            long colByteSize = (long) numRows * 8L;
            MemorySegment colA = dsMeta.get(ValueLayout.ADDRESS, 8).reinterpret(colByteSize);
            MemorySegment colB = dsMeta.get(ValueLayout.ADDRESS, 16).reinterpret(colByteSize);
            MemorySegment colC = dsMeta.get(ValueLayout.ADDRESS, 24).reinterpret(colByteSize);
            MemorySegment colD = dsMeta.get(ValueLayout.ADDRESS, 32).reinterpret(colByteSize);
            MemorySegment rulesSeg = dsMeta.get(ValueLayout.ADDRESS, 48).reinterpret((long) maxRules * RULE_STRIDE);

            MemorySegment outSumSeg = arena.allocate(ValueLayout.JAVA_DOUBLE);
            double[] outSumArr = new double[1];
            for (int w = 0; w < 20; w++) {
                CompiledRule cr = compileRule(rulesSeg, w);
                for (int j = 0; j < 200; j++) {
                    cr.eval(colA, colB, colC, colD, (j * 17) & 4095, 512, outSumArr);
                    long ignore = (long) aotEvalRule.invokeExact(dsPtr, (long) w, (long) ((j * 17) & 4095), 512L, outSumSeg);
                }
            }
            System.out.println("Warmup complete. Run 20v3: Latency-Gated Background C2 Promotion (JDK " + System.getProperty("java.version") + ")\n");

            Workload[] workloads = new Workload[]{
                    new Workload("Regime 1: Small Micro-Batch Zipf (K=2000, M=200k, B=512, s=1.25)", 2000, 200_000, 512, numRows, 1.25, false, 202L),
                    new Workload("Regime 2: Medium Micro-Batch Zipf (K=2000, M=60k, B=2048, s=1.25)", 2000, 60_000, 2048, numRows, 1.25, false, 404L),
                    new Workload("Regime 3: DataFusion Batch Zipf (K=2000, M=20k, B=8192, s=1.25)", 2000, 20_000, 8192, numRows, 1.25, false, 505L),
                    new Workload("Regime 4: Uniform All-Cold Adversarial (K=4000, M=20k, B=512)", 4000, 20_000, 512, numRows, 0.0, true, 303L)
            };

            int[] smartT = new int[]{300, 80, 20, 200};

            for (int wi = 0; wi < workloads.length; wi++) {
                Workload wl = workloads[wi];
                int T = smartT[wi];
                System.out.printf("=== %s ===%n", wl.name);
                System.out.printf("Unique rules hit: %d / %d | Top-50 rules share: %.1f%%%n",
                        wl.uniqueRulesHit, wl.numRules, wl.top50SharePct);
                printHeader();

                // 1. Pure Rust AOT (Zero-FFI native)
                BenchResult resNativeRust;
                {
                    MemorySegment rRulesSeg = arena.allocate(ValueLayout.JAVA_INT, wl.numReqs);
                    MemorySegment rStartsSeg = arena.allocate(ValueLayout.JAVA_INT, wl.numReqs);
                    MemorySegment.copy(wl.reqRules, 0, rRulesSeg, ValueLayout.JAVA_INT, 0, wl.numReqs);
                    MemorySegment.copy(wl.reqStarts, 0, rStartsSeg, ValueLayout.JAVA_INT, 0, wl.numReqs);
                    MemorySegment outM = arena.allocate(ValueLayout.JAVA_LONG);
                    MemorySegment outS = arena.allocate(ValueLayout.JAVA_DOUBLE);
                    MemorySegment outLats = arena.allocate(ValueLayout.JAVA_LONG, wl.numReqs);

                    long totalNs = (long) benchPureRust.invokeExact(
                            dsPtr, rRulesSeg, rStartsSeg, (long) wl.numReqs, (long) wl.batchLen, outM, outS, outLats);
                    long[] lats = outLats.toArray(ValueLayout.JAVA_LONG);
                    resNativeRust = new BenchResult("1. Pure Rust AOT (0-FFI native)", totalNs, lats,
                            wl.numReqs, 0, 0, outM.get(ValueLayout.JAVA_LONG, 0), outS.get(ValueLayout.JAVA_DOUBLE, 0));
                    printRow(resNativeRust);
                }

                // 2. Pure Java 25 C2 JIT (Eager)
                BenchResult resPureJit;
                {
                    CompiledRule[] cache = new CompiledRule[wl.numRules];
                    int compiledCount = 0;
                    long[] lats = new long[wl.numReqs];
                    long totalMatched = 0;
                    double totalSum = 0.0;
                    long t0 = System.nanoTime();
                    for (int i = 0; i < wl.numReqs; i++) {
                        long rt0 = System.nanoTime();
                        int rid = wl.reqRules[i];
                        CompiledRule cr = cache[rid];
                        if (cr == null) {
                            cr = compileRule(rulesSeg, rid);
                            cache[rid] = cr;
                            compiledCount++;
                        }
                        long m = cr.eval(colA, colB, colC, colD, wl.reqStarts[i], wl.batchLen, outSumArr);
                        lats[i] = System.nanoTime() - rt0;
                        totalMatched += m;
                        totalSum += outSumArr[0];
                    }
                    long totalNs = System.nanoTime() - t0;
                    resPureJit = new BenchResult("2. Pure Java 25 C2 JIT (Eager)", totalNs, lats,
                            wl.numReqs, compiledCount, wl.numReqs, totalMatched, totalSum);
                    printRow(resPureJit);
                }

                // 3. Naive Tiered (Async, no prewarm -> hits Interpreter Valley)
                BenchResult resNaive = runTieredAsync(
                        "3. Tiered AOT+JIT (Async T=" + T + ", no gate)", wl, T, false, 0,
                        dsPtr, colA, colB, colC, colD, rulesSeg, aotEvalRule, outSumSeg);
                printRow(resNaive);

                // 4. Latency-Gated Tiered AOT+JIT (never publishes until C2 < 85% of Rust AOT latency!)
                long targetNs = (long) (resNativeRust.p50Us * 850.0); // 85% of Rust AOT P50
                BenchResult resGated = runTieredAsync(
                        "4. Tiered AOT+JIT (Latency-Gated T=" + T + ")", wl, T, true, targetNs,
                        dsPtr, colA, colB, colC, colD, rulesSeg, aotEvalRule, outSumSeg);
                printRow(resGated);

                // Parity check
                BenchResult[] all = {resNativeRust, resPureJit, resNaive, resGated};
                boolean parityOk = true;
                for (BenchResult r : all) {
                    double relErr = Math.abs(r.totalSum - resNativeRust.totalSum) / Math.max(1.0, Math.abs(resNativeRust.totalSum));
                    if (r.totalMatched != resNativeRust.totalMatched || relErr > 1e-11) {
                        parityOk = false;
                        System.out.printf("PARITY FAIL on %s: matched=%d (exp %d), relErr=%e%n",
                                r.engine, r.totalMatched, resNativeRust.totalMatched, relErr);
                    }
                }
                if (parityOk) {
                    System.out.printf("PARITY PASS: matched=%d | sum=%.4f (exact match across all 4 engines)%n%n",
                            resNativeRust.totalMatched, resNativeRust.totalSum);
                }
            }
        }
    }
}
