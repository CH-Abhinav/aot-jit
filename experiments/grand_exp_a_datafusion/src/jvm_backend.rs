use std::sync::{Arc, OnceLock};
use jni::objects::{GlobalRef, JValue};
use jni::{InitArgsBuilder, JNIVersion, JavaVM};

use crate::ir::JitPipelineIR;

pub struct JvmRuntime {
    pub jvm: JavaVM,
    pub boot_ms: f64,
}

static JVM_RT: OnceLock<Result<Arc<JvmRuntime>, String>> = OnceLock::new();

pub fn get_or_boot_jvm(java_classpath: &str) -> Result<Arc<JvmRuntime>, String> {
    let res = JVM_RT.get_or_init(|| {
        let cp = java_classpath.to_string();
        // Boot JVM on a dedicated background thread with -Xrs so POSIX signals are not hijacked
        let handle = std::thread::spawn(move || -> Result<Arc<JvmRuntime>, String> {
            let t0 = std::time::Instant::now();
            let args = InitArgsBuilder::new()
                .version(JNIVersion::V8)
                .option("-Xrs")
                .option("-Xmx512m")
                .option("-Xms128m")
                .option("--enable-native-access=ALL-UNNAMED")
                .option(format!("-Djava.class.path={}", cp))
                .build()
                .map_err(|e| format!("InitArgsBuilder failed: {}", e))?;

            let jvm = JavaVM::new(args).map_err(|e| format!("JNI_CreateJavaVM failed: {}", e))?;
            let boot_ms = t0.elapsed().as_secs_f64() * 1e3;
            Ok(Arc::new(JvmRuntime { jvm, boot_ms }))
        });
        handle
            .join()
            .map_err(|_| "JVM boot thread panicked".to_string())?
    });
    res.clone()
}

pub struct JavaC2Kernel {
    pub rt: Arc<JvmRuntime>,
    pub kernel_obj: GlobalRef,
    pub emit_us: f64,
}

unsafe impl Send for JavaC2Kernel {}
unsafe impl Sync for JavaC2Kernel {}

impl JavaC2Kernel {
    pub fn compile(ir: &JitPipelineIR, java_classpath: &str) -> Result<Self, String> {
        let rt = get_or_boot_jvm(java_classpath)?;
        let ir_bytes = ir.serialize();

        let (kernel_obj, emit_us) = {
            let mut env = rt
                .jvm
                .attach_current_thread()
                .map_err(|e| format!("attach_current_thread failed: {}", e))?;

            let j_bytes = env
                .byte_array_from_slice(&ir_bytes)
                .map_err(|e| format!("byte_array_from_slice failed: {}", e))?;

            let cls = env
                .find_class("WholeStageJitCompiler")
                .map_err(|e| format!("find_class WholeStageJitCompiler failed: {}", e))?;

            let t0 = std::time::Instant::now();
            let obj = env
                .call_static_method(
                    &cls,
                    "compile",
                    "([B)LCompiledKernel;",
                    &[JValue::Object(&j_bytes)],
                )
                .map_err(|e| {
                    let _ = env.exception_describe();
                    format!("WholeStageJitCompiler.compile failed: {}", e)
                })?
                .l()
                .map_err(|e| format!("compile return not object: {}", e))?;
            let emit_us = t0.elapsed().as_secs_f64() * 1e6;

            let kernel_obj = env
                .new_global_ref(obj)
                .map_err(|e| format!("new_global_ref failed: {}", e))?;
            (kernel_obj, emit_us)
        };

        Ok(Self {
            rt,
            kernel_obj,
            emit_us,
        })
    }

    pub unsafe fn execute_batch(
        &self,
        num_rows: i64,
        col_descs: *const u64,
        ht_keys: *mut u64,
        ht_gids: *mut i32,
        acc: *mut u64,
        state: *mut i64,
        any_nulls: bool,
    ) -> Result<i32, String> {
        let mut env = self
            .rt
            .jvm
            .attach_current_thread()
            .map_err(|e| format!("attach_current_thread failed: {}", e))?;

        let ret = env
            .call_method(
                &self.kernel_obj,
                "executeBatch",
                "(IJJJJJI)I",
                &[
                    JValue::Int(num_rows as i32),
                    JValue::Long(col_descs as i64),
                    JValue::Long(ht_keys as i64),
                    JValue::Long(ht_gids as i64),
                    JValue::Long(acc as i64),
                    JValue::Long(state as i64),
                    JValue::Int(if any_nulls { 1 } else { 0 }),
                ],
            )
            .map_err(|e| {
                let _ = env.exception_describe();
                format!("CompiledKernel.executeBatch failed: {}", e)
            })?
            .i()
            .map_err(|e| format!("executeBatch return not int: {}", e))?;
        Ok(ret)
    }
}
