use std::sync::Mutex;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlags, Value};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::ir::{AggKind, ArithOp, CmpOp, ColType, JitExpr, JitPipelineIR};

pub type BatchFn = unsafe extern "C" fn(
    num_rows: i64,
    col_descs: *const u64,
    ht_keys: *mut u64,
    ht_gids: *mut i32,
    acc: *mut u64,
    state: *mut i64,
) -> i32;

pub struct CraneliftKernel {
    module: Mutex<Option<JITModule>>,
    pub fast_fn: BatchFn,
    pub nullable_fn: BatchFn,
    pub compile_us: f64,
    pub isa_desc: String,
    pub disasm_fast: String,
}

unsafe impl Send for CraneliftKernel {}
unsafe impl Sync for CraneliftKernel {}

impl Drop for CraneliftKernel {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.module.lock() {
            if let Some(module) = guard.take() {
                unsafe {
                    module.free_memory();
                }
            }
        }
    }
}

impl CraneliftKernel {
    pub fn compile(ir: &JitPipelineIR, capture_disasm: bool) -> Result<Self, String> {
        let t0 = std::time::Instant::now();
        let mut flag_builder = settings::builder();
        flag_builder.set("opt_level", "speed").map_err(|e| e.to_string())?;
        flag_builder.set("is_pic", "false").map_err(|e| e.to_string())?;

        let isa_builder = cranelift_native::builder().map_err(|e| e.to_string())?;
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .map_err(|e| e.to_string())?;
        let isa_desc = format!("{} (flags: {})", isa.triple(), isa.isa_flags().iter().map(|f| format!("{}={}", f.name, f.value_string())).collect::<Vec<_>>().join(", "));

        let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        let mut module = JITModule::new(builder);
        let mut fb_ctx = FunctionBuilderContext::new();

        let (fast_id, disasm_fast) = compile_variant(&mut module, &mut fb_ctx, ir, "run_fast", false, capture_disasm)?;
        let (null_id, _) = compile_variant(&mut module, &mut fb_ctx, ir, "run_nullable", true, false)?;

        module.finalize_definitions().map_err(|e| e.to_string())?;
        let fast_ptr = module.get_finalized_function(fast_id);
        let null_ptr = module.get_finalized_function(null_id);

        let fast_fn: BatchFn = unsafe { std::mem::transmute(fast_ptr) };
        let nullable_fn: BatchFn = unsafe { std::mem::transmute(null_ptr) };
        let compile_us = t0.elapsed().as_secs_f64() * 1e6;

        Ok(Self {
            module: Mutex::new(Some(module)),
            fast_fn,
            nullable_fn,
            compile_us,
            isa_desc,
            disasm_fast,
        })
    }

    #[inline(always)]
    pub unsafe fn execute_batch(
        &self,
        num_rows: i64,
        col_descs: *const u64,
        ht_keys: *mut u64,
        ht_gids: *mut i32,
        acc: *mut u64,
        state: *mut i64,
        any_nulls: bool,
    ) -> i32 {
        if any_nulls {
            (self.nullable_fn)(num_rows, col_descs, ht_keys, ht_gids, acc, state)
        } else {
            (self.fast_fn)(num_rows, col_descs, ht_keys, ht_gids, acc, state)
        }
    }
}

