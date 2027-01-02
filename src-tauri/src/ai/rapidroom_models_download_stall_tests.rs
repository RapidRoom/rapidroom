use super::*;
use std::net::TcpListener;

/// Answers with the headers and a few bytes of a 1000-byte body, then goes silent.
fn stalling_server() -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model.onnx", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 1024];
        let _ = std::io::Read::read(&mut stream, &mut request);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nabcdefghij")
            .unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_secs(8));
    });
    (url, handle)
}

#[tokio::test]
async fn a_stalled_download_fails_and_removes_its_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let tmp_path = dir.path().join(".model.onnx.download");
    let (url, _server) = stalling_server();
    let started = Instant::now();
    let error = fetch_to_file(
        &url,
        &tmp_path,
        Duration::from_millis(300),
        &|| false,
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("stalled"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!tmp_path.exists());
}

/// Jobs reads `cancelled`; an error alone is shown as a failed download.
#[test]
fn a_dropped_download_is_reported_as_cancelled() {
    let report = cancelled_download("Best");
    assert_eq!(report["name"], "Best");
    assert_eq!(report["cancelled"], true);
}

/// Whoever erased on the graphics card has only that model. Without a connection the CPU must be
/// able to use it (#1141).
#[test]
fn the_cpu_takes_the_erase_model_of_the_gpu_when_it_is_the_only_one() {
    let dir = tempfile::tempdir().unwrap();
    let full = dir.path().join(LAMA_FP32_FILENAME);
    assert!(!only_full_precision_lama(dir.path()).unwrap());
    fs::write(&full, b"model").unwrap();
    let (size, modified) = file_stamp(&full).unwrap();
    let sha256 = LAMA_FP32_SHA256.to_string();
    let verified = VerifiedModel {
        sha256,
        size,
        modified,
    };
    let ledger = HashMap::from([(LAMA_FP32_FILENAME, verified)]);
    fs::write(
        dir.path().join(VERIFIED_LEDGER),
        serde_json::to_vec(&ledger).unwrap(),
    )
    .unwrap();
    assert!(only_full_precision_lama(dir.path()).unwrap());
    fs::write(dir.path().join(LAMA_FILENAME), b"half").unwrap();
    assert!(!only_full_precision_lama(dir.path()).unwrap());
}

/// The smallest ONNX model there is: `y = Identity(x)`, one float each.
fn identity_model() -> Vec<u8> {
    let field = |number: u8, bytes: &[u8]| [&[number << 3 | 2, bytes.len() as u8], bytes].concat();
    let value = |name: &[u8]| {
        let shape = field(1, &[1 << 3, 1]);
        let tensor = [vec![1 << 3, 1], field(2, &shape)].concat();
        [field(1, name), field(2, &field(1, &tensor))].concat()
    };
    let node = [field(1, b"x"), field(2, b"y"), field(4, b"Identity")].concat();
    let graph = [
        field(1, &node),
        field(2, b"g"),
        field(11, &value(b"x")),
        field(12, &value(b"y")),
    ]
    .concat();
    [vec![1 << 3, 8], field(7, &graph), field(8, &[2 << 3, 17])].concat()
}

/// The way foreground masks and Fast erase leave the graphics card (#1141).
#[test]
fn a_failed_run_is_repeated_on_the_cpu_and_the_gpu_is_left_alone() {
    let runtime = if cfg!(target_os = "windows") {
        "onnxruntime.dll"
    } else if cfg!(target_os = "macos") {
        "libonnxruntime.dylib"
    } else {
        "libonnxruntime.so"
    };
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
    ort::init_from(resources.join(runtime)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model_path = dir.path().join("identity.onnx");
    fs::write(&model_path, identity_model()).unwrap();
    let on_gpu = || ModelSession {
        session: Some(cpu_session(&model_path).unwrap()),
        cpu_fallback: Some(CpuFallback {
            model_path: model_path.clone(),
            kind: SessionKind::OneShot,
            patch: None,
            fixed_dims: Vec::new(),
        }),
        generation: 0,
    };
    let runs = std::cell::Cell::new(0);

    let cancelled: Result<()> = on_gpu().run(|_| {
        runs.set(runs.get() + 1);
        anyhow::bail!(CANCELLED)
    });
    assert_eq!(cancelled.unwrap_err().to_string(), CANCELLED);
    assert!(runs.get() == 1 && !gpu_failed(&model_path));

    runs.set(0);
    let mut session = on_gpu();
    let output = session.run(|session| {
        runs.set(runs.get() + 1);
        anyhow::ensure!(runs.get() > 1, INVALID_OUTPUT);
        let x = Tensor::from_array(([1usize], vec![7f32]))?;
        Ok(session.run(ort::inputs![x])?[0]
            .try_extract_tensor::<f32>()?
            .1[0])
    });
    assert_eq!(output.unwrap(), 7.);
    assert_eq!(runs.get(), 2);
    assert!(session.cpu_fallback.is_none() && gpu_failed(&model_path));

    // The graphics memory is given back before the CPU's session is loaded, also when that fails.
    let mut session = on_gpu();
    fs::remove_file(&model_path).unwrap();
    assert!(session.run(|_| Ok(())).is_err() && session.session.is_none());
    fs::write(&model_path, identity_model()).unwrap();
    assert!(session.run(|_| Ok(())).is_ok());
}

/// Without a connection, not every erase waits for the download again (#1141).
#[test]
fn a_failed_download_of_the_gpu_erase_model_pauses_while_the_cpu_model_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let now = Some(Instant::now());
    assert!(!lama_download_pauses(dir.path(), now));
    fs::write(dir.path().join(LAMA_FILENAME), b"half").unwrap();
    assert!(lama_download_pauses(dir.path(), now));
    assert!(!lama_download_pauses(dir.path(), None));
    if let Some(long_ago) = Instant::now().checked_sub(LAMA_DOWNLOAD_PAUSE) {
        assert!(!lama_download_pauses(dir.path(), Some(long_ago)));
    }
    fs::write(dir.path().join(LAMA_FP32_FILENAME), b"model").unwrap();
    assert!(!lama_download_pauses(dir.path(), now));
}
