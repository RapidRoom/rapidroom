//! Which provider a "CPU" session really uses once OpenVINO is registered, read from ONNX
//! Runtime's own profile (#858). OpenVINO stays registered for the rest of the process, so this
//! runs alone:
//! RAPIDROOM_OPENVINO_RESOURCES=<folder with openvino-cpu/runtime> \
//!   cargo test --lib -- --ignored cpu_sessions_stay_on_onnx_runtime
use super::*;
use std::sync::OnceLock;

static PROFILES: OnceLock<PathBuf> = OnceLock::new();

/// Called by `session_builder` in tests: records a profile once the test below asked for it. The
/// number keeps the files apart: ONNX Runtime only adds the time in seconds.
pub(super) fn profiled(builder: SessionBuilder) -> ort::Result<SessionBuilder> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    Ok(match PROFILES.get() {
        Some(folder) => {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            builder.with_profiling(folder.join(format!("session-{number}")))?
        }
        None => builder,
    })
}

fn providers(mut session: Session) -> Vec<String> {
    let input = Tensor::from_array(Array::<f32, _>::ones((1, 3, 518, 518))).unwrap();
    let name = session.inputs()[0].name().to_string();
    session.run(ort::inputs![name => input]).unwrap();
    let file = session.end_profiling().unwrap();
    let events: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    fs::remove_file(file).unwrap();
    let mut used: Vec<String> = events
        .iter()
        .filter_map(|event| event["args"]["provider"].as_str())
        .map(str::to_string)
        .collect();
    used.sort();
    used.dedup();
    used
}

#[test]
#[ignore = "needs the staged OpenVINO runtime, alone in its process; see the file comment"]
fn cpu_sessions_stay_on_onnx_runtime_after_openvino_is_registered() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    ort::init_from(root.join("resources/libonnxruntime.so")).unwrap();
    let model = root.join("tests/fixtures/depth/channel-mean.onnx");
    let resources = PathBuf::from(std::env::var_os("RAPIDROOM_OPENVINO_RESOURCES").unwrap());
    let folder = tempfile::tempdir().unwrap();
    PROFILES.set(folder.path().to_path_buf()).unwrap();

    crate::ai::openvino_runtime::configure(&resources);
    if crate::ai::openvino_runtime::has_cpu() {
        // The trap: a session that names no provider moves to OpenVINO.
        let unnamed = session_builder().unwrap().commit_from_file(&model).unwrap();
        assert_eq!(providers(unnamed), ["OpenVINOExecutionProvider"]);
    } else {
        // OpenVINO has no device on a processor that is not from Intel.
        println!("OpenVINO offers no CPU here, so this run proves little");
    }

    let kinds = [SessionKind::OneShot, SessionKind::Persistent];
    let mut sessions = vec![
        ("load_session", load_session(&model).unwrap()),
        (
            "raw denoise",
            crate::ai::tree_denoise::cpu_session(&model).unwrap(),
        ),
    ];
    sessions.extend(kinds.map(|kind| {
        let session = create_session(&model, kind, false, None, &[]).unwrap();
        ("create_session", session)
    }));
    for (what, session) in sessions {
        assert_eq!(providers(session), ["CPUExecutionProvider"], "{what}");
    }
}