fn compile_variant(
    module: &mut JITModule,
    fb_ctx: &mut FunctionBuilderContext,
    ir: &JitPipelineIR,
    name: &str,
    nullable: bool,
    capture_disasm: bool,
) -> Result<(cranelift_module::FuncId, String), String> {
    let mut ctx = module.make_context();
    ctx.set_disasm(capture_disasm);

    let sig = &mut ctx.func.signature;
    sig.params.push(AbiParam::new(types::I64)); // num_rows
    sig.params.push(AbiParam::new(types::I64)); // col_descs
    sig.params.push(AbiParam::new(types::I64)); // ht_keys
    sig.params.push(AbiParam::new(types::I64)); // ht_gids
    sig.params.push(AbiParam::new(types::I64)); // acc
    sig.params.push(AbiParam::new(types::I64)); // state
    sig.returns.push(AbiParam::new(types::I32));

    let func_id = module
        .declare_function(name, Linkage::Local, &ctx.func.signature)
        .map_err(|e| e.to_string())?;

    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let num_rows = b.block_params(entry)[0];
        let col_descs = b.block_params(entry)[1];
        let ht_keys = b.block_params(entry)[2];
        let ht_gids = b.block_params(entry)[3];
        let acc_ptr = b.block_params(entry)[4];
        let state_ptr = b.block_params(entry)[5];

        let flags = MemFlags::trusted();

        // Load column pointers once before loop
        let mut data_ptrs = Vec::with_capacity(ir.col_types.len());
        let mut null_ptrs = Vec::with_capacity(ir.col_types.len());
        let mut null_offs = Vec::with_capacity(ir.col_types.len());
        for c in 0..ir.col_types.len() {
            let off = (c as i32) * 24;
            let dp = b.ins().load(types::I64, flags, col_descs, off);
            data_ptrs.push(dp);
            if nullable {
                let np = b.ins().load(types::I64, flags, col_descs, off + 8);
                let no = b.ins().load(types::I64, flags, col_descs, off + 16);
                null_ptrs.push(np);
                null_offs.push(no);
            }
        }

        let mut next_var = 0usize;
        let mut new_var = |b: &mut FunctionBuilder, ty: types::Type| -> Variable {
            let v = Variable::from_u32(next_var as u32);
            next_var += 1;
            b.declare_var(v, ty);
            v
        };

        let var_row = new_var(&mut b, types::I64);
        let zero64 = b.ins().iconst(types::I64, 0);
        b.def_var(var_row, zero64);

        if ir.group_keys.is_empty() {
            // Scalar fast path: keep all accumulators in SSA registers!
            let mut val_vars = Vec::with_capacity(ir.aggs.len());
            let mut cnt_vars = Vec::with_capacity(ir.aggs.len());
            for agg in &ir.aggs {
                let off = (agg.acc_offset_u64 * 8) as i32;
                match agg.kind {
                    AggKind::SumF64 | AggKind::AvgF64 => {
                        let vv = new_var(&mut b, types::F64);
                        let cv = new_var(&mut b, types::I64);
                        let v0 = b.ins().load(types::F64, flags, acc_ptr, off);
                        let c0 = b.ins().load(types::I64, flags, acc_ptr, off + 8);
                        b.def_var(vv, v0);
                        b.def_var(cv, c0);
                        val_vars.push(Some(vv));
                        cnt_vars.push(cv);
                    }
                    AggKind::SumI64 => {
                        let vv = new_var(&mut b, types::I64);
                        let cv = new_var(&mut b, types::I64);
                        let v0 = b.ins().load(types::I64, flags, acc_ptr, off);
                        let c0 = b.ins().load(types::I64, flags, acc_ptr, off + 8);
                        b.def_var(vv, v0);
                        b.def_var(cv, c0);
                        val_vars.push(Some(vv));
                        cnt_vars.push(cv);
                    }
                    AggKind::CountAll | AggKind::CountExpr => {
                        let cv = new_var(&mut b, types::I64);
                        let c0 = b.ins().load(types::I64, flags, acc_ptr, off);
                        b.def_var(cv, c0);
                        val_vars.push(None);
                        cnt_vars.push(cv);
                    }
                }
            }

            let loop_hdr = b.create_block();
            let loop_body = b.create_block();
            let loop_cont = b.create_block();
            let loop_end = b.create_block();

            b.ins().jump(loop_hdr, &[]);
            b.switch_to_block(loop_hdr);
            let row = b.use_var(var_row);
            let cond = b.ins().icmp(IntCC::SignedLessThan, row, num_rows);
            b.ins().brif(cond, loop_body, &[], loop_end, &[]);

            b.switch_to_block(loop_body);
            if let Some((f_expr, f_mask)) = &ir.filter {
                if nullable && *f_mask != 0 {
                    emit_mask_null_check(&mut b, row, *f_mask, &null_ptrs, &null_offs, loop_cont);
                }
                emit_cond_branch_false(&mut b, f_expr, row, &data_ptrs, loop_cont);
            }

            for (i, agg) in ir.aggs.iter().enumerate() {
                let skip_agg = b.create_block();
                if nullable && agg.col_mask != 0 {
                    emit_mask_null_check(&mut b, row, agg.col_mask, &null_ptrs, &null_offs, skip_agg);
                }
                match agg.kind {
                    AggKind::SumF64 | AggKind::AvgF64 => {
                        let v = emit_expr(&mut b, agg.expr.as_ref().unwrap(), row, &data_ptrs);
                        let cur = b.use_var(val_vars[i].unwrap());
                        let next = b.ins().fadd(cur, v);
                        b.def_var(val_vars[i].unwrap(), next);
                        let c = b.use_var(cnt_vars[i]);
                        let cn = b.ins().iadd_imm(c, 1);
                        b.def_var(cnt_vars[i], cn);
                    }
                    AggKind::SumI64 => {
                        let v = emit_expr(&mut b, agg.expr.as_ref().unwrap(), row, &data_ptrs);
                        let cur = b.use_var(val_vars[i].unwrap());
                        let next = b.ins().iadd(cur, v);
                        b.def_var(val_vars[i].unwrap(), next);
                        let c = b.use_var(cnt_vars[i]);
                        let cn = b.ins().iadd_imm(c, 1);
                        b.def_var(cnt_vars[i], cn);
                    }
                    AggKind::CountAll | AggKind::CountExpr => {
                        let c = b.use_var(cnt_vars[i]);
                        let cn = b.ins().iadd_imm(c, 1);
                        b.def_var(cnt_vars[i], cn);
                    }
                }
                b.ins().jump(skip_agg, &[]);
                b.switch_to_block(skip_agg);
                b.seal_block(skip_agg);
            }

            b.ins().jump(loop_cont, &[]);
            b.switch_to_block(loop_cont);
            let r_cur = b.use_var(var_row);
            let r_next = b.ins().iadd_imm(r_cur, 1);
            b.def_var(var_row, r_next);
            b.ins().jump(loop_hdr, &[]);

            b.seal_block(loop_hdr);
            b.seal_block(loop_body);
            b.seal_block(loop_cont);

            b.switch_to_block(loop_end);
            b.seal_block(loop_end);

            // Store scalar accumulators back
            for (i, agg) in ir.aggs.iter().enumerate() {
                let off = (agg.acc_offset_u64 * 8) as i32;
                match agg.kind {
                    AggKind::SumF64 | AggKind::AvgF64 => {
                        let v = b.use_var(val_vars[i].unwrap());
                        let c = b.use_var(cnt_vars[i]);
                        b.ins().store(flags, v, acc_ptr, off);
                        b.ins().store(flags, c, acc_ptr, off + 8);
                    }
                    AggKind::SumI64 => {
                        let v = b.use_var(val_vars[i].unwrap());
                        let c = b.use_var(cnt_vars[i]);
                        b.ins().store(flags, v, acc_ptr, off);
                        b.ins().store(flags, c, acc_ptr, off + 8);
                    }
                    AggKind::CountAll | AggKind::CountExpr => {
                        let c = b.use_var(cnt_vars[i]);
                        b.ins().store(flags, c, acc_ptr, off);
                    }
                }
            }
            let z = b.ins().iconst(types::I32, 0);
            b.ins().return_(&[z]);
        } else {
            // GROUP BY fused loop
            let var_num_groups = new_var(&mut b, types::I64);
            let init_ng = b.ins().load(types::I64, flags, state_ptr, 0);
            let ht_mask = b.ins().load(types::I64, flags, state_ptr, 8);
            let max_groups = b.ins().load(types::I64, flags, state_ptr, 16);
            b.def_var(var_num_groups, init_ng);

            let var_probe = new_var(&mut b, types::I64);
            let var_gid = new_var(&mut b, types::I32);

            let loop_hdr = b.create_block();
            let loop_body = b.create_block();
            let loop_cont = b.create_block();
            let loop_end = b.create_block();
            let need_resize = b.create_block();

            b.ins().jump(loop_hdr, &[]);
            b.switch_to_block(loop_hdr);
            let row = b.use_var(var_row);
            let cond = b.ins().icmp(IntCC::SignedLessThan, row, num_rows);
            b.ins().brif(cond, loop_body, &[], loop_end, &[]);

            b.switch_to_block(loop_body);
            if let Some((f_expr, f_mask)) = &ir.filter {
                if nullable && *f_mask != 0 {
                    emit_mask_null_check(&mut b, row, *f_mask, &null_ptrs, &null_offs, loop_cont);
                }
                emit_cond_branch_false(&mut b, f_expr, row, &data_ptrs, loop_cont);
            }

            // Load group keys & hash
            let mut key_vals: Vec<(Value, Value)> = Vec::with_capacity(ir.group_keys.len());
            let mut hash = b.ins().iconst(types::I64, 0);
            let c1 = b.ins().iconst(types::I64, 0x9e3779b97f4a7c15u64 as i64);
            let c2 = b.ins().iconst(types::I64, 0x517cc1b727220a95u64 as i64);

            for &(col_idx, ct) in &ir.group_keys {
                let (lo, hi) = match ct {
                    ColType::Utf8View => {
                        let byte_off = b.ins().ishl_imm(row, 4);
                        let addr = b.ins().iadd(data_ptrs[col_idx], byte_off);
                        let lo = b.ins().load(types::I64, flags, addr, 0);
                        let hi = b.ins().load(types::I64, flags, addr, 8);
                        (lo, hi)
                    }
                    ColType::I64 => {
                        let byte_off = b.ins().ishl_imm(row, 3);
                        let addr = b.ins().iadd(data_ptrs[col_idx], byte_off);
                        let lo = b.ins().load(types::I64, flags, addr, 0);
                        let hi = b.ins().iconst(types::I64, 0);
                        (lo, hi)
                    }
                    ColType::I32 => {
                        let byte_off = b.ins().ishl_imm(row, 2);
                        let addr = b.ins().iadd(data_ptrs[col_idx], byte_off);
                        let v32 = b.ins().load(types::I32, flags, addr, 0);
                        let lo = b.ins().sextend(types::I64, v32);
                        let hi = b.ins().iconst(types::I64, 0);
                        (lo, hi)
                    }
                    ColType::F64 => unreachable!(),
                };
                key_vals.push((lo, hi));
                let h1 = b.ins().imul(hash, c1);
                let h2 = b.ins().bxor(h1, lo);
                let hi_m = b.ins().imul(hi, c2);
                hash = b.ins().bxor(h2, hi_m);
            }
            let h_sh = b.ins().ushr_imm(hash, 32);
            let h_x = b.ins().bxor(hash, h_sh);
            let h_m = b.ins().imul(h_x, c1);
            let h_top = b.ins().ushr_imm(h_m, 40);
            let init_probe = b.ins().band(h_top, ht_mask);
            b.def_var(var_probe, init_probe);

            let probe_top = b.create_block();
            let probe_check = b.create_block();
            let probe_next = b.create_block();
            let probe_empty = b.create_block();
            let probe_match = b.create_block();

            b.ins().jump(probe_top, &[]);
            b.switch_to_block(probe_top);
            let p = b.use_var(var_probe);
            let gid_off = b.ins().ishl_imm(p, 2);
            let gid_addr = b.ins().iadd(ht_gids, gid_off);
            let gid_val = b.ins().load(types::I32, flags, gid_addr, 0);
            b.def_var(var_gid, gid_val);
            let is_empty = b.ins().icmp_imm(IntCC::SignedLessThan, gid_val, 0);
            b.ins().brif(is_empty, probe_empty, &[], probe_check, &[]);

            b.switch_to_block(probe_check);
            let key_stride = (ir.group_keys.len() * 16) as i64;
            let slot_byte_off = b.ins().imul_imm(p, key_stride);
            let slot_base = b.ins().iadd(ht_keys, slot_byte_off);
            for (k, &(lo, hi)) in key_vals.iter().enumerate() {
                let k_off = (k * 16) as i32;
                let s_lo = b.ins().load(types::I64, flags, slot_base, k_off);
                let eq_lo = b.ins().icmp(IntCC::Equal, s_lo, lo);
                let next_k = b.create_block();
                b.ins().brif(eq_lo, next_k, &[], probe_next, &[]);
                b.switch_to_block(next_k);
                b.seal_block(next_k);

                let s_hi = b.ins().load(types::I64, flags, slot_base, k_off + 8);
                let eq_hi = b.ins().icmp(IntCC::Equal, s_hi, hi);
                let next_k2 = b.create_block();
                b.ins().brif(eq_hi, next_k2, &[], probe_next, &[]);
                b.switch_to_block(next_k2);
                b.seal_block(next_k2);
            }
            b.ins().jump(probe_match, &[]);

            b.switch_to_block(probe_next);
            let p_inc = b.ins().iadd_imm(p, 1);
            let p_wrap = b.ins().band(p_inc, ht_mask);
            b.def_var(var_probe, p_wrap);
            b.ins().jump(probe_top, &[]);

            b.switch_to_block(probe_empty);
            let cur_ng = b.use_var(var_num_groups);
            let full = b.ins().icmp(IntCC::SignedGreaterThanOrEqual, cur_ng, max_groups);
            let do_insert = b.create_block();
            b.ins().brif(full, need_resize, &[], do_insert, &[]);

            b.switch_to_block(do_insert);
            b.seal_block(do_insert);
            let new_gid = b.ins().ireduce(types::I32, cur_ng);
            b.def_var(var_gid, new_gid);
            let next_ng = b.ins().iadd_imm(cur_ng, 1);
            b.def_var(var_num_groups, next_ng);

            let ins_off = b.ins().imul_imm(p, key_stride);
            let ins_base = b.ins().iadd(ht_keys, ins_off);
            for (k, &(lo, hi)) in key_vals.iter().enumerate() {
                let k_off = (k * 16) as i32;
                b.ins().store(flags, lo, ins_base, k_off);
                b.ins().store(flags, hi, ins_base, k_off + 8);
            }
            b.ins().store(flags, new_gid, gid_addr, 0);
            b.ins().jump(probe_match, &[]);

            b.seal_block(probe_top);
            b.seal_block(probe_check);
            b.seal_block(probe_next);
            b.seal_block(probe_empty);

            b.switch_to_block(probe_match);
            b.seal_block(probe_match);

            let gid64 = {
                let g32 = b.use_var(var_gid);
                b.ins().sextend(types::I64, g32)
            };
            let stride_bytes = (ir.acc_stride_u64 * 8) as i64;
            let acc_off = b.ins().imul_imm(gid64, stride_bytes);
            let acc_base = b.ins().iadd(acc_ptr, acc_off);

            for agg in &ir.aggs {
                let off = (agg.acc_offset_u64 * 8) as i32;
                let skip_agg = b.create_block();
                if nullable && agg.col_mask != 0 {
                    emit_mask_null_check(&mut b, row, agg.col_mask, &null_ptrs, &null_offs, skip_agg);
                }
                match agg.kind {
                    AggKind::SumF64 | AggKind::AvgF64 => {
                        let v = emit_expr(&mut b, agg.expr.as_ref().unwrap(), row, &data_ptrs);
                        let cur = b.ins().load(types::F64, flags, acc_base, off);
                        let next = b.ins().fadd(cur, v);
                        b.ins().store(flags, next, acc_base, off);
                        let c = b.ins().load(types::I64, flags, acc_base, off + 8);
                        let cn = b.ins().iadd_imm(c, 1);
                        b.ins().store(flags, cn, acc_base, off + 8);
                    }
                    AggKind::SumI64 => {
                        let v = emit_expr(&mut b, agg.expr.as_ref().unwrap(), row, &data_ptrs);
                        let cur = b.ins().load(types::I64, flags, acc_base, off);
                        let next = b.ins().iadd(cur, v);
                        b.ins().store(flags, next, acc_base, off);
                        let c = b.ins().load(types::I64, flags, acc_base, off + 8);
                        let cn = b.ins().iadd_imm(c, 1);
                        b.ins().store(flags, cn, acc_base, off + 8);
                    }
                    AggKind::CountAll | AggKind::CountExpr => {
                        let c = b.ins().load(types::I64, flags, acc_base, off);
                        let cn = b.ins().iadd_imm(c, 1);
                        b.ins().store(flags, cn, acc_base, off);
                    }
                }
                b.ins().jump(skip_agg, &[]);
                b.switch_to_block(skip_agg);
                b.seal_block(skip_agg);
            }

            b.ins().jump(loop_cont, &[]);
            b.switch_to_block(loop_cont);
            let r_cur = b.use_var(var_row);
            let r_next = b.ins().iadd_imm(r_cur, 1);
            b.def_var(var_row, r_next);
            b.ins().jump(loop_hdr, &[]);

            b.seal_block(loop_hdr);
            b.seal_block(loop_body);
            b.seal_block(loop_cont);

            b.switch_to_block(need_resize);
            b.seal_block(need_resize);
            let ng_r = b.use_var(var_num_groups);
            b.ins().store(flags, ng_r, state_ptr, 0);
            let r_fail = b.use_var(var_row);
            let r_plus1 = b.ins().iadd_imm(r_fail, 1);
            let ret_fail = b.ins().ireduce(types::I32, r_plus1);
            b.ins().return_(&[ret_fail]);

            b.switch_to_block(loop_end);
            b.seal_block(loop_end);
            let ng_end = b.use_var(var_num_groups);
            b.ins().store(flags, ng_end, state_ptr, 0);
            let z = b.ins().iconst(types::I32, 0);
            b.ins().return_(&[z]);
        }

        b.finalize();
    }

    module.define_function(func_id, &mut ctx).map_err(|e| e.to_string())?;
    let disasm = if capture_disasm {
        ctx.compiled_code()
            .and_then(|cc| cc.vcode.clone())
            .unwrap_or_default()
    } else {
        String::new()
    };
    module.clear_context(&mut ctx);
    Ok((func_id, disasm))
}

