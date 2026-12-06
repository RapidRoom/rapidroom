//! `rapidroom thumbnail --size N <in> <out>`: the freedesktop thumbnailer
//! command. It writes the raw file's embedded preview, turned upright and
//! shrunk to fit N pixels, without developing the raw, opening a window or
//! touching the GPU. The idea comes from RAWmakase's thumbnailer
//! (pch/rawmakase @ 82b2f7e2, MIT).
use crate::app::settings::AppSettings;
use crate::decode::image_loader;
use crate::library::file_ops::read_file_mapped;
use crate::library::rapidroom_thumbnails::thumbnail_embedded_preview;
use image::DynamicImage;
use image::imageops::FilterType;
use std::path::Path;

const USAGE: &str = "usage: rapidroom thumbnail --size N <input> <output>";

struct Request<'a> {
    size: u32,
    input: &'a Path,
    output: &'a Path,
}

fn parse(args: &[String]) -> Result<Request<'_>, String> {
    let [flag, size, input, output] = args else {
        return Err(USAGE.to_string());
    };
    if flag != "--size" {
        return Err(USAGE.to_string());
    }
    let size = size
        .parse::<u32>()
        .ok()
        .filter(|s| (1..=16384).contains(s))
        .ok_or_else(|| format!("invalid --size '{size}'\n{USAGE}"))?;
    Ok(Request {
        size,
        input: Path::new(input),
        output: Path::new(output),
    })
}

fn preview(request: &Request) -> Result<DynamicImage, String> {
    let bytes = read_file_mapped(request.input)
        .map_err(|e| format!("cannot read {}: {e:?}", request.input.display()))?;
    let path = request.input.to_string_lossy();
    let settings = AppSettings {
        medium_thumbnail_resolution: Some(request.size),
        ..AppSettings::default()
    };
    // Prefer a preview big enough for N; otherwise take the largest one there is.
    thumbnail_embedded_preview(&serde_json::Value::Null, &settings, &bytes, &path)
        .or_else(|| image_loader::safe_embedded_preview(&bytes, &path, None))
        .ok_or_else(|| format!("no embedded preview in {}", request.input.display()))
}

fn write(image: DynamicImage, request: &Request) -> Result<(), String> {
    let image = if image.width().max(image.height()) > request.size {
        image.resize(request.size, request.size, FilterType::Triangle)
    } else {
        image
    };
    let jpeg = request
        .output
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    let image = if jpeg {
        DynamicImage::ImageRgb8(image.to_rgb8())
    } else {
        DynamicImage::ImageRgba8(image.to_rgba8())
    };
    image
        .save(request.output)
        .map_err(|e| format!("cannot write {}: {e}", request.output.display()))
}

/// Returns the process exit code: 0 on success, 1 when no thumbnail could be
/// made, 2 for bad arguments.
pub(crate) fn run_cli(args: &[String]) -> i32 {
    let request = match parse(args) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    match preview(&request).and_then(|image| write(image, &request)) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("rapidroom thumbnail: {message}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rejects_malformed_arguments() {
        for bad in [
            args(&[]),
            args(&["--size", "256", "in.arw"]),
            args(&["--size", "0", "in.arw", "out.png"]),
            args(&["--size", "abc", "in.arw", "out.png"]),
            args(&["--wide", "256", "in.arw", "out.png"]),
        ] {
            assert!(parse(&bad).is_err());
        }
        assert!(parse(&args(&["--size", "256", "in.arw", "out.png"])).is_ok());
    }
}
