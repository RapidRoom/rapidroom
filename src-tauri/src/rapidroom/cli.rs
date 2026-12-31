//! The parts of the command line that must not start the app: `--help`,
//! `--version` and unknown options. Everything else goes on to
//! `app::launch_request`, which ignores any option it doesn't know.

use std::path::Path;

const HELP: &str = "\
Usage:
  rapidroom [FILE...]                  open photos or videos (not folders)
  rapidroom --edit FILE --output FILE  edit for another program, save to --output
  rapidroom export SOURCE --output PATH [OPTIONS]
                                       export a photo or folder without a window
  rapidroom denoise --marked FOLDER    denoise the photos marked in a folder
  rapidroom denoise-selective --pair FILE --output FILE
                                       blend a denoised and an original photo
  rapidroom thumbnail --size N IN OUT  write a raw file's embedded preview
  rapidroom bench IMAGE                time the image pipeline

With --edit:
  --format FMT               format of the saved file (default: from its name)
  --quality 1-100            JPEG quality (default 90)

With export:
  --output PATH              output file or folder (required)
  --format FMT               jpeg, png, webp, avif, tiff, jxl or cube
  --quality 1-100            image quality (default 90)
  --tiff-bit-depth 8|16      TIFF depth (default 16)
  --jxl-bit-depth 8|16       JXL depth (default 8)
  --color-space NAME         srgb, display-p3, adobe-rgb, prophoto-rgb, rec2020
  --hdr                      HDR JPEG (gain map) or JXL
  --hdr-headroom 1-4         HDR stops above white (default 2)
  --keep-metadata            keep EXIF data
  --adjustments FILE         use these adjustments instead of each photo's edits
  --preset NAME              export preset or built-in recipe
  --sharpen TARGET           none, screen or print, optionally :low or :high
  --export-original          also export the unedited photo
  --original-no-crop         leave the original uncropped
  --original-keep-exposure   keep the edit's exposure on the original
  --on-conflict ACTION       keep-both, overwrite, overwrite-if-changed or skip
  --icc-profile FILE         convert to this ICC profile
  --icc-intent INTENT        relative or perceptual
  --no-icc-bpc               no black point compensation

With denoise:
  --marked FOLDER            folder with marked photos (required)
  --recursive                include subfolders
  --method NAME              best, fast, okeinla, nind, bm3d or raw9
  --strength 0-100           denoising strength
  --sharpen                  sharpen the result
  --dry-run                  only list what would be done

With denoise-selective:
  --pair FILE                JSON file naming the two photos (required)
  --output FILE              output TIFF (required)
  --amount 0-100             strength of the blend
  --invert                   invert the mask

With thumbnail:
  --size N                   longest edge in pixels

With bench:
  --adjustments FILE         adjustments to apply
  --iters N                  number of runs
  --preview-dim PIXELS       preview size
  --phases LIST              phases to time
  --gpu-sync                 wait for the GPU between phases
  --json FILE                write the results as JSON

  -h, --help                 show this text
  -V, --version              show the version
  --                         end of options; what follows are file names

Full description: https://github.com/RapidRoom/rapidroom#command-line-interface-cli";

const SUBCOMMANDS: [&str; 5] = [
    "export",
    "denoise",
    "denoise-selective",
    "thumbnail",
    "bench",
];

// Options of the plain command line whose next argument is their value.
const VALUE_OPTIONS: [&str; 4] = ["--edit", "--output", "--format", "--quality"];

// Toolkits, session managers, AppImage and macOS may add these. They are
// ignored, as every unknown option was before.
const SYSTEM_OPTIONS: [&str; 17] = [
    "--class",
    "--display",
    "--g-fatal-warnings",
    "--gapplication-service",
    "--gdk-debug",
    "--gdk-no-debug",
    "--geometry",
    "--gtk-debug",
    "--gtk-module",
    "--gtk-no-debug",
    "--name",
    "--screen",
    "--sm-client-id",
    "--sm-client-state-file",
    "--sm-disable",
    "--sync",
    "-display",
];
const SYSTEM_PREFIXES: [&str; 4] = ["--appimage-", "-psn_", "-NS", "-Apple"];

#[derive(Debug, PartialEq)]
enum Invocation {
    Run(Vec<String>),
    Print(String),
    Reject(String),
}

// Cargo.toml has no version; the app's version is the one in tauri.conf.json.
fn version() -> String {
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap_or_default();
    format!("RapidRoom {}", config["version"].as_str().unwrap_or("?"))
}

fn information(arg: &str) -> Option<Invocation> {
    match arg {
        "-h" | "--help" => Some(Invocation::Print(format!("{}\n\n{HELP}", version()))),
        "-V" | "--version" => Some(Invocation::Print(version())),
        _ => None,
    }
}

fn is_system_option(arg: &str) -> bool {
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    SYSTEM_OPTIONS.contains(&name) || SYSTEM_PREFIXES.iter().any(|p| arg.starts_with(p))
}

