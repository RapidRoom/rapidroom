// Runs the real binary's `thumbnail` subcommand with no display, as a file
// manager would. Unknown arguments open the GUI, so every case here uses the
// explicit subcommand. The raw is a CC0 corpus file (see
// rapidroom/regression/corpus.json): set RAPIDROOM_THUMBNAIL_RAW to its path.
// CI sets it; without it the raw-dependent test is skipped.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn run(args: &[&std::ffi::OsStr]) -> Output {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_RapidRAW"))
        .arg("thumbnail")
        .args(args)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            panic!("rapidroom thumbnail did not exit; a window may have opened");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn bad_arguments_exit_2_without_a_window() {
    let out = run(&["--size".as_ref(), "abc".as_ref()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage: rapidroom thumbnail"));
}

#[test]
fn unreadable_and_non_raw_inputs_fail_and_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let out_png = dir.path().join("out.png");
    let missing = dir.path().join("missing.ARW");
    let result = run(&[
        "--size".as_ref(),
        "256".as_ref(),
        missing.as_ref(),
        out_png.as_ref(),
    ]);
    assert_eq!(result.status.code(), Some(1));
    let garbage = dir.path().join("garbage.ARW");
    std::fs::write(&garbage, b"not a raw file at all").unwrap();
    let result = run(&[
        "--size".as_ref(),
        "256".as_ref(),
        garbage.as_ref(),
        out_png.as_ref(),
    ]);
    assert_eq!(result.status.code(), Some(1));
    assert!(!out_png.exists());
}

#[test]
fn corpus_raw_gives_a_png_of_the_requested_size() {
    let Some(raw) = std::env::var_os("RAPIDROOM_THUMBNAIL_RAW") else {
        eprintln!("RAPIDROOM_THUMBNAIL_RAW not set; skipping");
        return;
    };
    assert!(
        Path::new(&raw).is_file(),
        "RAPIDROOM_THUMBNAIL_RAW is not a file"
    );
    let dir = tempfile::tempdir().unwrap();
    for (size, name) in [(256u32, "a.png"), (128, "b.jpg")] {
        let output = dir.path().join(name);
        let result = run(&[
            "--size".as_ref(),
            size.to_string().as_ref(),
            raw.as_ref(),
            output.as_ref(),
        ]);
        assert_eq!(
            result.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let image = image::open(&output).unwrap();
        assert_eq!(image.width().max(image.height()), size);
        assert!(
            image.width().min(image.height()) > size / 3,
            "upright 3:2 or 4:3, not a sliver"
        );
    }
}
