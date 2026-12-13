package bench;

import io.javalin.Javalin;

import java.lang.foreign.*;
import java.lang.invoke.MethodHandle;
import java.nio.file.Path;
import java.sql.*;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.locks.ReentrantLock;

public class JavalinServer {

    static final int DASH_ROWS = 200;
    static final long HTML_BUF_CAP = 32768L;

    public static void main(String[] args) throws Throwable {
        String mode = args.length > 0 ? args[0] : "pure_java";
        String defaultDb = Path.of(System.getProperty("java.io.tmpdir"), "store_bench.db").toString();
        String defaultLib = Path.of("..", "rust_suite", "target", "release", System.mapLibraryName("website_core")).toString();
        String dbPath = args.length > 1 ? args[1] : defaultDb;
        String libPath = args.length > 2 ? args[2] : defaultLib;
        int port = args.length > 3 ? Integer.parseInt(args[3]) : 18085;

        PricingEngine.evalC2One(10.0, 50.0, 4.5);

        if (mode.equals("pure_java")) {
            runPureJava(dbPath, port);
        } else {
            runJavaToRust(mode, dbPath, libPath, port);
        }
    }

    static Connection openSqlite(String dbPath, boolean readOnly) throws SQLException {
        Connection conn = DriverManager.getConnection("jdbc:sqlite:" + dbPath);
        try (Statement st = conn.createStatement()) {
            st.execute("PRAGMA journal_mode=WAL;");
            st.execute("PRAGMA synchronous=NORMAL;");
            st.execute("PRAGMA busy_timeout=5000;");
            st.execute("PRAGMA temp_store=MEMORY;");
            st.execute("PRAGMA mmap_size=268435456;");
            if (readOnly) {
                st.execute("PRAGMA query_only=ON;");
            }
        }
        return conn;
    }

    static class ReaderConn {
        final Connection conn;
        final PreparedStatement selectDash;
        ReaderConn(String dbPath) throws SQLException {
            this.conn = openSqlite(dbPath, true);
            this.selectDash = conn.prepareStatement(
                    "SELECT id, price, stock, rating FROM products WHERE category_id >= ? AND category_id <= ? ORDER BY id LIMIT 200");
        }
    }

    static void runPureJava(String dbPath, int port) throws Exception {
        int poolSize = 4;
        ArrayBlockingQueue<ReaderConn> readPool = new ArrayBlockingQueue<>(poolSize);
        for (int i = 0; i < poolSize; i++) {
            readPool.add(new ReaderConn(dbPath));
        }
        Connection writeConn = openSqlite(dbPath, false);
        PreparedStatement buyStmt = writeConn.prepareStatement(
                "UPDATE products SET stock = stock - 1, views = views + 1 WHERE id = ?");
        ReentrantLock writeLock = new ReentrantLock();

        Javalin app = Javalin.create(cfg -> {
            cfg.useVirtualThreads = true;
            cfg.showJavalinBanner = false;
            cfg.jetty.modifyHttpConfiguration(hc -> hc.setOutputBufferSize(65536));
        });

        app.get("/cat/{id}", ctx -> {
            int dashId = Integer.parseInt(ctx.pathParam("id"));
            int c1 = ((dashId - 1) % 196) + 1;
            int c2 = c1 + 3;
            long[] ids = new long[DASH_ROWS];
            double[] prices = new double[DASH_ROWS];
            int[] stocks = new int[DASH_ROWS];
            double[] ratings = new double[DASH_ROWS];
            int count = 0;

            ReaderConn rc = readPool.take();
            try {
                rc.selectDash.setInt(1, c1);
                rc.selectDash.setInt(2, c2);
                try (ResultSet rs = rc.selectDash.executeQuery()) {
                    while (rs.next() && count < DASH_ROWS) {
                        ids[count] = rs.getLong(1);
                        prices[count] = rs.getDouble(2);
                        stocks[count] = rs.getInt(3);
                        ratings[count] = rs.getDouble(4);
                        count++;
                    }
                }
            } finally {
                readPool.put(rc);
            }

            String html = PricingEngine.renderHtml(dashId, ids, prices, stocks, ratings, count, false);
            ctx.contentType("text/html; charset=utf-8").result(html);
        });

        app.post("/buy/{id}", ctx -> {
            int itemId = Integer.parseInt(ctx.pathParam("id"));
            writeLock.lock();
            try {
                buyStmt.setInt(1, itemId);
                buyStmt.executeUpdate();
            } finally {
                writeLock.unlock();
            }
            ctx.contentType("application/json").result("{\"ok\":true,\"id\":" + itemId + "}");
        });

        app.start("127.0.0.1", port);
        System.out.println("READY pure_java on port " + port);
        System.out.flush();
        Thread.currentThread().join();
    }

