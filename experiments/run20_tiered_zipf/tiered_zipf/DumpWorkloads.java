import java.io.*;
import java.nio.*;
import java.nio.file.*;
import java.util.*;

public class DumpWorkloads {
    static void dump(String path, int numRules, int numReqs, int batchLen, int numRows, double zipfS, boolean uniform, long seed) throws IOException {
        int[] reqRules = new int[numReqs];
        int[] reqStarts = new int[numReqs];
        SplittableRandom rng = new SplittableRandom(seed);
        int maxStart = numRows - batchLen;
        if (uniform) {
            for (int i = 0; i < numReqs; i++) {
                reqRules[i] = rng.nextInt(numRules);
                reqStarts[i] = rng.nextInt(maxStart);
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
                reqRules[i] = perm[idx];
                reqStarts[i] = rng.nextInt(maxStart);
            }
        }
        ByteBuffer bb = ByteBuffer.allocate(12 + numReqs * 8).order(ByteOrder.LITTLE_ENDIAN);
        bb.putInt(numRules);
        bb.putInt(numReqs);
        bb.putInt(batchLen);
        for (int i = 0; i < numReqs; i++) bb.putInt(reqRules[i]);
        for (int i = 0; i < numReqs; i++) bb.putInt(reqStarts[i]);
        Files.write(Path.of(path), bb.array());
    }

    public static void main(String[] args) throws Exception {
        int numRows = 65_536;
        String envDir = System.getenv("RUN20_DATA_DIR");
        Path outDir = (envDir != null && !envDir.isBlank())
                ? Path.of(envDir)
                : Path.of(System.getProperty("java.io.tmpdir"));
        Files.createDirectories(outDir);
        dump(outDir.resolve("run20_wl_0.bin").toString(), 2000, 200_000, 512, numRows, 1.25, false, 202L);
        dump(outDir.resolve("run20_wl_1.bin").toString(), 2000, 60_000, 2048, numRows, 1.25, false, 404L);
        dump(outDir.resolve("run20_wl_2.bin").toString(), 2000, 20_000, 8192, numRows, 1.25, false, 505L);
        dump(outDir.resolve("run20_wl_3.bin").toString(), 4000, 20_000, 512, numRows, 0.0, true, 303L);
        System.out.println("Dumped 4 workload binaries to " + outDir + File.separator + "run20_wl_*.bin");
    }
}
