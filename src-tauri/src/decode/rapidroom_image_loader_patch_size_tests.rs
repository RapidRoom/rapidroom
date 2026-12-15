use super::*;
use base64::{Engine as _, engine::general_purpose};
use image::{Rgb, RgbImage};

fn jpeg_claiming(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode_image(&RgbImage::from_pixel(16, 16, Rgb([90, 120, 200])))
        .unwrap();
    let sof = bytes
        .windows(2)
        .position(|marker| marker == [0xFF, 0xC0])
        .expect("baseline SOF marker");
    bytes[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
    bytes[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
    bytes
}

#[cfg(target_os = "linux")]
fn peak_rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap()
}

#[test]
fn header_only_bomb_is_refused_without_allocating() {
    #[cfg(target_os = "linux")]
    let before = peak_rss_kb();
    for side in [20_000u16, 65_535] {
        let bomb = jpeg_claiming(side, side);
        assert!(bomb.len() < 2048);
        let started = std::time::Instant::now();
        let result = load_image_with_orientation(&bomb, None);
        assert!(result.is_err(), "{side}x{side} header must be refused");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(decode_alpha(&bomb).is_none());
    }
    #[cfg(target_os = "linux")]
    assert!(
        peak_rss_kb().saturating_sub(before) < 1_500_000,
        "a 20000x20000 claim used gigabytes"
    );
}

#[test]
fn ordinary_and_large_honest_sizes_still_pass_the_size_check() {
    // 100 MP and 400 MP stills in files of plausible size, a stitched panorama, a tiny image.
    assert!(check_plausible_size(11_648, 8_736, 60 << 20).is_ok());
    assert!(check_plausible_size(23_200, 17_400, 200 << 20).is_ok());
    assert!(check_plausible_size(60_000, 12_000, 100 << 20).is_ok());
    assert!(check_plausible_size(16, 16, 300).is_ok());
    // A blank 400 MP PNG is about 390 KB: highly compressed, still real.
    assert!(check_plausible_size(20_000, 20_000, 388_871).is_ok());
    // The bombs.
    assert!(check_plausible_size(20_000, 20_000, 1_086).is_err());
    assert!(check_plausible_size(65_535, 65_535, 50 << 20).is_err());
}

#[test]
fn a_normal_jpeg_still_decodes() {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode_image(&RgbImage::from_pixel(64, 48, Rgb([10, 200, 30])))
        .unwrap();
    let (image, _) = load_image_with_orientation(&bytes, None).unwrap();
    assert_eq!(image.dimensions(), (64, 48));
}

fn avif_bomb(side: u32) -> Vec<u8> {
    let encoded = match side {
        30_000 => {
            "AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAAD5bWV0YQAAAAAAAAAvaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAFBpY3R1cmVIYW5kbGVyAAAAAA5waXRtAAAAAAABAAAAHmlsb2MAAAAARAAAAQABAAAAAQAAASEAAAAfAAAAKGlpbmYAAAAAAAEAAAAaaW5mZQIAAAAAAQAAYXYwMUNvbG9yAAAAAGppcHJwAAAAS2lwY28AAAAUaXNwZQAAAAAAAHUwAAB1MAAAABBwaXhpAAAAAAMICAgAAAAMYXYxQ4EADAAAAAATY29scm5jbHgAAgACAAIAAAAAF2lwbWEAAAAAAAAAAQABBAECgwQAAAAnbWRhdAoJGDu6l/UvaAIAMhIYAAAAUAAACeq401IFGveH5VA="
        }
        65_535 => {
            "AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAAD5bWV0YQAAAAAAAAAvaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAFBpY3R1cmVIYW5kbGVyAAAAAA5waXRtAAAAAAABAAAAHmlsb2MAAAAARAAAAQABAAAAAQAAASEAAAAfAAAAKGlpbmYAAAAAAAEAAAAaaW5mZQIAAAAAAQAAYXYwMUNvbG9yAAAAAGppcHJwAAAAS2lwY28AAAAUaXNwZQAAAAAAAP//AAD//wAAABBwaXhpAAAAAAMICAgAAAAMYXYxQ4EADAAAAAATY29scm5jbHgAAgACAAIAAAAAF2lwbWEAAAAAAAAAAQABBAECgwQAAAAnbWRhdAoJGD///7//mgCAMhIYAAAAUAAACeq401IFGveH5VA="
        }
        _ => panic!("unknown fixture"),
    };
    general_purpose::STANDARD.decode(encoded).unwrap()
}

fn assert_container_bomb_refused(bytes: &[u8], path: &str) {
    assert!(bytes.len() < 1024);
    for result in [
        load_image_with_orientation(bytes, None).map(|_| ()),
        load_display_image(bytes, path, None).map(|_| ()),
    ] {
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains("too large for a"),
            "unexpected error for {path}: {error:#}"
        );
    }
}

#[test]
fn avif_header_bombs_are_refused_before_decoding() {
    for side in [65_535, 30_000] {
        let bytes = avif_bomb(side);
        assert_eq!(crate::decode::avif::dimensions(&bytes), Some((side, side)));
        assert_container_bomb_refused(&bytes, "bomb.avif");
    }
}

#[test]
fn heif_header_bombs_are_refused_before_decoding() {
    for side in [65_535, 30_000] {
        let mut bytes = avif_bomb(side);
        bytes[8..12].copy_from_slice(b"heic");
        bytes[16..20].copy_from_slice(b"heic");
        assert_eq!(crate::decode::heic::dimensions(&bytes), Some((side, side)));
        assert_container_bomb_refused(&bytes, "bomb.heic");
    }
}

#[test]
fn a_normal_avif_still_decodes() {
    let bytes = general_purpose::STANDARD.decode("AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAAD5bWV0YQAAAAAAAAAvaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAFBpY3R1cmVIYW5kbGVyAAAAAA5waXRtAAAAAAABAAAAHmlsb2MAAAAARAAAAQABAAAAAQAAASEAAAAcAAAAKGlpbmYAAAAAAAEAAAAaaW5mZQIAAAAAAQAAYXYwMUNvbG9yAAAAAGppcHJwAAAAS2lwY28AAAAUaXNwZQAAAAAAAAAQAAAAEAAAABBwaXhpAAAAAAMICAgAAAAMYXYxQ4EADAAAAAATY29scm5jbHgAAgACAAIAAAAAF2lwbWEAAAAAAAAAAQABBAECgwQAAAAkbWRhdAoGGAz/2gCAMhIYAAAAUAAACeq401IFGveH5VA=").unwrap();
    let (image, _) = load_image_with_orientation(&bytes, None).unwrap();
    assert_eq!(image.dimensions(), (16, 16));
}

#[ignore]
#[test]
fn avif_heif_bomb_probe() {
    let path = std::env::var("PROBE_FILE").unwrap();
    let kind = std::env::var("PROBE_KIND").unwrap();
    let bytes = std::fs::read(&path).unwrap();
    #[cfg(target_os = "linux")]
    let before = peak_rss_kb();
    let started = std::time::Instant::now();
    let result = match kind.as_str() {
        "open" => load_image_with_orientation(&bytes, None).map(|_| ()),
        "thumbnail" => load_display_image(&bytes, &path, None).map(|_| ()),
        _ => panic!("unknown probe kind"),
    };
    println!(
        "PROBE path={path} kind={kind} bytes={} elapsed={:?} result={result:?}",
        bytes.len(),
        started.elapsed()
    );
    #[cfg(target_os = "linux")]
    println!(
        "PROBE RSS before={before}kB after={}kB delta={}kB",
        peak_rss_kb(),
        peak_rss_kb().saturating_sub(before)
    );
}
