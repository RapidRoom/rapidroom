//! Opening a picture reads its orientation, its Adobe RGB mark and, for an export, its place
//! from the EXIF. For a layered TIFF that must not take the layers into memory (#1124).

use super::*;
use crate::app::settings::AppSettings;
use crate::decode::image_loader::{decode_alpha, load_image_with_orientation, still_frame};
use crate::metadata::export_metadata::apply_gps_from_kamadak;
use image::{ExtendedColorType, ImageEncoder};
use little_exif::metadata::Metadata;
use std::os::unix::fs::FileExt;

const LAYERS: u16 = 37724;
const LAYERS_AT: u32 = 4096;
const WIDTH: u32 = 3;
const HEIGHT: u32 = 2;
const PIXELS: [u8; 24] = [
    200, 40, 40, 255, 40, 200, 40, 128, 40, 40, 200, 255, //
    90, 90, 90, 0, 10, 60, 120, 255, 250, 180, 20, 255,
];

fn entry(tag: u16, kind: u16, count: u32, value: u32) -> Vec<u8> {
    let fields = [&tag.to_le_bytes()[..], &kind.to_le_bytes()];
    [
        &fields.concat()[..],
        &count.to_le_bytes(),
        &value.to_le_bytes(),
    ]
    .concat()
}

fn directory(entries: &[Vec<u8>]) -> Vec<u8> {
    let count = (entries.len() as u16).to_le_bytes();
    [&count[..], &entries.concat(), &[0; 4]].concat()
}

/// The start of a TIFF of 3 x 2 pixels with alpha: turned on its side, in Adobe RGB when
/// `is_adobe`, with a place, and with `layers` bytes of Photoshop layers behind it.
fn tiff_start(layers: u32, is_adobe: bool) -> Vec<u8> {
    let (exif, interop, gps, values) = (400, 500, 600, 800);
    let index = u32::from_le_bytes(if is_adobe { *b"R03\0" } else { *b"R98\0" });
    let north = u32::from_le_bytes(*b"N\0\0\0");
    let west = u32::from_le_bytes(*b"W\0\0\0");
    let mut file = vec![0; LAYERS_AT as usize];
    let mut put = |at: u32, bytes: &[u8]| {
        file[at as usize..][..bytes.len()].copy_from_slice(bytes);
    };
    put(0, b"II*\0\x08\0\0\0");
    put(
        8,
        &directory(&[
            entry(0x0100, 4, 1, WIDTH),
            entry(0x0101, 4, 1, HEIGHT),
            entry(0x0102, 3, 4, values),
            entry(0x0103, 3, 1, 1),
            entry(0x0106, 3, 1, 2),
            entry(0x0111, 4, 1, values + 100),
            entry(0x0112, 3, 1, 6),
            entry(0x0115, 3, 1, 4),
            entry(0x0116, 4, 1, HEIGHT),
            entry(0x0117, 4, 1, PIXELS.len() as u32),
            // Alpha that is not premultiplied.
            entry(0x0152, 3, 1, 2),
            entry(0x8769, 4, 1, exif),
            entry(0x8825, 4, 1, gps),
            entry(LAYERS, 7, layers, LAYERS_AT),
        ]),
    );
    put(
        exif,
        &directory(&[entry(0xa001, 3, 1, 0xffff), entry(0xa005, 4, 1, interop)]),
    );
    put(interop, &directory(&[entry(1, 2, 4, index)]));
    put(
        gps,
        &directory(&[
            entry(1, 2, 2, north),
            entry(2, 5, 3, values + 10),
            entry(3, 2, 2, west),
            entry(4, 5, 3, values + 34),
            entry(5, 1, 1, 0),
            entry(6, 5, 1, values + 58),
        ]),
    );
    put(values, &[8, 0, 8, 0, 8, 0, 8, 0]);
    let place: [u32; 14] = [45, 1, 31, 1, 25, 2, 122, 1, 40, 1, 7, 3, 1500, 10];
    put(values + 10, &place.map(u32::to_le_bytes).concat());
    put(values + 100, &PIXELS);
    file
}

/// The layers are a hole in the file, which takes no room on the disk.
fn write_tiff(path: &Path, layers: u32, is_adobe: bool) {
    let file = fs::File::create(path).unwrap();
    file.write_all_at(&tiff_start(layers, is_adobe), 0).unwrap();
    file.set_len(u64::from(LAYERS_AT) + u64::from(layers))
        .unwrap();
}

/// Everything that opening takes from the EXIF, and the place that an export takes.
fn opened(path: &Path) -> impl PartialEq + std::fmt::Debug + use<> {
    let bytes = file_ops::read_file_mapped(path).unwrap();
    let image = load_image_with_orientation(&bytes, None).unwrap().0;
    let mut metadata = Metadata::new();
    apply_gps_from_kamadak(&mut metadata, path);
    (
        still_frame(path, &AppSettings::default()),
        (
            image.width(),
            image.height(),
            image.into_rgb32f().into_raw(),
        ),
        decode_alpha(&bytes).map(|alpha| (alpha.width(), alpha.height(), alpha.into_raw())),
        format!("{metadata:?}"),
    )
}

