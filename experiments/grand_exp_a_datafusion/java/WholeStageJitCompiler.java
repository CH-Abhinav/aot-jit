import java.lang.classfile.*;
import java.lang.constant.*;
import java.lang.foreign.*;
import java.lang.invoke.*;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.*;

public final class WholeStageJitCompiler {

    public static final MemorySegment ALL_MEM =
        MemorySegment.ofAddress(0L).reinterpret(Long.MAX_VALUE);

    public static final ValueLayout.OfDouble F64 = ValueLayout.JAVA_DOUBLE_UNALIGNED;
    public static final ValueLayout.OfLong I64 = ValueLayout.JAVA_LONG_UNALIGNED;
    public static final ValueLayout.OfInt I32 = ValueLayout.JAVA_INT_UNALIGNED;
    public static final ValueLayout.OfByte U8 = ValueLayout.JAVA_BYTE;

    private static final ClassDesc CD_COMPILER = ClassDesc.of("WholeStageJitCompiler");
    private static final ClassDesc CD_KERNEL = ClassDesc.of("CompiledKernel");
    private static final ClassDesc CD_MEMSEG = ClassDesc.of("java.lang.foreign.MemorySegment");
    private static final ClassDesc CD_OF_DOUBLE = ClassDesc.of("java.lang.foreign.ValueLayout$OfDouble");
    private static final ClassDesc CD_OF_LONG = ClassDesc.of("java.lang.foreign.ValueLayout$OfLong");
    private static final ClassDesc CD_OF_INT = ClassDesc.of("java.lang.foreign.ValueLayout$OfInt");
    private static final ClassDesc CD_OF_BYTE = ClassDesc.of("java.lang.foreign.ValueLayout$OfByte");
    private static final ClassDesc CD_OBJECT = ConstantDescs.CD_Object;

    private static final MethodTypeDesc MTD_GET_F64 = MethodTypeDesc.of(ConstantDescs.CD_double, CD_OF_DOUBLE, ConstantDescs.CD_long);
    private static final MethodTypeDesc MTD_SET_F64 = MethodTypeDesc.of(ConstantDescs.CD_void, CD_OF_DOUBLE, ConstantDescs.CD_long, ConstantDescs.CD_double);
    private static final MethodTypeDesc MTD_GET_I64 = MethodTypeDesc.of(ConstantDescs.CD_long, CD_OF_LONG, ConstantDescs.CD_long);
    private static final MethodTypeDesc MTD_SET_I64 = MethodTypeDesc.of(ConstantDescs.CD_void, CD_OF_LONG, ConstantDescs.CD_long, ConstantDescs.CD_long);
    private static final MethodTypeDesc MTD_GET_I32 = MethodTypeDesc.of(ConstantDescs.CD_int, CD_OF_INT, ConstantDescs.CD_long);
    private static final MethodTypeDesc MTD_SET_I32 = MethodTypeDesc.of(ConstantDescs.CD_void, CD_OF_INT, ConstantDescs.CD_long, ConstantDescs.CD_int);
    private static final MethodTypeDesc MTD_GET_U8 = MethodTypeDesc.of(ConstantDescs.CD_byte, CD_OF_BYTE, ConstantDescs.CD_long);

    private static final MethodTypeDesc MTD_EXECUTE = MethodTypeDesc.of(
        ConstantDescs.CD_int,
        ConstantDescs.CD_int,   // numRows
        ConstantDescs.CD_long,  // colDescPtr
        ConstantDescs.CD_long,  // htKeysPtr
        ConstantDescs.CD_long,  // htGidsPtr
        ConstantDescs.CD_long,  // accPtr
        ConstantDescs.CD_long,  // statePtr
        ConstantDescs.CD_int    // anyNulls
    );

    private static final MethodTypeDesc MTD_HELPER_RUN = MethodTypeDesc.of(
        ConstantDescs.CD_int,
        ConstantDescs.CD_int,   // numRows
        ConstantDescs.CD_long,  // colDescPtr
        ConstantDescs.CD_long,  // htKeysPtr
        ConstantDescs.CD_long,  // htGidsPtr
        ConstantDescs.CD_long,  // accPtr
        ConstantDescs.CD_long   // statePtr
    );

    private static final class Expr {
        int tag;
        int colIdx;
        int op;
        double f64Val;
        long i64Val;
        long hiVal;
        int i32Val;
        Expr left;
        Expr right;
        List<Expr> conds;
        List<Expr> thens;
        Expr elseExpr;
    }

    private static final class AggSpec {
        int kind; // 0=SumF64, 1=SumI64, 2=AvgF64, 3=CountAll, 4=CountExpr
        int accOffsetU64;
        long colMask;
        Expr expr;
    }