fn read(args: &[String], cwd: &Path) -> Invocation {
    if args
        .first()
        .is_some_and(|a| SUBCOMMANDS.contains(&a.as_str()))
    {
        // The subcommands read their own options.
        return args[1..]
            .iter()
            .find_map(|a| information(a))
            .unwrap_or_else(|| Invocation::Run(args.to_vec()));
    }

    let mut files_and_options = Vec::with_capacity(args.len());
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(answer) = information(arg) {
            return answer;
        }
        if arg == "--" {
            // `./` keeps a name from being read as an option or a subcommand.
            files_and_options.extend(iter.by_ref().map(|file| {
                if file.starts_with('-') || SUBCOMMANDS.contains(&file.as_str()) {
                    format!("./{file}")
                } else {
                    file.clone()
                }
            }));
        } else if VALUE_OPTIONS.contains(&arg.as_str()) {
            files_and_options.push(arg.clone());
            files_and_options.extend(iter.next().cloned());
        } else if arg.len() < 2 || !arg.starts_with('-') || is_system_option(arg) {
            files_and_options.push(arg.clone());
        } else if cwd.join(arg).exists() {
            files_and_options.push(format!("./{arg}"));
        } else {
            return Invocation::Reject(format!(
                "rapidroom: unknown option '{arg}'\nRun 'rapidroom --help' for the options."
            ));
        }
    }
    Invocation::Run(files_and_options)
}

/// Answers `--help`, `--version` and unknown options and ends the process;
/// otherwise returns the arguments to launch with.
pub(crate) fn prepare(args: Vec<String>) -> Vec<String> {
    match read(&args, &std::env::current_dir().unwrap_or_default()) {
        Invocation::Run(args) => args,
        Invocation::Print(text) => {
            cli_println!("{text}");
            std::process::exit(0);
        }
        Invocation::Reject(message) => {
            cli_eprintln!("{message}");
            std::process::exit(2);
        }
    }
}

/// The same reading for the arguments a second launch hands to the open window.
#[cfg_attr(any(target_os = "android", target_os = "ios"), allow(dead_code))]
pub(crate) fn forwarded(args: &[String], cwd: &str) -> Vec<String> {
    match read(args, Path::new(cwd)) {
        Invocation::Run(args) => args,
        _ => args.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAUNCH_REQUEST: &str = include_str!("../app/launch_request.rs");
    const LAUNCH: &str = include_str!("launch.rs");

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    // The option names in a parser's match arms.
    fn options(source: &str) -> impl Iterator<Item = &str> {
        source
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("\"--") && line.contains("=>"))
            .filter_map(|line| line.split('"').nth(1))
    }

    fn in_help(word: &str) -> bool {
        HELP.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .any(|w| w == word)
    }

    #[test]
    fn help_names_every_command_and_option_of_the_parsers() {
        for source in [
            LAUNCH_REQUEST,
            include_str!("../app/bench.rs"),
            include_str!("../ai/denoise_queue.rs"),
            include_str!("../ai/denoise_selective.rs"),
            include_str!("print_proof.rs"),
        ] {
            assert!(options(source).next().is_some());
            for option in options(source) {
                assert!(in_help(option), "{option} is missing in the help");
            }
        }
        for source in [LAUNCH_REQUEST, LAUNCH] {
            for command in source.split("== Some(\"").skip(1) {
                let command = command.split('"').next().unwrap();
                assert!(SUBCOMMANDS.contains(&command), "{command} is not listed");
                assert!(in_help(command), "{command} is missing in the help");
            }
        }
    }

    #[test]
    fn every_option_of_the_plain_command_line_is_accepted() {
        let plain = LAUNCH_REQUEST.split("let mut plain").nth(1).unwrap();
        assert!(options(plain).next().is_some());
        for option in options(plain) {
            let read = read(&args(&[option, "x"]), Path::new("/"));
            assert!(matches!(read, Invocation::Run(_)), "{option} is rejected");
        }
    }

    #[test]
    fn rejects_only_options_that_nothing_uses() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("-a.jpg"), b"").unwrap();
        let run = |list: &[&str]| match read(&args(list), dir.path()) {
            Invocation::Run(args) => args,
            other => panic!("{list:?}: {other:?}"),
        };

        assert_eq!(run(&["-a.jpg", "b.jpg"]), args(&["./-a.jpg", "b.jpg"]));
        assert_eq!(
            run(&["--", "-h", "export", "file:///c.jpg"]),
            args(&["./-h", "./export", "file:///c.jpg"])
        );
        for kept in [
            &["--edit", "-x.tif", "--output", "-y.jpg"][..],
            &["--display=:0", "--sm-client-id", "1", "-psn_0_1"],
            &["rapidraw://immich/asset/1"],
            &["export", "a", "--output", "b", "--unheard-of"],
        ] {
            assert_eq!(run(kept), args(kept));
        }
        for rejected in ["--versoin", "-x", "--output=a.jpg"] {
            let read = read(&args(&["b.jpg", rejected]), dir.path());
            assert!(matches!(read, Invocation::Reject(_)), "{rejected}");
        }
    }
}
