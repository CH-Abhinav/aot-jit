use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use datafusion::arrow::array::{
    Array, ArrayRef, Date32Array, Float64Array, Int32Array, Int64Array, StringViewArray,
    UInt64Array,
};
use datafusion::arrow::datatypes::{DataType, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::common::config::ConfigOptions;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::DataFusionError;
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_expr::PhysicalExpr;
use datafusion::physical_optimizer::PhysicalOptimizerRule;
use datafusion::physical_plan::aggregates::AggregateExec;
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, PlanProperties,
};
use futures::StreamExt;

use crate::cranelift_backend::CraneliftKernel;
use crate::ir::{lower_from_datafusion, AggKind, ColType, JitPipelineIR};
use crate::jvm_backend::JavaC2Kernel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JitBackendKind {
    Cranelift,
    Java25C2,
}

pub enum CompiledBackend {
    Cranelift(Arc<CraneliftKernel>),
    Java25C2(Arc<JavaC2Kernel>),
}

impl Clone for CompiledBackend {
    fn clone(&self) -> Self {
        match self {
            CompiledBackend::Cranelift(k) => CompiledBackend::Cranelift(k.clone()),
            CompiledBackend::Java25C2(k) => CompiledBackend::Java25C2(k.clone()),
        }
    }
}

#[derive(Default)]
pub struct JitMetricsLog {
    pub last_compile_us: f64,
    pub last_cache_hit: bool,
    pub last_disasm: String,
    pub last_isa_desc: String,
}

pub struct KernelCache {
    cranelift: HashMap<Vec<u8>, Arc<CraneliftKernel>>,
    java: HashMap<Vec<u8>, Arc<JavaC2Kernel>>,
    pub metrics: JitMetricsLog,
}

impl KernelCache {
    pub fn new() -> Self {
        Self {
            cranelift: HashMap::new(),
            java: HashMap::new(),
            metrics: JitMetricsLog::default(),
        }
    }

    pub fn clear(&mut self) {
        self.cranelift.clear();
        self.java.clear();
    }
}

pub struct WholeStageJitRule {
    pub backend: JitBackendKind,
    pub java_classpath: String,
    pub cache: Arc<Mutex<KernelCache>>,
    pub capture_disasm: bool,
}

impl fmt::Debug for WholeStageJitRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WholeStageJitRule({:?})", self.backend)
    }
}

impl WholeStageJitRule {
    pub fn new(
        backend: JitBackendKind,
        java_classpath: String,
        cache: Arc<Mutex<KernelCache>>,
        capture_disasm: bool,
    ) -> Self {
        Self {
            backend,
            java_classpath,
            cache,
            capture_disasm,
        }
    }

    fn get_or_compile(&self, ir: &JitPipelineIR) -> Result<CompiledBackend, DataFusionError> {
        let key = ir.serialize();
        {
            let mut guard = self.cache.lock().unwrap();
            match self.backend {
                JitBackendKind::Cranelift => {
                    if let Some(k) = guard.cranelift.get(&key).cloned() {
                        guard.metrics.last_compile_us = 0.0;
                        guard.metrics.last_cache_hit = true;
                        return Ok(CompiledBackend::Cranelift(k));
                    }
                }
                JitBackendKind::Java25C2 => {
                    if let Some(k) = guard.java.get(&key).cloned() {
                        guard.metrics.last_compile_us = 0.0;
                        guard.metrics.last_cache_hit = true;
                        return Ok(CompiledBackend::Java25C2(k));
                    }
                }
            }
        }

        // Compile outside lock
        match self.backend {
            JitBackendKind::Cranelift => {
                let k = Arc::new(
                    CraneliftKernel::compile(ir, self.capture_disasm)
                        .map_err(DataFusionError::Execution)?,
                );
                let mut guard = self.cache.lock().unwrap();
                guard.metrics.last_compile_us = k.compile_us;
                guard.metrics.last_cache_hit = false;
                if !k.disasm_fast.is_empty() {
                    guard.metrics.last_disasm = k.disasm_fast.clone();
                }
                guard.metrics.last_isa_desc = k.isa_desc.clone();
                // Bounded cache (max 16) for W^X hygiene
                if guard.cranelift.len() >= 16 {
                    guard.cranelift.clear();
                }
                guard.cranelift.insert(key, k.clone());
                Ok(CompiledBackend::Cranelift(k))
            }
            JitBackendKind::Java25C2 => {
                let k = Arc::new(
                    JavaC2Kernel::compile(ir, &self.java_classpath)
                        .map_err(DataFusionError::Execution)?,
                );
                let mut guard = self.cache.lock().unwrap();
                guard.metrics.last_compile_us = k.emit_us;
                guard.metrics.last_cache_hit = false;
                if guard.java.len() >= 16 {
                    guard.java.clear();
                }
                guard.java.insert(key, k.clone());
                Ok(CompiledBackend::Java25C2(k))
            }
        }
    }
}