    private static final class PipelineIR {
        int numCols;
        int[] colTypes;
        boolean hasFilter;
        Expr filterExpr;
        long filterColMask;
        int numGroupKeys;
        int[] groupColIdx;
        int[] groupColType;
        int numAggs;
        AggSpec[] aggs;
        int accStrideU64;
    }

    private static Expr parseExpr(ByteBuffer buf) {
        Expr e = new Expr();
        e.tag = buf.get() & 0xFF;
        switch (e.tag) {
            case 1, 2, 3 -> e.colIdx = buf.getInt();
            case 4 -> e.f64Val = buf.getDouble();
            case 5 -> e.i64Val = buf.getLong();
            case 6 -> e.i32Val = buf.getInt();
            case 7, 8, 9, 10, 11 -> {
                e.op = buf.get() & 0xFF;
                e.left = parseExpr(buf);
                e.right = parseExpr(buf);
            }
            case 12 -> {
                e.op = buf.get() & 0xFF; // 0 = eq, 1 = neq
                e.colIdx = buf.getInt();
                e.i64Val = buf.getLong(); // lo
                e.hiVal = buf.getLong();  // hi
            }
            case 13, 14 -> {
                e.left = parseExpr(buf);
                e.right = parseExpr(buf);
            }
            case 15, 16, 17 -> e.left = parseExpr(buf);
            case 18, 19 -> {
                int n = buf.getInt();
                e.conds = new ArrayList<>(n);
                e.thens = new ArrayList<>(n);
                for (int i = 0; i < n; i++) {
                    e.conds.add(parseExpr(buf));
                    e.thens.add(parseExpr(buf));
                }
                e.elseExpr = parseExpr(buf);
            }
            default -> throw new IllegalArgumentException("Unknown Expr tag: " + e.tag);
        }
        return e;
    }