fn peak_mb() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let kb: u64 = peak
        .unwrap()
        .trim()
        .trim_end_matches(" kB")
        .parse()
        .unwrap();
    kb / 1024
}

const IN_CHILD: &str = "RAPIDROOM_OPENED_TIFF_CHILD";

/// In a process of its own, because the peak counts all tests that run at the same time.
/// `RAPIDROOM_LAYERS_MB=1000` measures a larger file.
#[test]
fn a_layered_tiff_is_opened_without_its_layers_in_memory() {
    if std::env::var_os(IN_CHILD).is_none() {
        let name = "a_layered_tiff_is_opened_without_its_layers_in_memory";
        let module = module_path!().split_once("::").unwrap().1;
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{module}::{name}"), "--nocapture"])
            .env(IN_CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&result.stdout);
        let errors = String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{text}{errors}");
        assert!(text.contains("1 passed"), "{text}");
        println!("{text}");
        return;
    }
    let layers = std::env::var("RAPIDROOM_LAYERS_MB").map_or(300, |mb| mb.parse().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let (small, large) = (dir.path().join("small.tif"), dir.path().join("large.tif"));
    write_tiff(&small, 100, true);
    write_tiff(&large, layers << 20, true);

    // First the small one, so that what the program loads once is not counted.
    let expected = opened(&small);
    let before = peak_mb();
    let started = std::time::Instant::now();
    let found = opened(&large);
    let more = peak_mb() - before;
    println!(
        "{layers} MB of layers: {more} MB more memory, {:?}",
        started.elapsed()
    );
    assert_eq!(found, expected);
    assert!(more < 50, "{more} MB more memory for {layers} MB of layers");
}

#[test]
fn a_layered_tiff_keeps_its_orientation_colours_and_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("layers.tif");
    // Past the 16 MB up to which a file is parsed as it is.
    write_tiff(&path, 20 << 20, true);
    let bytes = file_ops::read_file_mapped(&path).unwrap();
    let image = load_image_with_orientation(&bytes, None).unwrap().0;
    assert_eq!((image.width(), image.height()), (HEIGHT, WIDTH));
    assert_eq!(
        still_frame(&path, &AppSettings::default()),
        Some(((HEIGHT, WIDTH), 6))
    );
    let alpha = decode_alpha(&bytes).unwrap();
    assert_eq!(alpha.dimensions(), (HEIGHT, WIDTH));
    // Turned to the right, the first pixel of the second row comes first.
    assert_eq!(alpha.as_raw()[..2], [0.0, 1.0]);
    let mut metadata = Metadata::new();
    apply_gps_from_kamadak(&mut metadata, &path);
    let place = format!("{metadata:?}");
    for tag in ["GPSLatitude", "GPSLongitudeRef", "GPSAltitude"] {
        assert!(place.contains(tag), "{tag}: {place}");
    }

    let other = dir.path().join("srgb.tif");
    write_tiff(&other, 20 << 20, false);
    let bytes = file_ops::read_file_mapped(&other).unwrap();
    let srgb = load_image_with_orientation(&bytes, None).unwrap().0;
    assert_ne!(image.into_rgb32f(), srgb.into_rgb32f());
}

/// `read_exif` in place of the parser on the whole file.
#[test]
fn every_format_gives_the_same_exif_as_the_whole_file() {
    let fields = |exif: Option<Exif>| {
        exif.map(|exif| {
            let fields = exif.fields();
            fields
                .map(|field| format!("{} {:?} {:?}", field.tag, field.ifd_num, field.value))
                .collect::<Vec<_>>()
        })
    };
    let rgb: Vec<u8> = PIXELS
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| pixel[..3].to_vec())
        .collect();
    let exif = [&tiff_start(100, true)[..], &[7; 100]].concat();
    let (mut jpeg, mut png, mut webp) = (Vec::new(), Vec::new(), Vec::new());
    let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut jpeg);
    encoder.set_exif_metadata(exif.clone()).unwrap();
    encoder
        .write_image(&rgb, WIDTH, HEIGHT, ExtendedColorType::Rgb8)
        .unwrap();
    let mut encoder = image::codecs::png::PngEncoder::new(&mut png);
    encoder.set_exif_metadata(exif.clone()).unwrap();
    encoder
        .write_image(&rgb, WIDTH, HEIGHT, ExtendedColorType::Rgb8)
        .unwrap();
    let mut encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut webp);
    encoder.set_exif_metadata(exif.clone()).unwrap();
    encoder
        .write_image(&rgb, WIDTH, HEIGHT, ExtendedColorType::Rgb8)
        .unwrap();

    for (name, bytes, has_exif) in [
        ("jpeg", &jpeg[..], true),
        ("png", &png[..], true),
        ("webp", &webp[..], true),
        ("tiff", &exif[..], true),
        ("cut jpeg", &jpeg[..40], false),
        ("cut tiff", &exif[..700], false),
        ("no picture", &b"text"[..], false),
        ("empty", &b""[..], false),
    ] {
        let whole = exif::Reader::new()
            .read_from_container(&mut Cursor::new(bytes))
            .ok();
        assert_eq!(whole.is_some(), has_exif, "{name}");
        assert_eq!(fields(read_exif(bytes)), fields(whole), "{name}");
    }
}
