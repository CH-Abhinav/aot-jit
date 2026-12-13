import java.util.Arrays;

public class PgoDeoptBench {
    static final int BATCH_LEN = 10_000;
    static final int MONO_BATCHES = 1000;
    static final int BI_BATCHES = 500;
    static final int MEGA_BATCHES = 500;
    static final int TOTAL_BATCHES = MONO_BATCHES + BI_BATCHES + MEGA_BATCHES;

    interface Op {
        double apply(double x);
    }

    static final class Op0 implements Op { public double apply(double x) { return x * 1.15 + 3.25; } }
    static final class Op1 implements Op { public double apply(double x) { return x * 0.85 - 1.75; } }
    static final class Op2 implements Op { public double apply(double x) { return x * 1.05 + 0.50; } }
    static final class Op3 implements Op { public double apply(double x) { return x * 0.95 + 2.10; } }
    static final class Op4 implements Op { public double apply(double x) { return x * 1.25 - 4.00; } }
    static final class Op5 implements Op { public double apply(double x) { return x * 0.75 + 5.50; } }
    static final class Op6 implements Op { public double apply(double x) { return x * 1.10 - 0.90; } }
    static final class Op7 implements Op { public double apply(double x) { return x * 0.90 + 1.25; } }

    static double evalBatch(double[] vals, Op[] ops) {
        double sum = 0.0;
        for (int i = 0; i < vals.length; i++) {
            sum += ops[i].apply(vals[i]);
        }
        return sum;
    }

    static void summarize(String label, double[] lats, int from, int to) {
        double[] slice = Arrays.copyOfRange(lats, from, to);
        Arrays.sort(slice);
        int n = slice.length;
        System.out.printf("%-32s | P50: %7.2f us | P99: %7.2f us | Max: %8.2f us%n",
                label, slice[n / 2], slice[(int) (n * 0.99)], slice[n - 1]);
    }

    public static void main(String[] args) {
        double[] vals = new double[BATCH_LEN];
        for (int i = 0; i < BATCH_LEN; i++) {
            vals[i] = ((i * 37) % 1000) * 0.1 + 1.0;
        }

        Op[] all = { new Op0(), new Op1(), new Op2(), new Op3(), new Op4(), new Op5(), new Op6(), new Op7() };
        Op[] mono = new Op[BATCH_LEN];
        Op[] bi = new Op[BATCH_LEN];
        Op[] mega = new Op[BATCH_LEN];
        for (int i = 0; i < BATCH_LEN; i++) {
            mono[i] = all[0];
            bi[i] = all[i & 1];
            mega[i] = all[i & 7];
        }

        double[] lats = new double[TOTAL_BATCHES];
        double totalSum = 0.0;
        for (int b = 0; b < TOTAL_BATCHES; b++) {
            Op[] ops = (b < MONO_BATCHES) ? mono : (b < MONO_BATCHES + BI_BATCHES) ? bi : mega;
            long t0 = System.nanoTime();
            totalSum += evalBatch(vals, ops);
            lats[b] = (System.nanoTime() - t0) / 1e3;
        }

        System.out.printf("=== Run 21 (Java 25 HotSpot C2 Speculative PGO + Deopt, JDK %s) ===%n", System.getProperty("java.version"));
        System.out.printf("[Java 25 C2: interface Op[]] total_sum = %.4f%n", totalSum);
        summarize("  Phase 1: Monomorphic (100..999)", lats, 100, MONO_BATCHES);
        summarize("  Phase 2: Bimorphic  (1100..1499)", lats, MONO_BATCHES + 100, MONO_BATCHES + BI_BATCHES);
        summarize("  Phase 3: Megamorphic(1600..1999)", lats, MONO_BATCHES + BI_BATCHES + 100, TOTAL_BATCHES);
        System.out.printf("  Deopt spikes around Phase 1->2 (batches 999..1005): %.2f, [%.2f], %.2f, %.2f, %.2f, %.2f, %.2f us%n",
                lats[999], lats[1000], lats[1001], lats[1002], lats[1003], lats[1004], lats[1005]);
        System.out.printf("  Deopt spikes around Phase 2->3 (batches 1499..1505): %.2f, [%.2f], %.2f, %.2f, %.2f, %.2f, %.2f us%n",
                lats[1499], lats[1500], lats[1501], lats[1502], lats[1503], lats[1504], lats[1505]);
    }
}
