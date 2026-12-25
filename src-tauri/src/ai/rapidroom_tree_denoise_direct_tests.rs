//! OpenVINO without its ONNX Runtime plugin (#858), with the real models. The plugin stays
//! registered for the rest of the process, so this runs alone:
//! RAPIDROOM_OPENVINO_RESOURCES=<folder with openvino-cpu/runtime> \
//! RAPIDROOM_TREE_MODELS=<folder with the Best and Fast models> \
//!   cargo test --lib -- --ignored openvino_without_the_plugin
//! RAPIDROOM_OKEINLA_MODEL=<file> adds Okeinla.
use super::*;
use crate::ai::device_fallback::DIRECT_OPENVINO;
use crate::ai::rapidroom_openvino_direct::Session as Direct;

const WIDTH: usize = 448;

/// Two overlapping tiles of a gradient with noise.
fn picture() -> Vec<f16> {
    let mut state = 7u64;
    (0..3 * WIDTH * TILE)
        .map(|i| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let noise = (state >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
            let ramp = (i % WIDTH) as f32 / WIDTH as f32;
            f16::from_f32((0.1 + 0.6 * ramp + 0.2 * noise).clamp(0., 1.))
        })
        .collect()
}

fn denoise(model: &ModelSession, job: &DenoiseJob) -> Result<Vec<f16>> {
    let session = &model.session;
    infer(&picture(), WIDTH, TILE, 12800, session, "test", job)
        .map_err(|error| model.engine_error(error))
}

fn difference<T: Copy + Into<f32>>(a: &[T], b: &[T]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(&a, &b)| (a.into() - b.into()).abs())
        .fold(0., f32::max)
}

/// Best time of a few runs, per tile, in seconds.
fn seconds(model: &ModelSession) -> f64 {
    let job = DenoiseJob::testing();
    let once = || {
        let started = std::time::Instant::now();
        denoise(model, &job).unwrap();
        started.elapsed().as_secs_f64() / 2.
    };
    (0..5).map(|_| once()).fold(f64::INFINITY, f64::min)
}

#[test]
#[ignore = "needs the staged OpenVINO runtime and the models, alone in its process; see the file comment"]
fn openvino_without_the_plugin_matches_onnx_runtime_and_falls_back_to_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    ort::init_from(root.join("resources/libonnxruntime.so")).unwrap();
    let models = PathBuf::from(std::env::var_os("RAPIDROOM_TREE_MODELS").unwrap());
    let resources = PathBuf::from(std::env::var_os("RAPIDROOM_OPENVINO_RESOURCES").unwrap());
    crate::ai::openvino_runtime::configure(&resources);
    let cpu = fs::read_to_string("/proc/cpuinfo").unwrap();
    println!(
        "{}, bf16: {}",
        cpu.lines().find(|l| l.contains("model name")).unwrap(),
        cpu.contains("bf16")
    );
    let job = DenoiseJob::testing();

    // A processor the plugin supports keeps it; every other one gets OpenVINO directly.
    let plugin = crate::ai::openvino_runtime::has_cpu();
    let mut from_plugin = Vec::new();
    for model in [&BEST, &FAST] {
        let chosen = model_session(&models.join(model.file)).unwrap();
        assert_eq!(chosen.direct_path.is_none(), plugin, "{}", model.name);
        assert!(chosen.profile.starts_with("OpenVINO CPU:"));
        from_plugin.push(plugin.then_some(chosen));
    }

    // SAFETY: this test runs alone in its process.
    unsafe { std::env::set_var("RAPIDROOM_OPENVINO_DIRECT", "1") };
    for (model, plugin) in [&BEST, &FAST].into_iter().zip(from_plugin) {
        let path = models.join(model.file);
        let direct = model_session(&path).unwrap();
        let onnx = onnx_cpu_session(&path).unwrap();
        assert_eq!(direct.direct_path.as_ref(), Some(&path));
        let ours = denoise(&direct, &job).unwrap();
        let reference = denoise(&onnx, &job).unwrap();
        let off = difference(&ours, &reference);
        assert!(off <= 0.001, "{}: {off}", model.name);
        if let Some(plugin) = plugin {
            assert_eq!(direct.profile, plugin.profile);
            // Both ask for f32, so this also holds on a processor with bf16.
            let off = difference(&ours, &denoise(&plugin, &job).unwrap());
            println!("{}: largest difference from the plugin {off}", model.name);
            assert_eq!(off, 0., "{}", model.name);
        }
        println!(
            "{}: OpenVINO {:.4} s, ONNX Runtime {:.4} s per tile, largest difference {off:.5}",
            model.name,
            seconds(&direct),
            seconds(&onnx)
        );

        // A cancel stops a running tile, and the session works afterwards.
        let mut session = Direct::new(&resources.join("openvino-cpu/runtime"), &path, 1).unwrap();
        let inputs = [
            (vec![1, 3, TILE, TILE], vec![f16::ONE; 3 * TILE * TILE]),
            (vec![1, 1], vec![f16::ONE]),
        ];
        assert!(session.run(&inputs, || true).is_err());
        assert_eq!(session.run(&inputs, || false).unwrap().0, [1, 3, 256, 256]);
    }

    // A model that cannot take these inputs fails; the job then runs on ONNX Runtime, and so does
    // everything after it until the AI sessions are reset.
    let path = models.join(FAST.file);
    let reference = denoise(&onnx_cpu_session(&path).unwrap(), &job).unwrap();
    let mut broken = model_session(&root.join("tests/fixtures/depth/channel-mean.onnx")).unwrap();
    broken.direct_path = Some(path.clone());
    assert!(denoise(&broken, &job).is_err());
    let models = [broken];
    let saved = run_on_cpu(&models, "test", &job, |m| denoise(&m[0], &job)).unwrap();
    assert!(saved == reference);
    assert!(DIRECT_OPENVINO.failed());
    let [broken] = models;
    assert!(usable(broken).unwrap().profile.starts_with("CPU:"));
    assert_eq!(model_session(&path).unwrap().direct_path, None);
    clear_cpu_fallbacks();
    assert!(model_session(&path).unwrap().direct_path.is_some());

    if let Some(path) = std::env::var_os("RAPIDROOM_OKEINLA_MODEL").map(PathBuf::from) {
        let mut state = 7u64;
        let input: Vec<f32> = (0..4 * 512 * 512)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                (state >> 40) as f32 / (1u64 << 24) as f32 * 0.5
            })
            .collect();
        let options = RunOptions::new().unwrap();
        let run = |model: ModelSession| {
            let mut session = model.session.lock().unwrap();
            let mut best = f64::INFINITY;
            let mut output = Vec::new();
            for _ in 0..3 {
                let inputs = vec![(vec![1, 4, 512, 512], input.clone())];
                let started = std::time::Instant::now();
                output = session.run(inputs, &options, &job).unwrap().1;
                best = best.min(started.elapsed().as_secs_f64());
            }
            (output, best)
        };
        let (ours, direct) = run(model_session(&path).unwrap());
        let (reference, onnx) = run(onnx_cpu_session(&path).unwrap());
        let off = difference(&ours, &reference);
        println!(
            "Okeinla: OpenVINO {direct:.3} s, ONNX Runtime {onnx:.3} s per tile, largest difference {off:.4}"
        );
        assert!(off < 0.1, "{off}");
    }
}