impl PhysicalOptimizerRule for WholeStageJitRule {
    fn optimize(
        &self,
        plan: Arc<dyn ExecutionPlan>,
        _config: &ConfigOptions,
    ) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {
        let transformed = plan.transform_up(|node| {
            if let Some(agg) = (node.as_ref() as &dyn std::any::Any).downcast_ref::<AggregateExec>() {
                if let Some(lowered) = lower_from_datafusion(agg) {
                    let compiled = self.get_or_compile(&lowered.ir)?;
                    let exec = WholeStageJitExec {
                        backend_kind: self.backend,
                        ir: Arc::new(lowered.ir),
                        compiled,
                        input: lowered.input,
                        schema: lowered.output_schema,
                        properties: agg.properties().clone(),
                        is_partial: lowered.is_partial,
                        fused_ops_desc: lowered.fused_ops_desc,
                    };
                    return Ok(Transformed::yes(Arc::new(exec) as Arc<dyn ExecutionPlan>));
                }
            }
            Ok(Transformed::no(node))
        })?;
        Ok(transformed.data)
    }

    fn name(&self) -> &str {
        "whole_stage_jit"
    }

    fn schema_check(&self) -> bool {
        true
    }
}

pub struct WholeStageJitExec {
    backend_kind: JitBackendKind,
    ir: Arc<JitPipelineIR>,
    compiled: CompiledBackend,
    input: Arc<dyn ExecutionPlan>,
    schema: SchemaRef,
    properties: Arc<PlanProperties>,
    is_partial: bool,
    fused_ops_desc: String,
}

impl fmt::Debug for WholeStageJitExec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "WholeStageJitExec(backend={:?}, fused=[{}])",
            self.backend_kind, self.fused_ops_desc
        )
    }
}

impl DisplayAs for WholeStageJitExec {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "WholeStageJitExec: backend={:?}, fused=[{}], cols={}, gby_keys={}, aggs={}",
            self.backend_kind,
            self.fused_ops_desc,
            self.ir.col_types.len(),
            self.ir.group_keys.len(),
            self.ir.aggs.len()
        )
    }
}