    private static PipelineIR parseIR(byte[] bytes) {
        ByteBuffer buf = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN);
        PipelineIR ir = new PipelineIR();
        ir.numCols = buf.getInt();
        ir.colTypes = new int[ir.numCols];
        for (int i = 0; i < ir.numCols; i++) {
            ir.colTypes[i] = buf.get() & 0xFF;
        }
        ir.hasFilter = (buf.get() != 0);
        if (ir.hasFilter) {
            ir.filterExpr = parseExpr(buf);
            ir.filterColMask = buf.getLong();
        }
        ir.numGroupKeys = buf.getInt();
        ir.groupColIdx = new int[ir.numGroupKeys];
        ir.groupColType = new int[ir.numGroupKeys];
        for (int i = 0; i < ir.numGroupKeys; i++) {
            ir.groupColIdx[i] = buf.getInt();
            ir.groupColType[i] = buf.get() & 0xFF;
        }
        ir.numAggs = buf.getInt();
        ir.aggs = new AggSpec[ir.numAggs];
        for (int i = 0; i < ir.numAggs; i++) {
            AggSpec a = new AggSpec();
            a.kind = buf.get() & 0xFF;
            a.accOffsetU64 = buf.getInt();
            a.colMask = buf.getLong();
            if (a.kind != 3) {
                a.expr = parseExpr(buf);
            }
            ir.aggs[i] = a;
        }
        ir.accStrideU64 = buf.getInt();
        return ir;
    }

    private static long lastEmitNanos = 0;

    public static long getLastEmitNanos() {
        return lastEmitNanos;
    }

    public static CompiledKernel compile(byte[] irBytes) throws Throwable {
        long t0 = System.nanoTime();
        PipelineIR ir = parseIR(irBytes);
        ClassDesc selfDesc = ClassDesc.of("GeneratedWholeStageKernel");

        byte[] classBytes = ClassFile.of().build(selfDesc, cb -> {
            cb.withFlags(ClassFile.ACC_PUBLIC | ClassFile.ACC_FINAL);
            cb.withSuperclass(CD_OBJECT);
            cb.withInterfaceSymbols(CD_KERNEL);

            // Default constructor
            cb.withMethodBody(ConstantDescs.INIT_NAME, ConstantDescs.MTD_void, ClassFile.ACC_PUBLIC, mb -> {
                mb.aload(0);
                mb.invokespecial(CD_OBJECT, ConstantDescs.INIT_NAME, ConstantDescs.MTD_void);
                mb.return_();
            });

            // executeBatch dispatches to fast (non-null) or nullable specialized loop
            cb.withMethodBody("executeBatch", MTD_EXECUTE, ClassFile.ACC_PUBLIC, mb -> {
                // slots: 0=this, 1=numRows(I), 2-3=colDescPtr(J), 4-5=htKeysPtr(J), 6-7=htGidsPtr(J), 8-9=accPtr(J), 10-11=statePtr(J), 12=anyNulls(I)
                Label nullableLbl = mb.newLabel();
                mb.iload(12);
                mb.ifne(nullableLbl);
                mb.iload(1);
                mb.lload(2);
                mb.lload(4);
                mb.lload(6);
                mb.lload(8);
                mb.lload(10);
                mb.invokestatic(selfDesc, "runFast", MTD_HELPER_RUN);
                mb.ireturn();

                mb.labelBinding(nullableLbl);
                mb.iload(1);
                mb.lload(2);
                mb.lload(4);
                mb.lload(6);
                mb.lload(8);
                mb.lload(10);
                mb.invokestatic(selfDesc, "runNullable", MTD_HELPER_RUN);
                mb.ireturn();
            });

            // Emit specialized runFast (zero null checks inside hot loop!)
            cb.withMethodBody("runFast", MTD_HELPER_RUN, ClassFile.ACC_PRIVATE | ClassFile.ACC_STATIC, mb -> {
                emitLoop(mb, ir, false);
            });

            // Emit specialized runNullable (exact Arrow validity bitmap checks!)
            cb.withMethodBody("runNullable", MTD_HELPER_RUN, ClassFile.ACC_PRIVATE | ClassFile.ACC_STATIC, mb -> {
                emitLoop(mb, ir, true);
            });
        });

        MethodHandles.Lookup lookup = MethodHandles.lookup().defineHiddenClass(
            classBytes, true, MethodHandles.Lookup.ClassOption.NESTMATE
        );
        CompiledKernel kernel = (CompiledKernel) lookup.lookupClass().getDeclaredConstructor().newInstance();
        lastEmitNanos = System.nanoTime() - t0;
        return kernel;
    }

    private static void loadMem(CodeBuilder mb, int slotMem) {
        mb.aload(slotMem);
    }

    private static void emitGetF64(CodeBuilder mb, int slotMem) {
        // stack: [addr(J)] -> [val(D)]
        // need: [mem, F64, addr]
        // We'll push mem and F64 before addr whenever possible; helper for stack manipulation not needed if caller pushes mem & layout first.
    }

    private static void emitNullCheck(CodeBuilder mb, int slotMem, int slotRow, int nullPtrSlot, int nullOffSlot, Label onNull) {
        // If nullPtr != 0: check bit (row + nullOff)
        Label isValid = mb.newLabel();
        mb.lload(nullPtrSlot);
        mb.lconst_0();
        mb.lcmp();
        mb.ifeq(isValid);

        // bitIdx = (long)row + nullOff
        // byte = mem.get(U8, nullPtr + (bitIdx >>> 3))
        // if ((byte & (1 << (bitIdx & 7))) == 0) goto onNull
        mb.aload(slotMem);
        mb.getstatic(CD_COMPILER, "U8", CD_OF_BYTE);
        mb.lload(nullPtrSlot);
        mb.iload(slotRow);
        mb.i2l();
        mb.lload(nullOffSlot);
        mb.ladd();
        mb.iconst_3();
        mb.lushr();
        mb.ladd();
        mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_U8);
        mb.iconst_1();
        mb.iload(slotRow);
        mb.i2l();
        mb.lload(nullOffSlot);
        mb.ladd();
        mb.l2i();
        mb.bipush(7);
        mb.iand();
        mb.ishl();
        mb.iand();
        mb.ifeq(onNull);

        mb.labelBinding(isValid);
    }

    private static void emitMaskNullCheck(CodeBuilder mb, int slotMem, int slotRow, long colMask, int[] nullPtrSlots, int[] nullOffSlots, Label onNull) {
        for (int c = 0; c < nullPtrSlots.length; c++) {
            if (((colMask >>> c) & 1L) != 0L) {
                emitNullCheck(mb, slotMem, slotRow, nullPtrSlots[c], nullOffSlots[c], onNull);
            }
        }
    }

    private static void emitExpr(CodeBuilder mb, Expr e, int slotMem, int slotRow, int[] dataPtrSlots) {
        switch (e.tag) {
            case 1 -> { // ColF64
                mb.aload(slotMem);
                mb.getstatic(CD_COMPILER, "F64", CD_OF_DOUBLE);
                mb.lload(dataPtrSlots[e.colIdx]);
                mb.iload(slotRow);
                mb.i2l();
                mb.iconst_3();
                mb.lshl();
                mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_F64);
            }
            case 2 -> { // ColI64
                mb.aload(slotMem);
                mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(dataPtrSlots[e.colIdx]);
                mb.iload(slotRow);
                mb.i2l();
                mb.iconst_3();
                mb.lshl();
                mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
            }
            case 3 -> { // ColI32 / Date32
                mb.aload(slotMem);
                mb.getstatic(CD_COMPILER, "I32", CD_OF_INT);
                mb.lload(dataPtrSlots[e.colIdx]);
                mb.iload(slotRow);
                mb.i2l();
                mb.iconst_2();
                mb.lshl();
                mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I32);
            }
            case 4 -> mb.loadConstant(e.f64Val);
            case 5 -> mb.loadConstant(e.i64Val);
            case 6 -> mb.loadConstant(e.i32Val);
            case 7 -> { // BinOpF64
                emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots);
                emitExpr(mb, e.right, slotMem, slotRow, dataPtrSlots);
                switch (e.op) {
                    case 0 -> mb.dadd();
                    case 1 -> mb.dsub();
                    case 2 -> mb.dmul();
                    case 3 -> mb.ddiv();
                    default -> throw new IllegalArgumentException("Bad f64 op: " + e.op);
                }
            }
            case 8 -> { // BinOpI64
                emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots);
                emitExpr(mb, e.right, slotMem, slotRow, dataPtrSlots);
                switch (e.op) {
                    case 0 -> mb.ladd();
                    case 1 -> mb.lsub();
                    case 2 -> mb.lmul();
                    case 3 -> mb.ldiv();
                    default -> throw new IllegalArgumentException("Bad i64 op: " + e.op);
                }
            }
            case 9 -> { // CmpF64 -> int 0/1
                emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots);
                emitExpr(mb, e.right, slotMem, slotRow, dataPtrSlots);
                Label t = mb.newLabel();
                Label done = mb.newLabel();
                if (e.op == 2 || e.op == 3) mb.dcmpg(); else mb.dcmpl();
                switch (e.op) {
                    case 0 -> mb.ifeq(t);
                    case 1 -> mb.ifne(t);
                    case 2 -> mb.iflt(t);
                    case 3 -> mb.ifle(t);
                    case 4 -> mb.ifgt(t);
                    case 5 -> mb.ifge(t);
                    default -> throw new IllegalArgumentException("Bad cmp: " + e.op);
                }
                mb.iconst_0();
                mb.goto_(done);
                mb.labelBinding(t);
                mb.iconst_1();
                mb.labelBinding(done);
            }
            case 10 -> { // CmpI64 -> int 0/1
                emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots);
                emitExpr(mb, e.right, slotMem, slotRow, dataPtrSlots);
                Label t = mb.newLabel();
                Label done = mb.newLabel();
                mb.lcmp();
                switch (e.op) {
                    case 0 -> mb.ifeq(t);
                    case 1 -> mb.ifne(t);
                    case 2 -> mb.iflt(t);
                    case 3 -> mb.ifle(t);
                    case 4 -> mb.ifgt(t);
                    case 5 -> mb.ifge(t);
                    default -> throw new IllegalArgumentException("Bad cmp: " + e.op);
                }
                mb.iconst_0();
                mb.goto_(done);
                mb.labelBinding(t);
                mb.iconst_1();
                mb.labelBinding(done);
            }
            case 11 -> { // CmpI32 -> int 0/1
                emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots);
                emitExpr(mb, e.right, slotMem, slotRow, dataPtrSlots);
                Label t = mb.newLabel();
                Label done = mb.newLabel();
                switch (e.op) {
                    case 0 -> mb.if_icmpeq(t);
                    case 1 -> mb.if_icmpne(t);
                    case 2 -> mb.if_icmplt(t);
                    case 3 -> mb.if_icmple(t);
                    case 4 -> mb.if_icmpgt(t);
                    case 5 -> mb.if_icmpge(t);
                    default -> throw new IllegalArgumentException("Bad cmp: " + e.op);
                }
                mb.iconst_0();
                mb.goto_(done);
                mb.labelBinding(t);
                mb.iconst_1();
                mb.labelBinding(done);
            }
            case 12 -> { // CmpUtf8ViewLit: compare 16-byte view (lo, hi) against (e.i64Val, e.hiVal)
                Label notEq = mb.newLabel();
                Label done = mb.newLabel();
                // lo
                mb.aload(slotMem);
                mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(dataPtrSlots[e.colIdx]);
                mb.iload(slotRow);
                mb.i2l();
                mb.iconst_4();
                mb.lshl();
                mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.loadConstant(e.i64Val);
                mb.lcmp();
                mb.ifne(notEq);
                // hi
                mb.aload(slotMem);
                mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(dataPtrSlots[e.colIdx]);
                mb.iload(slotRow);
                mb.i2l();
                mb.iconst_4();
                mb.lshl();
                mb.ladd();
                mb.loadConstant(8L);
                mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.loadConstant(e.hiVal);
                mb.lcmp();
                mb.ifne(notEq);

                // equal!
                if (e.op == 0) mb.iconst_1(); else mb.iconst_0();
                mb.goto_(done);
                mb.labelBinding(notEq);
                if (e.op == 0) mb.iconst_0(); else mb.iconst_1();
                mb.labelBinding(done);
            }
            case 13 -> { // And (short-circuit)
                Label f = mb.newLabel();
                Label done = mb.newLabel();
                emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots);
                mb.ifeq(f);
                emitExpr(mb, e.right, slotMem, slotRow, dataPtrSlots);
                mb.ifeq(f);
                mb.iconst_1();
                mb.goto_(done);
                mb.labelBinding(f);
                mb.iconst_0();
                mb.labelBinding(done);
            }
            case 14 -> { // Or (short-circuit)
                Label t = mb.newLabel();
                Label done = mb.newLabel();
                emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots);
                mb.ifne(t);
                emitExpr(mb, e.right, slotMem, slotRow, dataPtrSlots);
                mb.ifne(t);
                mb.iconst_0();
                mb.goto_(done);
                mb.labelBinding(t);
                mb.iconst_1();
                mb.labelBinding(done);
            }
            case 15 -> { emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots); mb.i2d(); }
            case 16 -> { emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots); mb.l2d(); }
            case 17 -> { emitExpr(mb, e.left, slotMem, slotRow, dataPtrSlots); mb.i2l(); }
            case 18, 19 -> { // CaseI64 / CaseF64
                Label end = mb.newLabel();
                for (int i = 0; i < e.conds.size(); i++) {
                    Label next = mb.newLabel();
                    emitExpr(mb, e.conds.get(i), slotMem, slotRow, dataPtrSlots);
                    mb.ifeq(next);
                    emitExpr(mb, e.thens.get(i), slotMem, slotRow, dataPtrSlots);
                    mb.goto_(end);
                    mb.labelBinding(next);
                }
                emitExpr(mb, e.elseExpr, slotMem, slotRow, dataPtrSlots);
                mb.labelBinding(end);
            }
            default -> throw new IllegalArgumentException("Bad Expr tag: " + e.tag);
        }
    }

    private static void emitCondBranchFalse(CodeBuilder mb, Expr e, int slotMem, int slotRow, int[] dataPtrSlots, Label onFalse) {
        if (e.tag == 13) { // And: short-circuit directly to onFalse
            emitCondBranchFalse(mb, e.left, slotMem, slotRow, dataPtrSlots, onFalse);
            emitCondBranchFalse(mb, e.right, slotMem, slotRow, dataPtrSlots, onFalse);
            return;
        }
        emitExpr(mb, e, slotMem, slotRow, dataPtrSlots);
        mb.ifeq(onFalse);
    }

    private static void emitLoop(CodeBuilder mb, PipelineIR ir, boolean nullable) {
        // Static params:
        // 0: numRows (I)
        // 1-2: colDescPtr (J)
        // 3-4: htKeysPtr (J)
        // 5-6: htGidsPtr (J)
        // 7-8: accPtr (J)
        // 9-10: statePtr (J)
        int nextSlot = 11;
        int slotMem = nextSlot++;
        int slotRow = nextSlot++;
        int slotAccBase = nextSlot; nextSlot += 2;
        int slotHtMask = nextSlot; nextSlot += 2;
        int slotMaxGroups = nextSlot; nextSlot += 2;
        int slotNumGroups = nextSlot; nextSlot += 2;

        int[] dataPtrSlots = new int[ir.numCols];
        int[] nullPtrSlots = new int[ir.numCols];
        int[] nullOffSlots = new int[ir.numCols];
        for (int c = 0; c < ir.numCols; c++) {
            dataPtrSlots[c] = nextSlot; nextSlot += 2;
            if (nullable) {
                nullPtrSlots[c] = nextSlot; nextSlot += 2;
                nullOffSlots[c] = nextSlot; nextSlot += 2;
            }
        }

        // Group key temporary locals (lo, hi) per key
        int[] gkLoSlots = new int[ir.numGroupKeys];
        int[] gkHiSlots = new int[ir.numGroupKeys];
        for (int k = 0; k < ir.numGroupKeys; k++) {
            gkLoSlots[k] = nextSlot; nextSlot += 2;
            gkHiSlots[k] = nextSlot; nextSlot += 2;
        }
        int slotProbe = nextSlot; nextSlot += 2;
        int slotGid = nextSlot++;

        // Load ALL_MEM
        mb.getstatic(CD_COMPILER, "ALL_MEM", CD_MEMSEG);
        mb.astore(slotMem);

        // Load column pointers once before loop
        for (int c = 0; c < ir.numCols; c++) {
            long baseOff = (long) c * 24L;
            mb.aload(slotMem);
            mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
            mb.lload(1);
            if (baseOff != 0L) { mb.loadConstant(baseOff); mb.ladd(); }
            mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
            mb.lstore(dataPtrSlots[c]);

            if (nullable) {
                mb.aload(slotMem);
                mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(1);
                mb.loadConstant(baseOff + 8L);
                mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.lstore(nullPtrSlots[c]);

                mb.aload(slotMem);
                mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(1);
                mb.loadConstant(baseOff + 16L);
                mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.lstore(nullOffSlots[c]);
            }
        }

        // Load state: numGroups, htMask, maxGroups
        mb.aload(slotMem);
        mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
        mb.lload(9);
        mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
        mb.lstore(slotNumGroups);

        mb.aload(slotMem);
        mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
        mb.lload(9);
        mb.loadConstant(8L);
        mb.ladd();
        mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
        mb.lstore(slotHtMask);

        mb.aload(slotMem);
        mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
        mb.lload(9);
        mb.loadConstant(16L);
        mb.ladd();
        mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
        mb.lstore(slotMaxGroups);

        // Scalar fast path (numGroupKeys == 0): keep scalar accumulators in local registers!
        if (ir.numGroupKeys == 0) {
            int[] scalarValSlots = new int[ir.numAggs];
            int[] scalarCntSlots = new int[ir.numAggs];
            for (int a = 0; a < ir.numAggs; a++) {
                scalarValSlots[a] = nextSlot; nextSlot += 2;
                scalarCntSlots[a] = nextSlot; nextSlot += 2;
                long off = (long) ir.aggs[a].accOffsetU64 * 8L;
                int k = ir.aggs[a].kind;
                if (k == 0 || k == 2) { // F64 sum + u64 cnt
                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "F64", CD_OF_DOUBLE);
                    mb.lload(7); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                    mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_F64);
                    mb.dstore(scalarValSlots[a]);

                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                    mb.lload(7); mb.loadConstant(off + 8L); mb.ladd();
                    mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                    mb.lstore(scalarCntSlots[a]);
                } else if (k == 1) { // I64 sum + u64 cnt
                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                    mb.lload(7); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                    mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                    mb.lstore(scalarValSlots[a]);

                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                    mb.lload(7); mb.loadConstant(off + 8L); mb.ladd();
                    mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                    mb.lstore(scalarCntSlots[a]);
                } else { // CountAll / CountExpr
                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                    mb.lload(7); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                    mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                    mb.lstore(scalarCntSlots[a]);
                }
            }

            // Counted int loop: for (int row = 0; row < numRows; row++)
            mb.iconst_0();
            mb.istore(slotRow);
            Label loopTop = mb.newLabel();
            Label loopCont = mb.newLabel();
            Label loopEnd = mb.newLabel();

            mb.labelBinding(loopTop);
            mb.iload(slotRow);
            mb.iload(0);
            mb.if_icmpge(loopEnd);

            if (ir.hasFilter) {
                if (nullable && ir.filterColMask != 0L) {
                    emitMaskNullCheck(mb, slotMem, slotRow, ir.filterColMask, nullPtrSlots, nullOffSlots, loopCont);
                }
                emitCondBranchFalse(mb, ir.filterExpr, slotMem, slotRow, dataPtrSlots, loopCont);
            }

            for (int a = 0; a < ir.numAggs; a++) {
                AggSpec agg = ir.aggs[a];
                Label skipAgg = mb.newLabel();
                if (nullable && agg.colMask != 0L) {
                    emitMaskNullCheck(mb, slotMem, slotRow, agg.colMask, nullPtrSlots, nullOffSlots, skipAgg);
                }
                if (agg.kind == 0 || agg.kind == 2) {
                    mb.dload(scalarValSlots[a]);
                    emitExpr(mb, agg.expr, slotMem, slotRow, dataPtrSlots);
                    mb.dadd();
                    mb.dstore(scalarValSlots[a]);
                    mb.lload(scalarCntSlots[a]);
                    mb.lconst_1();
                    mb.ladd();
                    mb.lstore(scalarCntSlots[a]);
                } else if (agg.kind == 1) {
                    mb.lload(scalarValSlots[a]);
                    emitExpr(mb, agg.expr, slotMem, slotRow, dataPtrSlots);
                    mb.ladd();
                    mb.lstore(scalarValSlots[a]);
                    mb.lload(scalarCntSlots[a]);
                    mb.lconst_1();
                    mb.ladd();
                    mb.lstore(scalarCntSlots[a]);
                } else {
                    mb.lload(scalarCntSlots[a]);
                    mb.lconst_1();
                    mb.ladd();
                    mb.lstore(scalarCntSlots[a]);
                }
                mb.labelBinding(skipAgg);
            }

            mb.labelBinding(loopCont);
            mb.iinc(slotRow, 1);
            mb.goto_(loopTop);
            mb.labelBinding(loopEnd);

            // Store scalar accumulators back to accPtr
            for (int a = 0; a < ir.numAggs; a++) {
                long off = (long) ir.aggs[a].accOffsetU64 * 8L;
                int k = ir.aggs[a].kind;
                if (k == 0 || k == 2) {
                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "F64", CD_OF_DOUBLE);
                    mb.lload(7); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                    mb.dload(scalarValSlots[a]);
                    mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_F64);

                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                    mb.lload(7); mb.loadConstant(off + 8L); mb.ladd();
                    mb.lload(scalarCntSlots[a]);
                    mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
                } else if (k == 1) {
                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                    mb.lload(7); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                    mb.lload(scalarValSlots[a]);
                    mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);

                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                    mb.lload(7); mb.loadConstant(off + 8L); mb.ladd();
                    mb.lload(scalarCntSlots[a]);
                    mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
                } else {
                    mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                    mb.lload(7); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                    mb.lload(scalarCntSlots[a]);
                    mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
                }
            }
            mb.iconst_0();
            mb.ireturn();
            return;
        }

        // GROUP BY path (fused hash lookup + inline group insertion + direct accumulator update!)
        mb.iconst_0();
        mb.istore(slotRow);
        Label loopTop = mb.newLabel();
        Label loopCont = mb.newLabel();
        Label loopEnd = mb.newLabel();
        Label needResize = mb.newLabel();

        mb.labelBinding(loopTop);
        mb.iload(slotRow);
        mb.iload(0);
        mb.if_icmpge(loopEnd);

        if (ir.hasFilter) {
            if (nullable && ir.filterColMask != 0L) {
                emitMaskNullCheck(mb, slotMem, slotRow, ir.filterColMask, nullPtrSlots, nullOffSlots, loopCont);
            }
            emitCondBranchFalse(mb, ir.filterExpr, slotMem, slotRow, dataPtrSlots, loopCont);
        }

        // Load group key(s) and compute fast hash
        mb.lconst_0(); // hash accumulator on stack
        for (int k = 0; k < ir.numGroupKeys; k++) {
            int col = ir.groupColIdx[k];
            int ty = ir.groupColType[k];
            if (ty == 3) { // Utf8View (16 bytes: lo, hi)
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(dataPtrSlots[col]);
                mb.iload(slotRow); mb.i2l(); mb.iconst_4(); mb.lshl(); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.lstore(gkLoSlots[k]);

                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(dataPtrSlots[col]);
                mb.iload(slotRow); mb.i2l(); mb.iconst_4(); mb.lshl(); mb.ladd();
                mb.loadConstant(8L); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.lstore(gkHiSlots[k]);
            } else if (ty == 1) { // I64
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(dataPtrSlots[col]);
                mb.iload(slotRow); mb.i2l(); mb.iconst_3(); mb.lshl(); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.lstore(gkLoSlots[k]);
                mb.lconst_0(); mb.lstore(gkHiSlots[k]);
            } else { // I32 / Date32
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I32", CD_OF_INT);
                mb.lload(dataPtrSlots[col]);
                mb.iload(slotRow); mb.i2l(); mb.iconst_2(); mb.lshl(); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I32);
                mb.i2l();
                mb.lstore(gkLoSlots[k]);
                mb.lconst_0(); mb.lstore(gkHiSlots[k]);
            }
            // hash = (hash * 0x9e3779b97f4a7c15L) ^ gkLo ^ (gkHi * 0x517cc1b727220a95L)
            mb.loadConstant(0x9e3779b97f4a7c15L);
            mb.lmul();
            mb.lload(gkLoSlots[k]);
            mb.lxor();
            mb.lload(gkHiSlots[k]);
            mb.loadConstant(0x517cc1b727220a95L);
            mb.lmul();
            mb.lxor();
        }
        // Final mix: ((h ^ (h >>> 32)) * 0x9e3779b97f4a7c15L) >>> 40 & htMask
        mb.dup2();
        mb.bipush(32);
        mb.lushr();
        mb.lxor();
        mb.loadConstant(0x9e3779b97f4a7c15L);
        mb.lmul();
        mb.bipush(40);
        mb.lushr();
        mb.lload(slotHtMask);
        mb.land();
        mb.lstore(slotProbe);

        // Linear probe loop
        Label probeTop = mb.newLabel();
        Label probeMatch = mb.newLabel();
        Label probeEmpty = mb.newLabel();
        Label probeNext = mb.newLabel();

        mb.labelBinding(probeTop);
        // gid = htGids[probe]
        mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I32", CD_OF_INT);
        mb.lload(5);
        mb.lload(slotProbe); mb.iconst_2(); mb.lshl(); mb.ladd();
        mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I32);
        mb.istore(slotGid);

        mb.iload(slotGid);
        mb.iflt(probeEmpty);

        // Compare all group keys at slotProbe
        long keyStrideBytes = (long) ir.numGroupKeys * 16L;
        for (int k = 0; k < ir.numGroupKeys; k++) {
            mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
            mb.lload(3);
            mb.lload(slotProbe); mb.loadConstant(keyStrideBytes); mb.lmul(); mb.ladd();
            if (k > 0) { mb.loadConstant((long) k * 16L); mb.ladd(); }
            mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
            mb.lload(gkLoSlots[k]);
            mb.lcmp();
            mb.ifne(probeNext);

            mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
            mb.lload(3);
            mb.lload(slotProbe); mb.loadConstant(keyStrideBytes); mb.lmul(); mb.ladd();
            mb.loadConstant((long) k * 16L + 8L); mb.ladd();
            mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
            mb.lload(gkHiSlots[k]);
            mb.lcmp();
            mb.ifne(probeNext);
        }
        mb.goto_(probeMatch);

        mb.labelBinding(probeNext);
        mb.lload(slotProbe);
        mb.lconst_1();
        mb.ladd();
        mb.lload(slotHtMask);
        mb.land();
        mb.lstore(slotProbe);
        mb.goto_(probeTop);

        // Insert new group
        mb.labelBinding(probeEmpty);
        mb.lload(slotNumGroups);
        mb.lload(slotMaxGroups);
        mb.lcmp();
        mb.ifge(needResize);

        mb.lload(slotNumGroups);
        mb.l2i();
        mb.istore(slotGid);
        mb.lload(slotNumGroups);
        mb.lconst_1();
        mb.ladd();
        mb.lstore(slotNumGroups);

        // Store keys into htKeys[probe]
        for (int k = 0; k < ir.numGroupKeys; k++) {
            mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
            mb.lload(3);
            mb.lload(slotProbe); mb.loadConstant(keyStrideBytes); mb.lmul(); mb.ladd();
            if (k > 0) { mb.loadConstant((long) k * 16L); mb.ladd(); }
            mb.lload(gkLoSlots[k]);
            mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);

            mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
            mb.lload(3);
            mb.lload(slotProbe); mb.loadConstant(keyStrideBytes); mb.lmul(); mb.ladd();
            mb.loadConstant((long) k * 16L + 8L); mb.ladd();
            mb.lload(gkHiSlots[k]);
            mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
        }
        // Store gid into htGids[probe]
        mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I32", CD_OF_INT);
        mb.lload(5);
        mb.lload(slotProbe); mb.iconst_2(); mb.lshl(); mb.ladd();
        mb.iload(slotGid);
        mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I32);

        mb.labelBinding(probeMatch);
        // accBase = accPtr + (long)gid * (accStrideU64 * 8)
        mb.lload(7);
        mb.iload(slotGid);
        mb.i2l();
        mb.loadConstant((long) ir.accStrideU64 * 8L);
        mb.lmul();
        mb.ladd();
        mb.lstore(slotAccBase);

        // Update all aggregates directly in accBase
        for (int a = 0; a < ir.numAggs; a++) {
            AggSpec agg = ir.aggs[a];
            long off = (long) agg.accOffsetU64 * 8L;
            Label skipAgg = mb.newLabel();
            if (nullable && agg.colMask != 0L) {
                emitMaskNullCheck(mb, slotMem, slotRow, agg.colMask, nullPtrSlots, nullOffSlots, skipAgg);
            }
            if (agg.kind == 0 || agg.kind == 2) { // SumF64 / AvgF64
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "F64", CD_OF_DOUBLE);
                mb.lload(slotAccBase); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "F64", CD_OF_DOUBLE);
                mb.lload(slotAccBase); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_F64);
                emitExpr(mb, agg.expr, slotMem, slotRow, dataPtrSlots);
                mb.dadd();
                mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_F64);

                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(slotAccBase); mb.loadConstant(off + 8L); mb.ladd();
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(slotAccBase); mb.loadConstant(off + 8L); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.lconst_1(); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
            } else if (agg.kind == 1) { // SumI64
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(slotAccBase); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(slotAccBase); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                emitExpr(mb, agg.expr, slotMem, slotRow, dataPtrSlots);
                mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);

                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(slotAccBase); mb.loadConstant(off + 8L); mb.ladd();
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(slotAccBase); mb.loadConstant(off + 8L); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.lconst_1(); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
            } else { // CountAll / CountExpr
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(slotAccBase); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
                mb.lload(slotAccBase); if (off != 0) { mb.loadConstant(off); mb.ladd(); }
                mb.invokeinterface(CD_MEMSEG, "get", MTD_GET_I64);
                mb.lconst_1(); mb.ladd();
                mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
            }
            mb.labelBinding(skipAgg);
        }

        mb.labelBinding(loopCont);
        mb.iinc(slotRow, 1);
        mb.goto_(loopTop);

        mb.labelBinding(needResize);
        // Write back numGroups before returning row + 1
        mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
        mb.lload(9);
        mb.lload(slotNumGroups);
        mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
        mb.iload(slotRow);
        mb.iconst_1();
        mb.iadd();
        mb.ireturn();

        mb.labelBinding(loopEnd);
        // Write back numGroups
        mb.aload(slotMem); mb.getstatic(CD_COMPILER, "I64", CD_OF_LONG);
        mb.lload(9);
        mb.lload(slotNumGroups);
        mb.invokeinterface(CD_MEMSEG, "set", MTD_SET_I64);
        mb.iconst_0();
        mb.ireturn();
    }
}