fn emit_mask_null_check(
    b: &mut FunctionBuilder,
    row: Value,
    mask: u64,
    null_ptrs: &[Value],
    null_offs: &[Value],
    on_null: cranelift_codegen::ir::Block,
) {
    let flags = MemFlags::trusted();
    for c in 0..null_ptrs.len() {
        if ((mask >> c) & 1) != 0 {
            let check_bit = b.create_block();
            let valid_blk = b.create_block();
            let has_np = b.ins().icmp_imm(IntCC::NotEqual, null_ptrs[c], 0);
            b.ins().brif(has_np, check_bit, &[], valid_blk, &[]);

            b.switch_to_block(check_bit);
            b.seal_block(check_bit);
            let bit_idx = b.ins().iadd(row, null_offs[c]);
            let byte_idx = b.ins().ushr_imm(bit_idx, 3);
            let addr = b.ins().iadd(null_ptrs[c], byte_idx);
            let byte_val = b.ins().load(types::I8, flags, addr, 0);
            let bit_pos = b.ins().band_imm(bit_idx, 7);
            let bit_pos8 = b.ins().ireduce(types::I8, bit_pos);
            let shifted = b.ins().ushr(byte_val, bit_pos8);
            let bit = b.ins().band_imm(shifted, 1);
            b.ins().brif(bit, valid_blk, &[], on_null, &[]);

            b.switch_to_block(valid_blk);
            b.seal_block(valid_blk);
        }
    }
}

