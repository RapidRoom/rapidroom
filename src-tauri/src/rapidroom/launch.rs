use crate::app::launch_request::{HeadlessExportSession, LaunchRequest, set_process_exit_code};

pub(crate) fn handle_cli(args: &[String]) {
    if args.first().map(String::as_str) == Some("denoise-selective") {
        std::process::exit(crate::ai::denoise_selective::run_cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("thumbnail") {
        std::process::exit(crate::rapidroom::thumbnail_cli::run_cli(&args[1..]));
    }
    #[cfg(unix)]
    if args.first().map(String::as_str) == Some("denoise") {
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        }
    }
}

pub(crate) fn validate_launch(launch_req: &LaunchRequest) -> bool {
    if let LaunchRequest::InvalidBench(error) = launch_req {
        cli_eprintln!("Invalid bench arguments: {}", error);
        std::process::exit(2);
    }
    if let LaunchRequest::InvalidDenoise(error) = launch_req {
        cli_eprintln!("Invalid denoise arguments: {error}");
        std::process::exit(2);
    }
    matches!(
        launch_req,
        LaunchRequest::HeadlessExport(_)
            | LaunchRequest::HeadlessBench(_)
            | LaunchRequest::HeadlessDenoise(_)
    )
}

pub(crate) fn headless_denoise(
    session: crate::ai::denoising::queue::Cli,
    handle: tauri::AppHandle,
) {
    tauri::async_runtime::spawn(async move {
        let code = crate::ai::denoising::queue::headless(session, handle.clone()).await;
        set_process_exit_code(code);
        handle.exit(code);
    });
}

pub(crate) fn start_headless_export(
    session: HeadlessExportSession,
    app_handle: tauri::AppHandle,
) -> tauri::async_runtime::JoinHandle<Result<(), String>> {
    tauri::async_runtime::spawn(crate::export::run_headless_export(session, app_handle))
}

pub(crate) async fn await_headless_export(
    export: tauri::async_runtime::JoinHandle<Result<(), String>>,
) -> Result<(), String> {
    export
        .await
        .unwrap_or_else(|e| Err(format!("Export task panicked: {}", e)))
}

pub(crate) fn headless_bench(
    session: crate::app::bench::BenchSession,
    app_handle: tauri::AppHandle,
) {
    let app_handle_clone = app_handle.clone();
    let bench =
        tauri::async_runtime::spawn(crate::app::bench::run_headless_bench(session, app_handle));
    tauri::async_runtime::spawn(async move {
        let result = bench
            .await
            .unwrap_or_else(|e| Err(format!("Bench task panicked: {}", e)));
        match result {
            Ok(_) => app_handle_clone.exit(0),
            Err(e) => {
                cli_eprintln!("Bench failed: {}", e);
                set_process_exit_code(1);
                app_handle_clone.exit(1);
            }
        }
    });
}
