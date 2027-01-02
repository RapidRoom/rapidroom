use super::*;

fn parse(args: &[&str]) -> LaunchRequest {
    let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    parse_launch_args(&owned)
}

fn headless(args: &[&str]) -> HeadlessExportSession {
    match parse(args) {
        LaunchRequest::HeadlessExport(session) => session,
        other => panic!("expected a headless export, got {:?}", other),
    }
}

#[test]
fn plain_export_leaves_preset_fields_unset() {
    let session = headless(&["export", "in.dng", "--output", "out"]);
    assert_eq!(session.format, None);
    assert_eq!(session.quality, None);
    assert_eq!(session.tiff_bit_depth, None);
    assert_eq!(session.keep_metadata, None);
    assert!(session.presets.is_empty());
    assert_eq!(session.sharpening, None);
}

#[test]
fn preset_and_explicit_flags_are_parsed() {
    let session = headless(&[
        "export",
        "in.dng",
        "--preset",
        "Instagram Portrait 4:5 (1080×1350)",
        "--output",
        "out",
        "--quality",
        "85",
        "--keep-metadata",
    ]);
    assert_eq!(session.presets, ["Instagram Portrait 4:5 (1080×1350)"]);
    assert_eq!(session.quality, Some(85));
    assert_eq!(session.keep_metadata, Some(true));
    assert_eq!(session.format, None);
}

#[test]
fn each_preset_flag_adds_a_version() {
    let session = headless(&[
        "export",
        "in",
        "--preset",
        "High Quality",
        "--output",
        "out",
        "--preset",
        "web",
    ]);
    assert_eq!(session.presets, ["High Quality", "web"]);
}

#[test]
fn sharpen_flag_accepts_targets_and_amounts() {
    let sharpen = |value: &str| headless(&["export", "in.dng", "--sharpen", value]).sharpening;
    assert_eq!(
        sharpen("screen"),
        Some(Some(OutputSharpening {
            target: SharpenTarget::Screen,
            amount: SharpenAmount::Standard,
        }))
    );
    assert_eq!(
        sharpen("Print:High"),
        Some(Some(OutputSharpening {
            target: SharpenTarget::Print,
            amount: SharpenAmount::High,
        }))
    );
    assert_eq!(sharpen("none"), Some(None));
}

#[test]
fn bad_preset_or_sharpen_values_are_rejected() {
    for args in [
        &["export", "in.dng", "--preset"][..],
        &["export", "in.dng", "--sharpen"][..],
        &["export", "in.dng", "--sharpen", "web"][..],
        &["export", "in.dng", "--sharpen", "screen:max"][..],
        &["export", "in.dng", "--sharpen", "none:low"][..],
    ] {
        assert!(
            matches!(parse(args), LaunchRequest::InvalidHeadless(_)),
            "{:?} should be rejected",
            args
        );
    }
}

#[test]
fn failed_exit_request_keeps_its_code() {
    assert_eq!(resolve_exit_code(Some(1), 0), 1);
    assert_eq!(resolve_exit_code(Some(2), 1), 2);
}

#[test]
fn only_a_requested_restart_starts_the_app_again() {
    assert!(is_restart(Some(tauri::RESTART_EXIT_CODE)));
    for code in [None, Some(0), Some(1), Some(-1)] {
        assert!(!is_restart(code));
    }
}

// #1311: with this process's WGPU_BACKEND or compatibility mode, the new setting would do nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_restart_gets_the_environment_that_the_app_was_started_with() {
    let at_start = vec![("WGPU_POWER_PREF".into(), "low".into())];
    let started = start_again("/usr/bin/env".into(), [], Some(&at_start))
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&started.stdout),
        "WGPU_POWER_PREF=low\n"
    );
}

#[test]
fn recorded_failure_survives_a_plain_exit() {
    assert_eq!(resolve_exit_code(None, 1), 1);
    assert_eq!(resolve_exit_code(Some(0), 1), 1);
}

#[test]
fn success_and_window_close_exit_zero() {
    assert_eq!(resolve_exit_code(Some(0), 0), 0);
    assert_eq!(resolve_exit_code(None, 0), 0);
}

#[test]
fn gui_file_paths_use_the_launching_directory() {
    let cwd = std::env::temp_dir().join("rapidroom launch directory");
    for path in ["photo.jpg", "./photo.jpg", "nested/photo.jpg"] {
        let LaunchRequest::OpenFiles(resolved) = resolve_gui_launch_paths(parse(&[path]), &cwd)
        else {
            panic!("expected a file launch");
        };
        assert_eq!(resolved.len(), 1);
        assert_eq!(
            Path::new(&resolved[0]),
            std::path::absolute(cwd.join(path)).unwrap()
        );
        assert!(Path::new(&resolved[0]).is_absolute());
    }
}