impl ExecutionPlan for WholeStageJitExec {
    fn name(&self) -> &str {
        "WholeStageJitExec"
    }

    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        vec![&self.input]
    }

    fn apply_expressions(
        &self,
        _f: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> datafusion::common::Result<TreeNodeRecursion>,
    ) -> datafusion::common::Result<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }

    fn with_new_children(
        self: Arc<Self>,
        children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {
        if children.len() != 1 {
            return Err(DataFusionError::Internal(
                "WholeStageJitExec expects 1 child".to_string(),
            ));
        }
        Ok(Arc::new(WholeStageJitExec {
            backend_kind: self.backend_kind,
            ir: self.ir.clone(),
            compiled: self.compiled.clone(),
            input: children[0].clone(),
            schema: self.schema.clone(),
            properties: self.properties.clone(),
            is_partial: self.is_partial,
            fused_ops_desc: self.fused_ops_desc.clone(),
        }))
    }

    fn execute(
        &self,
        partition: usize,
        context: Arc<TaskContext>,
    ) -> datafusion::common::Result<SendableRecordBatchStream> {
        let mut input_stream = self.input.execute(partition, context)?;
        let ir = self.ir.clone();
        let compiled = self.compiled.clone();
        let schema = self.schema.clone();
        let is_partial = self.is_partial;

        let fut = async move {
            let num_gkeys = ir.group_keys.len();
            let stride = ir.acc_stride_u64.max(1);

            let mut ht_cap: usize = if num_gkeys == 0 { 1 } else { 256 };
            let mut max_groups: usize = if num_gkeys == 0 { 1 } else { 192 };
            let mut ht_keys: Vec<u64> = vec![0u64; ht_cap * num_gkeys.max(1) * 2];
            let mut ht_gids: Vec<i32> = vec![-1i32; ht_cap];
            let mut acc: Vec<u64> = vec![0u64; max_groups * stride];
            let mut state: [i64; 3] = [0, (ht_cap - 1) as i64, max_groups as i64];

            let mut col_descs: Vec<u64> = vec![0u64; ir.col_types.len() * 3];

            while let Some(batch_res) = input_stream.next().await {
                let batch = batch_res?;
                let num_rows = batch.num_rows();
                if num_rows == 0 {
                    continue;
                }

                // Extract zero-copy column pointers and null bitmaps
                let mut any_nulls = false;
                for (ir_c, (&in_c, &ct)) in ir
                    .input_col_indices
                    .iter()
                    .zip(ir.col_types.iter())
                    .enumerate()
                {
                    let arr = batch.column(in_c);
                    let data_ptr = match ct {
                        ColType::F64 => {
                            let a = arr
                                .as_any()
                                .downcast_ref::<Float64Array>()
                                .ok_or_else(|| DataFusionError::Internal("Expected Float64Array".into()))?;
                            a.values().as_ptr() as u64
                        }
                        ColType::I64 => {
                            let a = arr
                                .as_any()
                                .downcast_ref::<Int64Array>()
                                .ok_or_else(|| DataFusionError::Internal("Expected Int64Array".into()))?;
                            a.values().as_ptr() as u64
                        }
                        ColType::I32 => {
                            if let Some(a) = arr.as_any().downcast_ref::<Date32Array>() {
                                a.values().as_ptr() as u64
                            } else if let Some(a) = arr.as_any().downcast_ref::<Int32Array>() {
                                a.values().as_ptr() as u64
                            } else {
                                return Err(DataFusionError::Internal("Expected Date32/Int32Array".into()));
                            }
                        }
                        ColType::Utf8View => {
                            let a = arr
                                .as_any()
                                .downcast_ref::<StringViewArray>()
                                .ok_or_else(|| DataFusionError::Internal("Expected StringViewArray".into()))?;
                            a.views().as_ptr() as u64
                        }
                    };
                    let (null_ptr, null_off) = if arr.null_count() > 0 {
                        any_nulls = true;
                        let nb = arr.nulls().unwrap();
                        (nb.inner().values().as_ptr() as u64, nb.inner().offset() as u64)
                    } else {
                        (0u64, 0u64)
                    };
                    col_descs[ir_c * 3] = data_ptr;
                    col_descs[ir_c * 3 + 1] = null_ptr;
                    col_descs[ir_c * 3 + 2] = null_off;
                }

                // Execute fused JIT kernel (with automatic resize loop if cardinality grows)
                let mut start_row: usize = 0;
                while start_row < num_rows {
                    let rem = num_rows - start_row;
                    let mut slice_descs = col_descs.clone();
                    if start_row > 0 {
                        for (ir_c, &ct) in ir.col_types.iter().enumerate() {
                            let elem_sz: u64 = match ct {
                                ColType::F64 | ColType::I64 => 8,
                                ColType::I32 => 4,
                                ColType::Utf8View => 16,
                            };
                            slice_descs[ir_c * 3] += (start_row as u64) * elem_sz;
                            if slice_descs[ir_c * 3 + 1] != 0 {
                                slice_descs[ir_c * 3 + 2] += start_row as u64;
                            }
                        }
                    }

                    let ret = match &compiled {
                        CompiledBackend::Cranelift(k) => unsafe {
                            k.execute_batch(
                                rem as i64,
                                slice_descs.as_ptr(),
                                ht_keys.as_mut_ptr(),
                                ht_gids.as_mut_ptr(),
                                acc.as_mut_ptr(),
                                state.as_mut_ptr(),
                                any_nulls,
                            )
                        },
                        CompiledBackend::Java25C2(k) => unsafe {
                            k.execute_batch(
                                rem as i64,
                                slice_descs.as_ptr(),
                                ht_keys.as_mut_ptr(),
                                ht_gids.as_mut_ptr(),
                                acc.as_mut_ptr(),
                                state.as_mut_ptr(),
                                any_nulls,
                            )
                            .map_err(DataFusionError::Execution)?
                        },
                    };

                    if ret == 0 {
                        break;
                    } else {
                        // Resize hash table and resume from start_row + (ret - 1)
                        let processed = (ret - 1) as usize;
                        start_row += processed;
                        let new_cap = ht_cap * 2;
                        let new_max = (new_cap * 3) / 4;
                        let new_mask = (new_cap - 1) as u64;
                        let mut new_keys = vec![0u64; new_cap * num_gkeys * 2];
                        let mut new_gids = vec![-1i32; new_cap];

                        for old_slot in 0..ht_cap {
                            let gid = ht_gids[old_slot];
                            if gid >= 0 {
                                let mut h: u64 = 0;
                                for k in 0..num_gkeys {
                                    let lo = ht_keys[(old_slot * num_gkeys + k) * 2];
                                    let hi = ht_keys[(old_slot * num_gkeys + k) * 2 + 1];
                                    h = h
                                        .wrapping_mul(0x9e3779b97f4a7c15)
                                        ^ lo
                                        ^ hi.wrapping_mul(0x517cc1b727220a95);
                                }
                                let mut p = (((h ^ (h >> 32)).wrapping_mul(0x9e3779b97f4a7c15)) >> 40) & new_mask;
                                while new_gids[p as usize] >= 0 {
                                    p = (p + 1) & new_mask;
                                }
                                new_gids[p as usize] = gid;
                                for k in 0..num_gkeys {
                                    new_keys[(p as usize * num_gkeys + k) * 2] = ht_keys[(old_slot * num_gkeys + k) * 2];
                                    new_keys[(p as usize * num_gkeys + k) * 2 + 1] = ht_keys[(old_slot * num_gkeys + k) * 2 + 1];
                                }
                            }
                        }
                        ht_cap = new_cap;
                        max_groups = new_max;
                        ht_keys = new_keys;
                        ht_gids = new_gids;
                        acc.resize(max_groups * stride, 0u64);
                        state[1] = new_mask as i64;
                        state[2] = max_groups as i64;
                    }
                }
            }

            // Materialize final partial/single output RecordBatch
            let num_out_groups = if num_gkeys == 0 {
                1usize
            } else {
                state[0] as usize
            };

            let mut out_cols: Vec<ArrayRef> = Vec::with_capacity(schema.fields().len());

            if num_gkeys > 0 {
                // Invert ht_gids -> keys by dense gid (0..num_out_groups)
                let mut gid_keys: Vec<(u64, u64)> = vec![(0, 0); num_out_groups * num_gkeys];
                for slot in 0..ht_cap {
                    let gid = ht_gids[slot];
                    if gid >= 0 {
                        let g = gid as usize;
                        for k in 0..num_gkeys {
                            let lo = ht_keys[(slot * num_gkeys + k) * 2];
                            let hi = ht_keys[(slot * num_gkeys + k) * 2 + 1];
                            gid_keys[g * num_gkeys + k] = (lo, hi);
                        }
                    }
                }

                for (k, &(_ir_c, ct)) in ir.group_keys.iter().enumerate() {
                    let field_dt = schema.field(k).data_type();
                    match ct {
                        ColType::Utf8View => {
                            let mut vals: Vec<String> = Vec::with_capacity(num_out_groups);
                            for g in 0..num_out_groups {
                                let (lo, hi) = gid_keys[g * num_gkeys + k];
                                let mut buf = [0u8; 16];
                                buf[0..8].copy_from_slice(&lo.to_le_bytes());
                                buf[8..16].copy_from_slice(&hi.to_le_bytes());
                                let len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
                                let s = std::str::from_utf8(&buf[4..4 + len.min(12)]).unwrap_or("");
                                vals.push(s.to_string());
                            }
                            out_cols.push(Arc::new(StringViewArray::from(vals)));
                        }
                        ColType::I64 => {
                            let vals: Vec<i64> = (0..num_out_groups)
                                .map(|g| gid_keys[g * num_gkeys + k].0 as i64)
                                .collect();
                            out_cols.push(Arc::new(Int64Array::from(vals)));
                        }
                        ColType::I32 => {
                            let vals: Vec<i32> = (0..num_out_groups)
                                .map(|g| gid_keys[g * num_gkeys + k].0 as i32)
                                .collect();
                            if matches!(field_dt, DataType::Date32) {
                                out_cols.push(Arc::new(Date32Array::from(vals)));
                            } else {
                                out_cols.push(Arc::new(Int32Array::from(vals)));
                            }
                        }
                        ColType::F64 => unreachable!(),
                    }
                }
            }

            // Emit aggregate state / final columns
            for agg in &ir.aggs {
                let off = agg.acc_offset_u64;
                match agg.kind {
                    AggKind::SumF64 => {
                        let vals: Vec<Option<f64>> = (0..num_out_groups)
                            .map(|g| {
                                let cnt = acc[g * stride + off + 1];
                                if cnt == 0 {
                                    None
                                } else {
                                    Some(f64::from_bits(acc[g * stride + off]))
                                }
                            })
                            .collect();
                        out_cols.push(Arc::new(Float64Array::from(vals)));
                    }
                    AggKind::SumI64 => {
                        let vals: Vec<Option<i64>> = (0..num_out_groups)
                            .map(|g| {
                                let cnt = acc[g * stride + off + 1];
                                if cnt == 0 {
                                    None
                                } else {
                                    Some(acc[g * stride + off] as i64)
                                }
                            })
                            .collect();
                        out_cols.push(Arc::new(Int64Array::from(vals)));
                    }
                    AggKind::AvgF64 => {
                        if is_partial {
                            let cnts: Vec<Option<u64>> = (0..num_out_groups)
                                .map(|g| Some(acc[g * stride + off + 1]))
                                .collect();
                            let sums: Vec<Option<f64>> = (0..num_out_groups)
                                .map(|g| {
                                    let cnt = acc[g * stride + off + 1];
                                    if cnt == 0 {
                                        None
                                    } else {
                                        Some(f64::from_bits(acc[g * stride + off]))
                                    }
                                })
                                .collect();
                            out_cols.push(Arc::new(UInt64Array::from(cnts)));
                            out_cols.push(Arc::new(Float64Array::from(sums)));
                        } else {
                            let avgs: Vec<Option<f64>> = (0..num_out_groups)
                                .map(|g| {
                                    let cnt = acc[g * stride + off + 1];
                                    if cnt == 0 {
                                        None
                                    } else {
                                        Some(f64::from_bits(acc[g * stride + off]) / (cnt as f64))
                                    }
                                })
                                .collect();
                            out_cols.push(Arc::new(Float64Array::from(avgs)));
                        }
                    }
                    AggKind::CountAll | AggKind::CountExpr => {
                        let cnts: Vec<i64> = (0..num_out_groups)
                            .map(|g| acc[g * stride + off] as i64)
                            .collect();
                        out_cols.push(Arc::new(Int64Array::from(cnts)));
                    }
                }
            }

            let batch = RecordBatch::try_new(schema.clone(), out_cols)?;
            Ok(batch)
        };

        let stream = futures::stream::once(fut);
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            self.schema.clone(),
            stream,
        )))
    }
}