    static void runJavaToRust(String mode, String dbPath, String libPath, int port) throws Throwable {
        Arena globalArena = Arena.ofShared();
        Linker linker = Linker.nativeLinker();
        SymbolLookup lib = SymbolLookup.libraryLookup(libPath, globalArena);

        MethodHandle coreInit = linker.downcallHandle(
                lib.find("core_init").orElseThrow(),
                FunctionDescriptor.of(ValueLayout.JAVA_INT, ValueLayout.ADDRESS));
        MethodHandle coreRenderAot = linker.downcallHandle(
                lib.find("core_render_cat_aot").orElseThrow(),
                FunctionDescriptor.of(ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG));
        MethodHandle coreRenderCranelift = linker.downcallHandle(
                lib.find("core_render_cat_cranelift").orElseThrow(),
                FunctionDescriptor.of(ValueLayout.JAVA_INT, ValueLayout.JAVA_INT, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG));
        MethodHandle coreGetRows = linker.downcallHandle(
                lib.find("core_get_cat_rows").orElseThrow(),
                FunctionDescriptor.of(ValueLayout.JAVA_INT, ValueLayout.JAVA_INT,
                        ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS));
        MethodHandle coreBuy = linker.downcallHandle(
                lib.find("core_buy_item").orElseThrow(),
                FunctionDescriptor.of(ValueLayout.JAVA_INT, ValueLayout.JAVA_INT));

        MemorySegment pathSeg = globalArena.allocateFrom(dbPath);
        int rc = (int) coreInit.invokeExact(pathSeg);
        if (rc != 0) throw new RuntimeException("core_init failed: " + rc);

        int scratchCount = 64;
        ArrayBlockingQueue<MemorySegment> htmlBufs = new ArrayBlockingQueue<>(scratchCount);
        for (int i = 0; i < scratchCount; i++) {
            htmlBufs.add(globalArena.allocate(HTML_BUF_CAP));
        }

        record RowScratch(MemorySegment ids, MemorySegment prices, MemorySegment stocks, MemorySegment ratings) {}
        ArrayBlockingQueue<RowScratch> rowBufs = new ArrayBlockingQueue<>(scratchCount);
        for (int i = 0; i < scratchCount; i++) {
            rowBufs.add(new RowScratch(
                    globalArena.allocate(ValueLayout.JAVA_LONG, DASH_ROWS),
                    globalArena.allocate(ValueLayout.JAVA_DOUBLE, DASH_ROWS),
                    globalArena.allocate(ValueLayout.JAVA_INT, DASH_ROWS),
                    globalArena.allocate(ValueLayout.JAVA_DOUBLE, DASH_ROWS)
            ));
        }

        Javalin app = Javalin.create(cfg -> {
            cfg.useVirtualThreads = true;
            cfg.showJavalinBanner = false;
            cfg.jetty.modifyHttpConfiguration(hc -> hc.setOutputBufferSize(65536));
        });

        app.get("/cat/{id}", ctx -> {
            int dashId = Integer.parseInt(ctx.pathParam("id"));
            if (mode.equals("java_c2_to_rust_sqlite")) {
                RowScratch rs = rowBufs.take();
                long[] ids = new long[DASH_ROWS];
                double[] prices = new double[DASH_ROWS];
                int[] stocks = new int[DASH_ROWS];
                double[] ratings = new double[DASH_ROWS];
                int count;
                try {
                    count = (int) coreGetRows.invokeExact(dashId, rs.ids(), rs.prices(), rs.stocks(), rs.ratings());
                    MemorySegment.copy(rs.ids(), ValueLayout.JAVA_LONG, 0, ids, 0, count);
                    MemorySegment.copy(rs.prices(), ValueLayout.JAVA_DOUBLE, 0, prices, 0, count);
                    MemorySegment.copy(rs.stocks(), ValueLayout.JAVA_INT, 0, stocks, 0, count);
                    MemorySegment.copy(rs.ratings(), ValueLayout.JAVA_DOUBLE, 0, ratings, 0, count);
                } catch (Throwable t) {
                    throw new RuntimeException(t);
                } finally {
                    rowBufs.put(rs);
                }
                String html = PricingEngine.renderHtml(dashId, ids, prices, stocks, ratings, count, true);
                ctx.contentType("text/html; charset=utf-8").result(html);
            } else {
                MemorySegment buf = htmlBufs.take();
                byte[] out;
                try {
                    int n = mode.equals("java_to_rust_cranelift")
                            ? (int) coreRenderCranelift.invokeExact(dashId, buf, HTML_BUF_CAP)
                            : (int) coreRenderAot.invokeExact(dashId, buf, HTML_BUF_CAP);
                    out = buf.asSlice(0, n).toArray(ValueLayout.JAVA_BYTE);
                } catch (Throwable t) {
                    throw new RuntimeException(t);
                } finally {
                    htmlBufs.put(buf);
                }
                ctx.contentType("text/html; charset=utf-8").result(out);
            }
        });

        app.post("/buy/{id}", ctx -> {
            int itemId = Integer.parseInt(ctx.pathParam("id"));
            int ok;
            try { ok = (int) coreBuy.invokeExact(itemId); } catch (Throwable t) { throw new RuntimeException(t); }
            if (ok != 0) {
                ctx.status(500).result("{\"ok\":false}");
            } else {
                ctx.contentType("application/json").result("{\"ok\":true,\"id\":" + itemId + "}");
            }
        });

        app.start("127.0.0.1", port);
        System.out.println("READY " + mode + " on port " + port);
        System.out.flush();
        Thread.currentThread().join();
    }
}