#[test]
fn forwarded_launch_uses_caller_cwd_and_preserves_absolute_paths() {
    let caller = std::env::temp_dir().join("second caller");
    let absolute = std::env::temp_dir().join("absolute photo.jpg");
    for (input, expected) in [
        ("photo.jpg".to_string(), caller.join("photo.jpg")),
        (absolute.to_string_lossy().into_owned(), absolute),
    ] {
        let LaunchRequest::OpenFiles(resolved) =
            resolve_gui_launch_paths(parse(&[&input]), &caller)
        else {
            panic!("expected a file launch");
        };
        assert_eq!(resolved.len(), 1);
        assert_eq!(Path::new(&resolved[0]), expected);
    }
}

#[test]
fn gui_edit_session_resolves_source_and_uncreated_output() {
    let cwd = std::env::temp_dir().join("external editor caller");
    let LaunchRequest::EditSession(session) = resolve_gui_launch_paths(
        parse(&["--edit", "photo.jpg", "--output", "new-output/result.jpg"]),
        &cwd,
    ) else {
        panic!("expected an edit session");
    };
    assert_eq!(Path::new(&session.source), cwd.join("photo.jpg"));
    assert_eq!(
        Path::new(&session.output),
        cwd.join("new-output/result.jpg")
    );
    assert_eq!(session.format, "jpg");
    assert_eq!(session.jpeg_quality, 90);
}

#[test]
fn headless_paths_and_unknown_caller_cwd_are_not_reinterpreted() {
    let cwd = std::env::temp_dir().join("caller");
    let LaunchRequest::HeadlessExport(session) =
        resolve_gui_launch_paths(parse(&["export", "photo.dng", "--output", "out"]), &cwd)
    else {
        panic!("expected headless export");
    };
    assert_eq!(session.source, "photo.dng");
    assert_eq!(session.output, "out");
    let LaunchRequest::OpenFiles(paths) =
        resolve_gui_launch_paths(parse(&["photo.jpg"]), Path::new(""))
    else {
        panic!("expected a file launch");
    };
    assert_eq!(paths, vec!["photo.jpg".to_string()]);
}

#[test]
fn file_links_from_a_file_manager_open_the_file() {
    let opened = |arg: &str| match resolve_gui_launch_paths(parse(&[arg]), Path::new("/home/a")) {
        LaunchRequest::OpenFiles(paths) => paths,
        other => panic!("expected files to open, got {other:?}"),
    };
    for (link, path) in [
        ("file:///p/a%20b.ARW", "/p/a b.ARW"),
        ("file:///p/a b.ARW", "/p/a b.ARW"),
        ("file:///p/%231.ARW", "/p/#1.ARW"),
        ("file:///p/#1?.ARW", "/p/#1?.ARW"),
        ("file:///p/100%25.ARW", "/p/100%.ARW"),
        ("file:///p/%2520.ARW", "/p/%20.ARW"),
        (
            "file:///p/K%C3%B6ln%20%E6%9D%B1%E4%BA%AC.ARW",
            "/p/Köln 東京.ARW",
        ),
        ("file:///p/Köln 東京.ARW", "/p/Köln 東京.ARW"),
        ("file://localhost/p/a.ARW", "/p/a.ARW"),
        ("FILE:///p/a.ARW", "/p/a.ARW"),
        // A plain path is a name already, not something to decode.
        ("/p/100%25 #1?.ARW", "/p/100%25 #1?.ARW"),
        ("b%20c.ARW", "/home/a/b%20c.ARW"),
    ] {
        assert_eq!(opened(link), [path], "{link}");
    }
    let link = "rapidraw://immich/asset/0a5e1c62-6c0f-4b3e-9d0a-0f6f1f0d2c11";
    assert_eq!(opened(link), [link]);
    assert!(linked_immich_asset(link).is_some());

    let LaunchRequest::EditSession(session) =
        parse(&["--edit", "file:///p/a%20b.ARW", "--output", "/p/o.tif"])
    else {
        panic!("expected an edit session");
    };
    assert_eq!(session.source, "/p/a b.ARW");
}

#[test]
fn the_desktop_entry_registers_immich_links_and_takes_urls() {
    let entry = include_str!("../../linux/RapidRoom.desktop");
    assert!(entry.contains("Exec={{exec}} %u\n"));
    let types = entry.lines().find(|l| l.starts_with("MimeType=")).unwrap();
    assert!(
        types
            .split(['=', ';'])
            .any(|t| t == "x-scheme-handler/rapidraw")
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod leaving {
    use super::*;

    const LEAVE: &str = "RAPIDROOM_TEST_LEAVE";

    /// Stands for the graphics driver, whose clean-up at `exit` crashed under its own threads.
    extern "C" fn driver_cleanup() {
        std::process::abort();
    }

    /// What the next test runs in a process of its own.
    #[test]
    fn leave_when_asked() {
        if std::env::var_os(LEAVE).is_none() {
            return;
        }
        // SAFETY: the handler is a plain function without arguments.
        assert_eq!(unsafe { libc::atexit(driver_cleanup) }, 0);
        leave(7);
    }

    #[test]
    fn the_app_leaves_with_its_code_and_without_the_clean_up_of_libraries() {
        let test = concat!(module_path!(), "::leave_when_asked");
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test.split_once("::").unwrap().1])
            .env(LEAVE, "1")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(7), "{result:?}");
    }
}
