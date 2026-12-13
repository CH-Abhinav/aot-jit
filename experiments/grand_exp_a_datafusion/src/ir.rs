use std::collections::HashMap;
use std::sync::Arc;

use datafusion::arrow::datatypes::{DataType, SchemaRef};
use datafusion::common::ScalarValue;
use datafusion::logical_expr::Operator;
use datafusion::physical_expr::expressions::{
    BinaryExpr, CaseExpr, CastExpr, Column, InListExpr, Literal,
};
use datafusion::physical_expr::PhysicalExpr;
use datafusion::physical_plan::aggregates::{AggregateExec, AggregateMode};
#[allow(deprecated)]
use datafusion::physical_plan::coalesce_batches::CoalesceBatchesExec;
use datafusion::physical_plan::filter::FilterExec;
use datafusion::physical_plan::projection::ProjectionExec;
use datafusion::physical_plan::ExecutionPlan;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColType {
    F64 = 0,
    I64 = 1,
    I32 = 2, // Int32 or Date32
    Utf8View = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArithOp {
    Add = 0,
    Sub = 1,
    Mul = 2,
    Div = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq = 0,
    Neq = 1,
    Lt = 2,
    LtEq = 3,
    Gt = 4,
    GtEq = 5,
}

#[derive(Debug, Clone)]
pub enum JitExpr {
    ColF64(usize),
    ColI64(usize),
    ColI32(usize),
    LitF64(f64),
    LitI64(i64),
    LitI32(i32),
    BinOpF64(ArithOp, Box<JitExpr>, Box<JitExpr>),
    BinOpI64(ArithOp, Box<JitExpr>, Box<JitExpr>),
    CmpF64(CmpOp, Box<JitExpr>, Box<JitExpr>),
    CmpI64(CmpOp, Box<JitExpr>, Box<JitExpr>),
    CmpI32(CmpOp, Box<JitExpr>, Box<JitExpr>),
    CmpUtf8ViewLit { is_neq: bool, col_idx: usize, lo: u64, hi: u64 },
    And(Box<JitExpr>, Box<JitExpr>),
    Or(Box<JitExpr>, Box<JitExpr>),
    CastI32ToF64(Box<JitExpr>),
    CastI64ToF64(Box<JitExpr>),
    CastI32ToI64(Box<JitExpr>),
    CaseI64 { branches: Vec<(JitExpr, JitExpr)>, else_expr: Box<JitExpr> },
    CaseF64 { branches: Vec<(JitExpr, JitExpr)>, else_expr: Box<JitExpr> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExprValType {
    F64,
    I64,
    I32,
    Bool,
}

impl JitExpr {
    pub fn val_type(&self) -> ExprValType {
        match self {
            JitExpr::ColF64(_) | JitExpr::LitF64(_) | JitExpr::BinOpF64(..)
            | JitExpr::CastI32ToF64(_) | JitExpr::CastI64ToF64(_) | JitExpr::CaseF64 { .. } => ExprValType::F64,
            JitExpr::ColI64(_) | JitExpr::LitI64(_) | JitExpr::BinOpI64(..)
            | JitExpr::CastI32ToI64(_) | JitExpr::CaseI64 { .. } => ExprValType::I64,
            JitExpr::ColI32(_) | JitExpr::LitI32(_) => ExprValType::I32,
            JitExpr::CmpF64(..) | JitExpr::CmpI64(..) | JitExpr::CmpI32(..)
            | JitExpr::CmpUtf8ViewLit { .. } | JitExpr::And(..) | JitExpr::Or(..) => ExprValType::Bool,
        }
    }

    pub fn col_mask(&self) -> u64 {
        match self {
            JitExpr::ColF64(c) | JitExpr::ColI64(c) | JitExpr::ColI32(c)
            | JitExpr::CmpUtf8ViewLit { col_idx: c, .. } => {
                if *c < 64 { 1u64 << *c } else { 0 }
            }
            JitExpr::LitF64(_) | JitExpr::LitI64(_) | JitExpr::LitI32(_) => 0,
            JitExpr::BinOpF64(_, l, r) | JitExpr::BinOpI64(_, l, r)
            | JitExpr::CmpF64(_, l, r) | JitExpr::CmpI64(_, l, r) | JitExpr::CmpI32(_, l, r)
            | JitExpr::And(l, r) | JitExpr::Or(l, r) => l.col_mask() | r.col_mask(),
            JitExpr::CastI32ToF64(e) | JitExpr::CastI64ToF64(e) | JitExpr::CastI32ToI64(e) => e.col_mask(),
            JitExpr::CaseI64 { branches, else_expr } | JitExpr::CaseF64 { branches, else_expr } => {
                let mut m = else_expr.col_mask();
                for (c, t) in branches {
                    m |= c.col_mask() | t.col_mask();
                }
                m
            }
        }
    }

    pub fn serialize(&self, out: &mut Vec<u8>) {
        match self {
            JitExpr::ColF64(c) => { out.push(1); out.extend_from_slice(&(*c as u32).to_le_bytes()); }
            JitExpr::ColI64(c) => { out.push(2); out.extend_from_slice(&(*c as u32).to_le_bytes()); }
            JitExpr::ColI32(c) => { out.push(3); out.extend_from_slice(&(*c as u32).to_le_bytes()); }
            JitExpr::LitF64(v) => { out.push(4); out.extend_from_slice(&v.to_le_bytes()); }
            JitExpr::LitI64(v) => { out.push(5); out.extend_from_slice(&v.to_le_bytes()); }
            JitExpr::LitI32(v) => { out.push(6); out.extend_from_slice(&v.to_le_bytes()); }
            JitExpr::BinOpF64(op, l, r) => { out.push(7); out.push(*op as u8); l.serialize(out); r.serialize(out); }
            JitExpr::BinOpI64(op, l, r) => { out.push(8); out.push(*op as u8); l.serialize(out); r.serialize(out); }
            JitExpr::CmpF64(op, l, r) => { out.push(9); out.push(*op as u8); l.serialize(out); r.serialize(out); }
            JitExpr::CmpI64(op, l, r) => { out.push(10); out.push(*op as u8); l.serialize(out); r.serialize(out); }
            JitExpr::CmpI32(op, l, r) => { out.push(11); out.push(*op as u8); l.serialize(out); r.serialize(out); }
            JitExpr::CmpUtf8ViewLit { is_neq, col_idx, lo, hi } => {
                out.push(12);
                out.push(if *is_neq { 1 } else { 0 });
                out.extend_from_slice(&(*col_idx as u32).to_le_bytes());
                out.extend_from_slice(&lo.to_le_bytes());
                out.extend_from_slice(&hi.to_le_bytes());
            }
            JitExpr::And(l, r) => { out.push(13); l.serialize(out); r.serialize(out); }
            JitExpr::Or(l, r) => { out.push(14); l.serialize(out); r.serialize(out); }
            JitExpr::CastI32ToF64(e) => { out.push(15); e.serialize(out); }
            JitExpr::CastI64ToF64(e) => { out.push(16); e.serialize(out); }
            JitExpr::CastI32ToI64(e) => { out.push(17); e.serialize(out); }
            JitExpr::CaseI64 { branches, else_expr } => {
                out.push(18);
                out.extend_from_slice(&(branches.len() as u32).to_le_bytes());
                for (c, t) in branches { c.serialize(out); t.serialize(out); }
                else_expr.serialize(out);
            }
            JitExpr::CaseF64 { branches, else_expr } => {
                out.push(19);
                out.extend_from_slice(&(branches.len() as u32).to_le_bytes());
                for (c, t) in branches { c.serialize(out); t.serialize(out); }
                else_expr.serialize(out);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggKind {
    SumF64 = 0,
    SumI64 = 1,
    AvgF64 = 2,
    CountAll = 3,
    CountExpr = 4,
}

#[derive(Debug, Clone)]
pub struct JitAggSpec {
    pub kind: AggKind,
    pub acc_offset_u64: usize,
    pub col_mask: u64,
    pub expr: Option<JitExpr>,
}

#[derive(Debug, Clone)]
pub struct JitPipelineIR {
    /// Maps compact IR col_idx (0..num_cols) -> physical column index in input RecordBatch
    pub input_col_indices: Vec<usize>,
    pub col_types: Vec<ColType>,
    pub filter: Option<(JitExpr, u64)>,
    pub group_keys: Vec<(usize, ColType)>, // (compact ir col_idx, ColType)
    pub aggs: Vec<JitAggSpec>,
    pub acc_stride_u64: usize,
}

impl JitPipelineIR {
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&(self.col_types.len() as u32).to_le_bytes());
        for &ct in &self.col_types {
            out.push(ct as u8);
        }
        match &self.filter {
            Some((expr, mask)) => {
                out.push(1);
                expr.serialize(&mut out);
                out.extend_from_slice(&mask.to_le_bytes());
            }
            None => out.push(0),
        }
        out.extend_from_slice(&(self.group_keys.len() as u32).to_le_bytes());
        for &(c, ct) in &self.group_keys {
            out.extend_from_slice(&(c as u32).to_le_bytes());
            out.push(ct as u8);
        }
        out.extend_from_slice(&(self.aggs.len() as u32).to_le_bytes());
        for agg in &self.aggs {
            out.push(agg.kind as u8);
            out.extend_from_slice(&(agg.acc_offset_u64 as u32).to_le_bytes());
            out.extend_from_slice(&agg.col_mask.to_le_bytes());
            if let Some(expr) = &agg.expr {
                expr.serialize(&mut out);
            }
        }
        out.extend_from_slice(&(self.acc_stride_u64 as u32).to_le_bytes());
        out
    }
}

pub struct LoweredPipeline {
    pub ir: JitPipelineIR,
    pub input: Arc<dyn ExecutionPlan>,
    pub output_schema: SchemaRef,
    pub is_partial: bool,
    pub fused_ops_desc: String,
}

pub fn encode_utf8_view_inline(s: &str) -> Option<(u64, u64)> {
    let bytes = s.as_bytes();
    if bytes.len() > 12 {
        return None;
    }
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    buf[4..4 + bytes.len()].copy_from_slice(bytes);
    let lo = u64::from_le_bytes(buf[0..8].try_into().unwrap());
    let hi = u64::from_le_bytes(buf[8..16].try_into().unwrap());
    Some((lo, hi))
}

struct LowerCtx {
    input_schema: SchemaRef,
    proj_exprs: Option<Vec<Arc<dyn PhysicalExpr>>>,
    filter_proj: Option<Vec<usize>>,
    col_map: HashMap<usize, usize>, // input_col_idx -> compact ir_col_idx
    input_col_indices: Vec<usize>,
    col_types: Vec<ColType>,
}

impl LowerCtx {
    fn register_input_col(&mut self, input_col_idx: usize) -> Option<(usize, ColType)> {
        if let Some(&ir_idx) = self.col_map.get(&input_col_idx) {
            return Some((ir_idx, self.col_types[ir_idx]));
        }
        if self.input_col_indices.len() >= 64 {
            return None;
        }
        let dt = self.input_schema.field(input_col_idx).data_type();
        let ct = match dt {
            DataType::Float64 => ColType::F64,
            DataType::Int64 => ColType::I64,
            DataType::Int32 | DataType::Date32 => ColType::I32,
            DataType::Utf8View => ColType::Utf8View,
            _ => return None,
        };
        let ir_idx = self.input_col_indices.len();
        self.input_col_indices.push(input_col_idx);
        self.col_types.push(ct);
        self.col_map.insert(input_col_idx, ir_idx);
        Some((ir_idx, ct))
    }

    /// Lower an expression evaluated in the AggregateExec's input schema
    fn lower_agg_expr(&mut self, expr: &Arc<dyn PhysicalExpr>) -> Option<JitExpr> {
        self.lower_expr_inner(expr, true, true)
    }

    /// Lower an expression evaluated in the FilterExec's input schema (= underlying input schema)
    fn lower_filter_expr(&mut self, expr: &Arc<dyn PhysicalExpr>) -> Option<JitExpr> {
        self.lower_expr_inner(expr, false, false)
    }

    fn lower_expr_inner(
        &mut self,
        expr: &Arc<dyn PhysicalExpr>,
        use_proj: bool,
        use_filter_proj: bool,
    ) -> Option<JitExpr> {
        let any: &dyn std::any::Any = expr.as_ref();

        if let Some(col) = any.downcast_ref::<Column>() {
            let idx = col.index();
            if use_proj {
                if let Some(proj) = self.proj_exprs.clone() {
                    let sub = proj.get(idx)?;
                    return self.lower_expr_inner(sub, false, use_filter_proj);
                }
            }
            let input_idx = if use_filter_proj {
                if let Some(fp) = &self.filter_proj {
                    *fp.get(idx)?
                } else {
                    idx
                }
            } else {
                idx
            };
            let (ir_idx, ct) = self.register_input_col(input_idx)?;
            return match ct {
                ColType::F64 => Some(JitExpr::ColF64(ir_idx)),
                ColType::I64 => Some(JitExpr::ColI64(ir_idx)),
                ColType::I32 => Some(JitExpr::ColI32(ir_idx)),
                ColType::Utf8View => None, // bare Utf8View only valid in CmpUtf8ViewLit or group key
            };
        }

        if let Some(lit) = any.downcast_ref::<Literal>() {
            return match lit.value() {
                ScalarValue::Float64(Some(v)) => Some(JitExpr::LitF64(*v)),
                ScalarValue::Int64(Some(v)) => Some(JitExpr::LitI64(*v)),
                ScalarValue::Int32(Some(v)) | ScalarValue::Date32(Some(v)) => Some(JitExpr::LitI32(*v)),
                _ => None,
            };
        }

        if let Some(cast) = any.downcast_ref::<CastExpr>() {
            let inner = self.lower_expr_inner(cast.expr(), use_proj, use_filter_proj)?;
            return match (inner.val_type(), cast.cast_type()) {
                (ExprValType::F64, DataType::Float64) => Some(inner),
                (ExprValType::I64, DataType::Int64) => Some(inner),
                (ExprValType::I32, DataType::Int32 | DataType::Date32) => Some(inner),
                (ExprValType::I32, DataType::Float64) => Some(JitExpr::CastI32ToF64(Box::new(inner))),
                (ExprValType::I64, DataType::Float64) => Some(JitExpr::CastI64ToF64(Box::new(inner))),
                (ExprValType::I32, DataType::Int64) => Some(JitExpr::CastI32ToI64(Box::new(inner))),
                _ => None,
            };
        }

        if let Some(in_list) = any.downcast_ref::<InListExpr>() {
            let mut acc: Option<JitExpr> = None;
            let negated = in_list.negated();
            for item in in_list.list() {
                let cmp = self.lower_eq_pair(in_list.expr(), item, negated, use_proj, use_filter_proj)?;
                acc = Some(match acc {
                    None => cmp,
                    Some(prev) => {
                        if negated {
                            JitExpr::And(Box::new(prev), Box::new(cmp))
                        } else {
                            JitExpr::Or(Box::new(prev), Box::new(cmp))
                        }
                    }
                });
            }
            return acc;
        }

        if let Some(case) = any.downcast_ref::<CaseExpr>() {
            if case.expr().is_some() {
                return None; // Only searched CASE WHEN cond THEN val ...
            }
            let else_e = case.else_expr()?;
            let else_jit = self.lower_expr_inner(else_e, use_proj, use_filter_proj)?;
            let target_ty = else_jit.val_type();
            let mut branches = Vec::new();
            for (w, t) in case.when_then_expr() {
                let w_jit = self.lower_expr_inner(w, use_proj, use_filter_proj)?;
                let t_jit = self.lower_expr_inner(t, use_proj, use_filter_proj)?;
                if w_jit.val_type() != ExprValType::Bool || t_jit.val_type() != target_ty {
                    return None;
                }
                branches.push((w_jit, t_jit));
            }
            return match target_ty {
                ExprValType::I64 => Some(JitExpr::CaseI64 { branches, else_expr: Box::new(else_jit) }),
                ExprValType::F64 => Some(JitExpr::CaseF64 { branches, else_expr: Box::new(else_jit) }),
                _ => None,
            };
        }

        if let Some(bin) = any.downcast_ref::<BinaryExpr>() {
            let op = *bin.op();
            // Handle Utf8View == / != StringLiteral specially!
            if matches!(op, Operator::Eq | Operator::NotEq) {
                if let Some(str_cmp) = self.try_lower_utf8view_cmp(
                    bin.left(),
                    bin.right(),
                    op == Operator::NotEq,
                    use_proj,
                    use_filter_proj,
                ) {
                    return Some(str_cmp);
                }
            }

            let l = self.lower_expr_inner(bin.left(), use_proj, use_filter_proj)?;
            let r = self.lower_expr_inner(bin.right(), use_proj, use_filter_proj)?;

            match op {
                Operator::And => {
                    if l.val_type() == ExprValType::Bool && r.val_type() == ExprValType::Bool {
                        return Some(JitExpr::And(Box::new(l), Box::new(r)));
                    }
                    return None;
                }
                Operator::Or => {
                    if l.val_type() == ExprValType::Bool && r.val_type() == ExprValType::Bool {
                        return Some(JitExpr::Or(Box::new(l), Box::new(r)));
                    }
                    return None;
                }
                Operator::Plus | Operator::Minus | Operator::Multiply | Operator::Divide => {
                    let aop = match op {
                        Operator::Plus => ArithOp::Add,
                        Operator::Minus => ArithOp::Sub,
                        Operator::Multiply => ArithOp::Mul,
                        Operator::Divide => ArithOp::Div,
                        _ => unreachable!(),
                    };
                    return match (l.val_type(), r.val_type()) {
                        (ExprValType::F64, ExprValType::F64) => Some(JitExpr::BinOpF64(aop, Box::new(l), Box::new(r))),
                        (ExprValType::I64, ExprValType::I64) => Some(JitExpr::BinOpI64(aop, Box::new(l), Box::new(r))),
                        _ => None,
                    }
                }
                Operator::Eq | Operator::NotEq | Operator::Lt | Operator::LtEq | Operator::Gt | Operator::GtEq => {
                    let cop = match op {
                        Operator::Eq => CmpOp::Eq,
                        Operator::NotEq => CmpOp::Neq,
                        Operator::Lt => CmpOp::Lt,
                        Operator::LtEq => CmpOp::LtEq,
                        Operator::Gt => CmpOp::Gt,
                        Operator::GtEq => CmpOp::GtEq,
                        _ => unreachable!(),
                    };
                    return match (l.val_type(), r.val_type()) {
                        (ExprValType::F64, ExprValType::F64) => Some(JitExpr::CmpF64(cop, Box::new(l), Box::new(r))),
                        (ExprValType::I64, ExprValType::I64) => Some(JitExpr::CmpI64(cop, Box::new(l), Box::new(r))),
                        (ExprValType::I32, ExprValType::I32) => Some(JitExpr::CmpI32(cop, Box::new(l), Box::new(r))),
                        _ => None,
                    }
                }
                _ => return None,
            }
        }

        None
    }

    fn resolve_col_input_idx(
        &self,
        expr: &Arc<dyn PhysicalExpr>,
        use_proj: bool,
        use_filter_proj: bool,
    ) -> Option<usize> {
        let col = (expr.as_ref() as &dyn std::any::Any).downcast_ref::<Column>()?;
        let idx = col.index();
        if use_proj {
            if let Some(proj) = &self.proj_exprs {
                let sub = proj.get(idx)?;
                return self.resolve_col_input_idx(sub, false, use_filter_proj);
            }
        }
        if use_filter_proj {
            if let Some(fp) = &self.filter_proj {
                return fp.get(idx).copied();
            }
        }
        Some(idx)
    }

    fn extract_str_lit(expr: &Arc<dyn PhysicalExpr>) -> Option<&str> {
        let lit = (expr.as_ref() as &dyn std::any::Any).downcast_ref::<Literal>()?;
        match lit.value() {
            ScalarValue::Utf8(Some(s)) | ScalarValue::Utf8View(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    fn try_lower_utf8view_cmp(
        &mut self,
        left: &Arc<dyn PhysicalExpr>,
        right: &Arc<dyn PhysicalExpr>,
        is_neq: bool,
        use_proj: bool,
        use_filter_proj: bool,
    ) -> Option<JitExpr> {
        let (col_input_idx, s) = if let (Some(c), Some(s)) = (
            self.resolve_col_input_idx(left, use_proj, use_filter_proj),
            Self::extract_str_lit(right),
        ) {
            (c, s)
        } else if let (Some(c), Some(s)) = (
            self.resolve_col_input_idx(right, use_proj, use_filter_proj),
            Self::extract_str_lit(left),
        ) {
            (c, s)
        } else {
            return None;
        };
        let (ir_idx, ct) = self.register_input_col(col_input_idx)?;
        if ct != ColType::Utf8View {
            return None;
        }
        let (lo, hi) = encode_utf8_view_inline(s)?;
        Some(JitExpr::CmpUtf8ViewLit { is_neq, col_idx: ir_idx, lo, hi })
    }

    fn lower_eq_pair(
        &mut self,
        left: &Arc<dyn PhysicalExpr>,
        right: &Arc<dyn PhysicalExpr>,
        is_neq: bool,
        use_proj: bool,
        use_filter_proj: bool,
    ) -> Option<JitExpr> {
        if let Some(str_cmp) = self.try_lower_utf8view_cmp(left, right, is_neq, use_proj, use_filter_proj) {
            return Some(str_cmp);
        }
        let l = self.lower_expr_inner(left, use_proj, use_filter_proj)?;
        let r = self.lower_expr_inner(right, use_proj, use_filter_proj)?;
        let cop = if is_neq { CmpOp::Neq } else { CmpOp::Eq };
        match (l.val_type(), r.val_type()) {
            (ExprValType::F64, ExprValType::F64) => Some(JitExpr::CmpF64(cop, Box::new(l), Box::new(r))),
            (ExprValType::I64, ExprValType::I64) => Some(JitExpr::CmpI64(cop, Box::new(l), Box::new(r))),
            (ExprValType::I32, ExprValType::I32) => Some(JitExpr::CmpI32(cop, Box::new(l), Box::new(r))),
            _ => None,
        }
    }
}

pub fn lower_from_datafusion(agg: &AggregateExec) -> Option<LoweredPipeline> {
    let is_partial = match agg.mode() {
        AggregateMode::Partial => true,
        AggregateMode::Single => false,
        _ => return None, // Never replace Final / FinalPartitioned
    };
    if agg.group_expr().has_grouping_set() || agg.limit_options().is_some() {
        return None;
    }

    // Peel off optional CoalesceBatchesExec -> ProjectionExec -> FilterExec
    let mut cur: Arc<dyn ExecutionPlan> = agg.input().clone();
    let mut fused_ops: Vec<&str> = vec!["AggregateExec(Partial)"];

    #[allow(deprecated)]
    if let Some(cb) = (cur.as_ref() as &dyn std::any::Any).downcast_ref::<CoalesceBatchesExec>() {
        cur = cb.input().clone();
        fused_ops.push("CoalesceBatchesExec");
    }

    let mut proj_exprs: Option<Vec<Arc<dyn PhysicalExpr>>> = None;
    if let Some(proj) = (cur.as_ref() as &dyn std::any::Any).downcast_ref::<ProjectionExec>() {
        proj_exprs = Some(proj.expr().iter().map(|pe| pe.expr.clone()).collect());
        cur = proj.input().clone();
        fused_ops.push("ProjectionExec");
    }

    let mut filter_pred: Option<Arc<dyn PhysicalExpr>> = None;
    let mut filter_proj: Option<Vec<usize>> = None;
    if let Some(filt) = (cur.as_ref() as &dyn std::any::Any).downcast_ref::<FilterExec>() {
        filter_pred = Some(filt.predicate().clone());
        filter_proj = filt.projection().as_ref().map(|p| p.to_vec());
        cur = filt.input().clone();
        fused_ops.push("FilterExec");
    }

    let input_schema = cur.schema();
    let mut ctx = LowerCtx {
        input_schema,
        proj_exprs,
        filter_proj,
        col_map: HashMap::new(),
        input_col_indices: Vec::new(),
        col_types: Vec::new(),
    };

    // 1. Lower Filter predicate (if any)
    let filter = if let Some(pred) = &filter_pred {
        let jit_pred = ctx.lower_filter_expr(pred)?;
        if jit_pred.val_type() != ExprValType::Bool {
            return None;
        }
        let mask = jit_pred.col_mask();
        Some((jit_pred, mask))
    } else {
        None
    };

    // 2. Lower Group-By keys
    let mut group_keys = Vec::new();
    for (g_expr, _name) in agg.group_expr().expr() {
        let input_col_idx = ctx.resolve_col_input_idx(g_expr, true, true)?;
        let (ir_idx, ct) = ctx.register_input_col(input_col_idx)?;
        if ct == ColType::F64 {
            return None; // fallback for float group keys
        }
        group_keys.push((ir_idx, ct));
    }

    // 3. Lower Aggregate expressions
    let mut aggs = Vec::new();
    let mut acc_offset = 0usize;
    for aggr in agg.aggr_expr() {
        if aggr.is_distinct() || aggr.ignore_nulls() || !aggr.order_bys().is_empty() {
            return None;
        }
        let fn_name = aggr.fun().name();
        let args = aggr.expressions();
        match fn_name {
            "sum" => {
                if args.len() != 1 { return None; }
                let e = ctx.lower_agg_expr(&args[0])?;
                let mask = e.col_mask();
                let kind = match e.val_type() {
                    ExprValType::F64 => AggKind::SumF64,
                    ExprValType::I64 => AggKind::SumI64,
                    _ => return None,
                };
                aggs.push(JitAggSpec { kind, acc_offset_u64: acc_offset, col_mask: mask, expr: Some(e) });
                acc_offset += 2; // [sum, non_null_count]
            }
            "avg" => {
                if args.len() != 1 { return None; }
                let e = ctx.lower_agg_expr(&args[0])?;
                if e.val_type() != ExprValType::F64 { return None; }
                let mask = e.col_mask();
                aggs.push(JitAggSpec { kind: AggKind::AvgF64, acc_offset_u64: acc_offset, col_mask: mask, expr: Some(e) });
                acc_offset += 2; // [sum, non_null_count]
            }
            "count" => {
                if args.len() != 1 { return None; }
                // COUNT(*) in DataFusion is count(Literal(Int64(1))) or count(Literal(Utf8(...)))
                if let Some(lit) = (args[0].as_ref() as &dyn std::any::Any).downcast_ref::<Literal>() {
                    if !lit.value().is_null() {
                        aggs.push(JitAggSpec { kind: AggKind::CountAll, acc_offset_u64: acc_offset, col_mask: 0, expr: None });
                        acc_offset += 1;
                        continue;
                    }
                }
                let e = ctx.lower_agg_expr(&args[0])?;
                let mask = e.col_mask();
                aggs.push(JitAggSpec { kind: AggKind::CountExpr, acc_offset_u64: acc_offset, col_mask: mask, expr: Some(e) });
                acc_offset += 1;
            }
            _ => return None,
        }
    }

    let ir = JitPipelineIR {
        input_col_indices: ctx.input_col_indices,
        col_types: ctx.col_types,
        filter,
        group_keys,
        aggs,
        acc_stride_u64: acc_offset,
    };

    Some(LoweredPipeline {
        ir,
        input: cur,
        output_schema: agg.schema(),
        is_partial,
        fused_ops_desc: fused_ops.join(" -> "),
    })
}