fn emit_cond_branch_false(
    b: &mut FunctionBuilder,
    expr: &JitExpr,
    row: Value,
    data_ptrs: &[Value],
    on_false: cranelift_codegen::ir::Block,
) {
    if let JitExpr::And(l, r) = expr {
        emit_cond_branch_false(b, l, row, data_ptrs, on_false);
        emit_cond_branch_false(b, r, row, data_ptrs, on_false);
        return;
    }
    let v = emit_expr(b, expr, row, data_ptrs);
    let next = b.create_block();
    b.ins().brif(v, next, &[], on_false, &[]);
    b.switch_to_block(next);
    b.seal_block(next);
}

fn emit_expr(b: &mut FunctionBuilder, expr: &JitExpr, row: Value, data_ptrs: &[Value]) -> Value {
    let flags = MemFlags::trusted();
    match expr {
        JitExpr::ColF64(c) => {
            let off = b.ins().ishl_imm(row, 3);
            let addr = b.ins().iadd(data_ptrs[*c], off);
            b.ins().load(types::F64, flags, addr, 0)
        }
        JitExpr::ColI64(c) => {
            let off = b.ins().ishl_imm(row, 3);
            let addr = b.ins().iadd(data_ptrs[*c], off);
            b.ins().load(types::I64, flags, addr, 0)
        }
        JitExpr::ColI32(c) => {
            let off = b.ins().ishl_imm(row, 2);
            let addr = b.ins().iadd(data_ptrs[*c], off);
            b.ins().load(types::I32, flags, addr, 0)
        }
        JitExpr::LitF64(v) => b.ins().f64const(*v),
        JitExpr::LitI64(v) => b.ins().iconst(types::I64, *v),
        JitExpr::LitI32(v) => b.ins().iconst(types::I32, *v as i64),
        JitExpr::BinOpF64(op, l, r) => {
            let lv = emit_expr(b, l, row, data_ptrs);
            let rv = emit_expr(b, r, row, data_ptrs);
            match op {
                ArithOp::Add => b.ins().fadd(lv, rv),
                ArithOp::Sub => b.ins().fsub(lv, rv),
                ArithOp::Mul => b.ins().fmul(lv, rv),
                ArithOp::Div => b.ins().fdiv(lv, rv),
            }
        }
        JitExpr::BinOpI64(op, l, r) => {
            let lv = emit_expr(b, l, row, data_ptrs);
            let rv = emit_expr(b, r, row, data_ptrs);
            match op {
                ArithOp::Add => b.ins().iadd(lv, rv),
                ArithOp::Sub => b.ins().isub(lv, rv),
                ArithOp::Mul => b.ins().imul(lv, rv),
                ArithOp::Div => b.ins().sdiv(lv, rv),
            }
        }
        JitExpr::CmpF64(op, l, r) => {
            let lv = emit_expr(b, l, row, data_ptrs);
            let rv = emit_expr(b, r, row, data_ptrs);
            let cc = match op {
                CmpOp::Eq => FloatCC::Equal,
                CmpOp::Neq => FloatCC::NotEqual,
                CmpOp::Lt => FloatCC::LessThan,
                CmpOp::LtEq => FloatCC::LessThanOrEqual,
                CmpOp::Gt => FloatCC::GreaterThan,
                CmpOp::GtEq => FloatCC::GreaterThanOrEqual,
            };
            b.ins().fcmp(cc, lv, rv)
        }
        JitExpr::CmpI64(op, l, r) | JitExpr::CmpI32(op, l, r) => {
            let lv = emit_expr(b, l, row, data_ptrs);
            let rv = emit_expr(b, r, row, data_ptrs);
            let cc = match op {
                CmpOp::Eq => IntCC::Equal,
                CmpOp::Neq => IntCC::NotEqual,
                CmpOp::Lt => IntCC::SignedLessThan,
                CmpOp::LtEq => IntCC::SignedLessThanOrEqual,
                CmpOp::Gt => IntCC::SignedGreaterThan,
                CmpOp::GtEq => IntCC::SignedGreaterThanOrEqual,
            };
            b.ins().icmp(cc, lv, rv)
        }
        JitExpr::CmpUtf8ViewLit { is_neq, col_idx, lo, hi } => {
            let off = b.ins().ishl_imm(row, 4);
            let addr = b.ins().iadd(data_ptrs[*col_idx], off);
            let v_lo = b.ins().load(types::I64, flags, addr, 0);
            let v_hi = b.ins().load(types::I64, flags, addr, 8);
            let c_lo = b.ins().iconst(types::I64, *lo as i64);
            let c_hi = b.ins().iconst(types::I64, *hi as i64);
            let eq_lo = b.ins().icmp(IntCC::Equal, v_lo, c_lo);
            let eq_hi = b.ins().icmp(IntCC::Equal, v_hi, c_hi);
            let eq_both = b.ins().band(eq_lo, eq_hi);
            if *is_neq {
                let one = b.ins().iconst(types::I8, 1);
                b.ins().bxor(eq_both, one)
            } else {
                eq_both
            }
        }
        JitExpr::And(l, r) => {
            let lv = emit_expr(b, l, row, data_ptrs);
            let rv = emit_expr(b, r, row, data_ptrs);
            b.ins().band(lv, rv)
        }
        JitExpr::Or(l, r) => {
            let lv = emit_expr(b, l, row, data_ptrs);
            let rv = emit_expr(b, r, row, data_ptrs);
            b.ins().bor(lv, rv)
        }
        JitExpr::CastI32ToF64(e) | JitExpr::CastI64ToF64(e) => {
            let v = emit_expr(b, e, row, data_ptrs);
            b.ins().fcvt_from_sint(types::F64, v)
        }
        JitExpr::CastI32ToI64(e) => {
            let v = emit_expr(b, e, row, data_ptrs);
            b.ins().sextend(types::I64, v)
        }
        JitExpr::CaseI64 { branches, else_expr } => {
            let mut val = emit_expr(b, else_expr, row, data_ptrs);
            for (cond, then_e) in branches.iter().rev() {
                let c = emit_expr(b, cond, row, data_ptrs);
                let t = emit_expr(b, then_e, row, data_ptrs);
                val = b.ins().select(c, t, val);
            }
            val
        }
        JitExpr::CaseF64 { branches, else_expr } => {
            let mut val = emit_expr(b, else_expr, row, data_ptrs);
            for (cond, then_e) in branches.iter().rev() {
                let c = emit_expr(b, cond, row, data_ptrs);
                let t = emit_expr(b, then_e, row, data_ptrs);
                val = b.ins().select(c, t, val);
            }
            val
        }
    }
}
