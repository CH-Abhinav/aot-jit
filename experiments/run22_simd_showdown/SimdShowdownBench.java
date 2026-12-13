import jdk.incubator.vector.DoubleVector;
import jdk.incubator.vector.VectorSpecies;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.ValueLayout;
import java.nio.ByteOrder;
import java.util.Arrays;

public class SimdShowdownBench {
    static final int NUM_ROWS = 20_000_000;
    static final int BATCH_SIZE = 8_192;
    static final int WARMUP = 5;
    static final int TRIALS = 20;

    static final ValueLayout.OfDouble DOUBLE_LE = ValueLayout.JAVA_DOUBLE;
    static final VectorSpecies<Double> SPECIES = DoubleVector.SPECIES_PREFERRED;

    static long state = 0x123456789ABCDEF0L;
    static long nextU64() {
        state += 0x9e3779b97f4a7c15L;
        long z = state;
        z = (z ^ (z >>> 30)) * 0xbf58476d1ce4e5b9L;
        z = (z ^ (z >>> 27)) * 0x94d049bb133111ebL;
        return z ^ (z >>> 31);
    }
    static double nextF64() {
        return (nextU64() >>> 11) * (1.0 / (1L << 53));
    }

    // 1. HotSpot C2 Auto-Vectorized over off-heap MemorySegment (exact same pattern as ClassFile emitter)
    static void evalChunkAutoVec(MemorySegment a, MemorySegment b, MemorySegment c, MemorySegment d,
                                 MemorySegment out, int start, int len) {
        int end = start + len;
        for (int i = start; i < end; i++) {
            long off = (long) i << 3;
            double va = a.get(DOUBLE_LE, off);
            double vb = b.get(DOUBLE_LE, off);
            double vc = c.get(DOUBLE_LE, off);
            double vd = d.get(DOUBLE_LE, off);
            double t1 = (va * 1.15 + vb * 0.85) - (vc * 0.42 + vd * 0.18);
            double t2 = (va + vb) - vc * 0.25;
            double t3 = vd * 2.5 - va * 0.3;
            out.set(DOUBLE_LE, off, (t1 * t2 + t3) * 0.5);
        }
    }

    // 2. Explicit Panama Vector API (SPECIES_PREFERRED = 512-bit AVX-512 on Sapphire Rapids)
    static void evalChunkVectorApi(MemorySegment a, MemorySegment b, MemorySegment c, MemorySegment d,
                                   MemorySegment out, int start, int len) {
        int vlen = SPECIES.length();
        int end = start + len;
        int i = start;
        for (; i <= end - vlen; i += vlen) {
            long off = (long) i << 3;
            DoubleVector va = DoubleVector.fromMemorySegment(SPECIES, a, off, ByteOrder.LITTLE_ENDIAN);
            DoubleVector vb = DoubleVector.fromMemorySegment(SPECIES, b, off, ByteOrder.LITTLE_ENDIAN);
            DoubleVector vc = DoubleVector.fromMemorySegment(SPECIES, c, off, ByteOrder.LITTLE_ENDIAN);
            DoubleVector vd = DoubleVector.fromMemorySegment(SPECIES, d, off, ByteOrder.LITTLE_ENDIAN);

            DoubleVector p1 = va.mul(1.15).add(vb.mul(0.85));
            DoubleVector p2 = vc.mul(0.42).add(vd.mul(0.18));
            DoubleVector t1 = p1.sub(p2);
            DoubleVector t2 = va.add(vb).sub(vc.mul(0.25));
            DoubleVector t3 = vd.mul(2.5).sub(va.mul(0.3));
            DoubleVector res = t1.mul(t2).add(t3).mul(0.5);
            res.intoMemorySegment(out, off, ByteOrder.LITTLE_ENDIAN);
        }
        for (; i < end; i++) {
            long off = (long) i << 3;
            double va = a.get(DOUBLE_LE, off);
            double vb = b.get(DOUBLE_LE, off);
            double vc = c.get(DOUBLE_LE, off);
            double vd = d.get(DOUBLE_LE, off);
            double t1 = (va * 1.15 + vb * 0.85) - (vc * 0.42 + vd * 0.18);
            double t2 = (va + vb) - vc * 0.25;
            double t3 = vd * 2.5 - va * 0.3;
            out.set(DOUBLE_LE, off, (t1 * t2 + t3) * 0.5);
        }
    }

