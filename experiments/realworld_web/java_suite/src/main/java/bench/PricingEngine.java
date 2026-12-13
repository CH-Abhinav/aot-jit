package bench;

import java.lang.classfile.ClassFile;
import java.lang.constant.ClassDesc;
import java.lang.constant.MethodTypeDesc;
import java.lang.invoke.MethodHandles;

import static java.lang.constant.ConstantDescs.*;

/**
 * Real-World Part 2B: Compute-heavy 200-op dynamic tenant pricing rule
 * evaluated over a 200-row SQLite HTML dashboard (40,000 rule ops/request).
 */
public class PricingEngine {

    public static final int NUM_OPS = 200;
    public static final double[] CONSTS = new double[NUM_OPS];
    public static final int[] OPS = new int[NUM_OPS];

    static {
        long s = 0x5555AAAA12349876L;
        for (int k = 0; k < NUM_OPS; k++) {
            s += 0x9e3779b97f4a7c15L;
            long z = s;
            z = (z ^ (z >>> 30)) * 0xbf58476d1ce4e5b9L;
            z = (z ^ (z >>> 27)) * 0x94d049bb133111ebL;
            long r = z ^ (z >>> 31);
            // Keep constants close to 1.0 so 200 ops never overflow
            CONSTS[k] = 0.98 + ((r >>> 11) * (1.0 / (1L << 53))) * 0.04; // [0.98, 1.02]
            int op = (int) (Long.remainderUnsigned(r, 3)); // 0=ADD, 1=SUB, 2=MUL
            int useConst = (op == 2) ? 1 : (int) (r & 1L);
            int dst = k & 3;
            int src1 = (int) ((r >>> 3) & 3L);
            int src2 = (int) ((r >>> 5) & 3L);
            OPS[k] = op | (dst << 2) | (src1 << 4) | (src2 << 6) | (k << 8) | (useConst << 16);
        }
    }

    public interface JitPricer {
        double priceOne(double price, double stock, double rating);
    }

    private static final JitPricer C2_PRICER = compileC2Pricer();

    private static JitPricer compileC2Pricer() {
        ClassDesc thisClass = ClassDesc.of("bench.CompiledPricer200_C2");
        ClassDesc iface = ClassDesc.of(JitPricer.class.getName());
        MethodTypeDesc mtd = MethodTypeDesc.of(CD_double, CD_double, CD_double, CD_double);

        byte[] bytes = ClassFile.of().build(thisClass, cb -> {
            cb.withFlags(ClassFile.ACC_PUBLIC | ClassFile.ACC_FINAL);
            cb.withInterfaceSymbols(iface);
            cb.withMethodBody(INIT_NAME, MTD_void, ClassFile.ACC_PUBLIC, mb -> {
                mb.aload(0);
                mb.invokespecial(CD_Object, INIT_NAME, MTD_void);
                mb.return_();
            });
            cb.withMethodBody("priceOne", mtd, ClassFile.ACC_PUBLIC | ClassFile.ACC_FINAL, mb -> {
                mb.dconst_1().dstore(7);
                for (int k = 0; k < NUM_OPS; k++) {
                    int ins = OPS[k];
                    int op = ins & 3;
                    int dst = (ins >>> 2) & 3;
                    int src1 = (ins >>> 4) & 3;
                    boolean useConst = (ins & (1 << 16)) != 0;
                    mb.dload(1 + src1 * 2);
                    if (useConst) {
                        mb.loadConstant(CONSTS[k]);
                    } else {
                        int src2 = (ins >>> 6) & 3;
                        mb.dload(1 + src2 * 2);
                    }
                    if (op == 0) mb.dadd();
                    else if (op == 1) mb.dsub();
                    else mb.dmul();
                    mb.dstore(1 + dst * 2);
                }
                mb.dload(1)
                  .dload(3).loadConstant(0.01).dmul().dadd()
                  .dload(5).loadConstant(0.1).dmul().dadd()
                  .dload(7).loadConstant(0.05).dmul().dadd()
                  .dreturn();
            });
        });

        try {
            var hidden = MethodHandles.lookup().defineHiddenClass(bytes, true);
            JitPricer p = (JitPricer) hidden.lookupClass().getDeclaredConstructor().newInstance();
            double acc = 0;
            for (int i = 0; i < 60_000; i++) {
                acc += p.priceOne(10.0 + (i & 63), 50.0, 4.5);
            }
            if (Double.isNaN(acc)) System.out.println(acc);
            return p;
        } catch (Throwable t) {
            throw new RuntimeException(t);
        }
    }

    /** Dynamic AOT/interpreted 200-op rule evaluator (No ClassFile JIT). */
    public static double evalStaticOne(double price, double stock, double rating) {
        double r0 = price, r1 = stock, r2 = rating, r3 = 1.0;
        for (int k = 0; k < NUM_OPS; k++) {
            int ins = OPS[k];
            int op = ins & 3;
            int dst = (ins >>> 2) & 3;
            int src1 = (ins >>> 4) & 3;
            double lhs = switch (src1) { case 0 -> r0; case 1 -> r1; case 2 -> r2; default -> r3; };
            double rhs;
            if ((ins & (1 << 16)) != 0) {
                rhs = CONSTS[k];
            } else {
                int src2 = (ins >>> 6) & 3;
                rhs = switch (src2) { case 0 -> r0; case 1 -> r1; case 2 -> r2; default -> r3; };
            }
            double res = (op == 0) ? (lhs + rhs) : (op == 1) ? (lhs - rhs) : (lhs * rhs);
            switch (dst) { case 0 -> r0 = res; case 1 -> r1 = res; case 2 -> r2 = res; default -> r3 = res; }
        }
        return r0 + r1 * 0.01 + r2 * 0.1 + r3 * 0.05;
    }

    public static double evalC2One(double price, double stock, double rating) {
        return C2_PRICER.priceOne(price, stock, rating);
    }

    public static String renderHtml(int dashId, long[] ids, double[] prices, int[] stocks, double[] ratings, int count, boolean useC2) {
        StringBuilder sb = new StringBuilder(16384);
        sb.append("<!doctype html><html><body><h1>Dashboard ").append(dashId).append("</h1><ul>");
        for (int i = 0; i < count; i++) {
            double fp = useC2
                    ? C2_PRICER.priceOne(prices[i], (double) stocks[i], ratings[i])
                    : evalStaticOne(prices[i], (double) stocks[i], ratings[i]);
            long cents = Math.round(fp * 100.0);
            long whole = cents / 100;
            long frac = Math.abs(cents % 100);
            sb.append("<li data-id=\"").append(ids[i]).append("\">Item #").append(ids[i])
              .append(" | $").append(whole).append('.');
            if (frac < 10) sb.append('0');
            sb.append(frac).append(" | stock=").append(stocks[i]).append("</li>");
        }
        sb.append("</ul></body></html>");
        return sb.toString();
    }

    public static byte[] jniRenderStatic(int dashId, long[] ids, double[] prices, int[] stocks, double[] ratings, int count) {
        return renderHtml(dashId, ids, prices, stocks, ratings, count, false).getBytes(java.nio.charset.StandardCharsets.UTF_8);
    }

    public static byte[] jniRenderC2(int dashId, long[] ids, double[] prices, int[] stocks, double[] ratings, int count) {
        return renderHtml(dashId, ids, prices, stocks, ratings, count, true).getBytes(java.nio.charset.StandardCharsets.UTF_8);
    }
}
