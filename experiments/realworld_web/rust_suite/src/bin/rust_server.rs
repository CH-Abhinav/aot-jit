use std::env;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use jni::objects::{JByteArray, JValue};
use jni::{InitArgsBuilder, JNIVersion, JavaVM};

use website_core::CoreState;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    PureRustAot,
    RustCranelift,
    RustToJavaStatic,
    RustToJavaC2,
}

struct AppState {
    core: CoreState,
    mode: Mode,
    jvm: Option<JavaVM>,
}

fn call_jvm_render(jvm: &JavaVM, cat_id: i32, rows: &[website_core::ProductRow], use_c2: bool) -> Vec<u8> {
    let mut env = jvm.attach_current_thread_permanently().unwrap();
    let n = rows.len();
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let prices: Vec<f64> = rows.iter().map(|r| r.price).collect();
    let stocks: Vec<i32> = rows.iter().map(|r| r.stock).collect();
    let ratings: Vec<f64> = rows.iter().map(|r| r.rating).collect();

    let j_ids = env.new_long_array(n as i32).unwrap();
    env.set_long_array_region(&j_ids, 0, &ids).unwrap();
    let j_prices = env.new_double_array(n as i32).unwrap();
    env.set_double_array_region(&j_prices, 0, &prices).unwrap();
    let j_stocks = env.new_int_array(n as i32).unwrap();
    env.set_int_array_region(&j_stocks, 0, &stocks).unwrap();
    let j_ratings = env.new_double_array(n as i32).unwrap();
    env.set_double_array_region(&j_ratings, 0, &ratings).unwrap();

    let method = if use_c2 { "jniRenderC2" } else { "jniRenderStatic" };
    let res = env
        .call_static_method(
            "bench/PricingEngine",
            method,
            "(I[J[D[I[DI)[B",
            &[
                JValue::Int(cat_id),
                JValue::Object(&j_ids),
                JValue::Object(&j_prices),
                JValue::Object(&j_stocks),
                JValue::Object(&j_ratings),
                JValue::Int(n as i32),
            ],
        )
        .unwrap()
        .l()
        .unwrap();

    let arr = JByteArray::from(res);
    let out = env.convert_byte_array(&arr).unwrap();
    // Clean up local refs explicitly on permanently-attached Tokio worker threads!
    let _ = env.delete_local_ref(j_ids);
    let _ = env.delete_local_ref(j_prices);
    let _ = env.delete_local_ref(j_stocks);
    let _ = env.delete_local_ref(j_ratings);
    let _ = env.delete_local_ref(arr);
    out
}

async fn handle_cat(Path(cat_id): Path<i32>, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let body: Vec<u8> = match state.mode {
        Mode::PureRustAot => state.core.render_cat_html(cat_id, false).into_bytes(),
        Mode::RustCranelift => state.core.render_cat_html(cat_id, true).into_bytes(),
        Mode::RustToJavaStatic => {
            let rows = state.core.query_cat(cat_id);
            call_jvm_render(state.jvm.as_ref().unwrap(), cat_id, &rows, false)
        }
        Mode::RustToJavaC2 => {
            let rows = state.core.query_cat(cat_id);
            call_jvm_render(state.jvm.as_ref().unwrap(), cat_id, &rows, true)
        }
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
}

async fn handle_buy(Path(item_id): Path<i32>, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.core.buy_item(item_id) {
        Ok(()) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            format!("{{\"ok\":true,\"id\":{}}}", item_id),
        ),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json")],
            "{\"ok\":false}".to_string(),
        ),
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().collect();
    let mode_str = args.get(1).map(|s| s.as_str()).unwrap_or("pure_rust_aot");
    let default_db = env::temp_dir().join("store_bench.db").to_string_lossy().into_owned();
    let db_path = args.get(2).map(|s| s.as_str()).unwrap_or(&default_db);
    let java_cp = args.get(3).map(|s| s.as_str()).unwrap_or("../java_suite/target/classes");
    let port: u16 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(8080);

    let mode = match mode_str {
        "pure_rust_aot" => Mode::PureRustAot,
        "rust_cranelift" => Mode::RustCranelift,
        "rust_to_java_static" => Mode::RustToJavaStatic,
        "rust_to_java_c2" => Mode::RustToJavaC2,
        other => panic!("Unknown mode: {}", other),
    };

    let jvm = if mode == Mode::RustToJavaStatic || mode == Mode::RustToJavaC2 {
        let cp_opt = format!("-Djava.class.path={}", java_cp);
        let jvm_args = InitArgsBuilder::new()
            .version(JNIVersion::V8)
            .option(&cp_opt)
            .option("-Xms128m")
            .option("-Xmx256m")
            .build()
            .unwrap();
        let vm = JavaVM::new(jvm_args).expect("Failed to boot embedded libjvm.so");
        // Pre-warm PricingEngine class & C2 pricer
        {
            let mut env = vm.attach_current_thread().unwrap();
            let _ = env.call_static_method(
                "bench/PricingEngine",
                "evalC2One",
                "(DDD)D",
                &[JValue::Double(10.0), JValue::Double(50.0), JValue::Double(4.5)],
            );
        }
        Some(vm)
    } else {
        None
    };

    let core = CoreState::open(db_path).expect("Failed to open SQLite WAL database");
    let state = Arc::new(AppState { core, mode, jvm });

    let app = Router::new()
        .route("/cat/{id}", get(handle_cat))
        .route("/buy/{id}", post(handle_buy))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{}", port))
        .await
        .unwrap();
    println!("READY {} on port {}", mode_str, port);
    axum::serve(listener, app).await.unwrap();
}