    @FunctionalInterface
    interface Kernel {
        void eval(MemorySegment a, MemorySegment b, MemorySegment c, MemorySegment d, MemorySegment out, int start, int len);
    }

    static void bench(String label, MemorySegment a, MemorySegment b, MemorySegment c, MemorySegment d,
                      MemorySegment out, Kernel k) {
        for (int w = 0; w < WARMUP; w++) {
            for (int off = 0; off < NUM_ROWS; off += BATCH_SIZE) {
                k.eval(a, b, c, d, out, off, Math.min(BATCH_SIZE, NUM_ROWS - off));
            }
        }
        double[] times = new double[TRIALS];
        for (int t = 0; t < TRIALS; t++) {
            long t0 = System.nanoTime();
            for (int off = 0; off < NUM_ROWS; off += BATCH_SIZE) {
                k.eval(a, b, c, d, out, off, Math.min(BATCH_SIZE, NUM_ROWS - off));
            }
            times[t] = (System.nanoTime() - t0) / 1e6;
        }
        double sum = 0.0;
        for (int i = 0; i < NUM_ROWS; i++) {
            sum += out.get(DOUBLE_LE, (long) i << 3);
        }
        Arrays.sort(times);
        double med = (times[TRIALS / 2 - 1] + times[TRIALS / 2]) * 0.5;
        double mean = 0;
        for (double v : times) mean += v;
        mean /= TRIALS;
        double var = 0;
        for (double v : times) var += (v - mean) * (v - mean);
        double sd = Math.sqrt(var / (TRIALS - 1));
        double ci95 = 1.96 * sd / Math.sqrt(TRIALS);
        double mrows = (NUM_ROWS / (med / 1e3)) / 1e6;
        System.out.printf("%-44s | Med: %6.2f ms | Mean: %6.2f +/- %4.2f ms | SD: %4.2f ms | %6.1fM rows/s | sum=%.4f%n",
                label, med, mean, ci95, sd, mrows, sum);
    }

    public static void main(String[] args) {
        System.out.printf("Java %s | SPECIES_PREFERRED = %s (%d-bit, %d lanes)%n",
                System.getProperty("java.version"), SPECIES, SPECIES.vectorBitSize(), SPECIES.length());
        try (Arena arena = Arena.ofConfined()) {
            long bytes = (long) NUM_ROWS * 8L;
            MemorySegment a = arena.allocate(bytes, 64);
            MemorySegment b = arena.allocate(bytes, 64);
            MemorySegment c = arena.allocate(bytes, 64);
            MemorySegment d = arena.allocate(bytes, 64);
            MemorySegment out = arena.allocate(bytes, 64);

            for (int i = 0; i < NUM_ROWS; i++) {
                long off = (long) i << 3;
                a.set(DOUBLE_LE, off, nextF64() * 100.0 + 1.0);
                b.set(DOUBLE_LE, off, nextF64() * 100.0 + 1.0);
                c.set(DOUBLE_LE, off, nextF64() * 50.0 + 1.0);
                d.set(DOUBLE_LE, off, nextF64() * 20.0 + 1.0);
            }

            bench("Java 25 C2 Auto-Vec (MemorySegment, UseAVX=3)", a, b, c, d, out, SimdShowdownBench::evalChunkAutoVec);
            bench("Java 25 Panama Vector API (512-bit zmm)", a, b, c, d, out, SimdShowdownBench::evalChunkVectorApi);
        }
    }
}
