//! An export takes its metadata from a small copy of a large TIFF. It must come out byte for
//! byte as from the whole file, which a file of up to 16 MB still is read as (#1124).

use super::large_blocks_tests::resource;
use super::*;
use image::DynamicImage;
use std::os::unix::fs::FileExt;

const LAYERS: u16 = 0x935C;
const COMMENT: u16 = 0x9C9C;
const XP_KEYWORDS: u16 = 0x9C9E;
/// Private fields: as long as an export takes them, and three that are longer.
const LONGEST: u16 = 0xC702;
const TOO_LONG: [u16; 3] = [0xC700, 0xC701, 0xC703];
const PLACE: &str =
    "<e:GPSLatitude>48,8.229240N</e:GPSLatitude><e:GPSLongitude>11,34.567440E</e:GPSLongitude>";

enum Field {
    Bytes(u16, Vec<u8>),
    Shorts(Vec<u16>),
    Longs(Vec<u32>),
    Rationals(Vec<u32>),
    Directory(Vec<(u16, Field)>),
}
use Field::*;

/// The directories come first, as Photoshop writes them, or last, as libtiff does.
#[derive(Clone, Copy)]
struct Layered {
    little: bool,
    directories_last: bool,
    has_long_fields: bool,
}

const PLAIN: Layered = Layered {
    little: true,
    directories_last: false,
    has_long_fields: true,
};

impl Layered {
    fn u16(&self, value: u16) -> [u8; 2] {
        if self.little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    }

    fn u32(&self, value: u32) -> [u8; 4] {
        if self.little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    }

    /// Adds a directory with its values to `out`, which lies at `base` in the file.
    fn directory(&self, out: &mut Vec<u8>, base: u32, fields: &[(u16, Field)]) -> u32 {
        let start = out.len();
        out.resize(start + 2 + fields.len() * 12 + 4, 0);
        out[start..start + 2].copy_from_slice(&self.u16(fields.len() as u16));
        for (index, (tag, field)) in fields.iter().enumerate() {
            let longs = |values: &[u32]| values.iter().flat_map(|v| self.u32(*v)).collect();
            let (kind, count, mut value): (u16, usize, Vec<u8>) = match field {
                Bytes(kind, bytes) => (*kind, bytes.len(), bytes.clone()),
                Shorts(values) => {
                    let bytes = values.iter().flat_map(|v| self.u16(*v)).collect();
                    (3, values.len(), bytes)
                }
                Longs(values) => (4, values.len(), longs(values)),
                Rationals(values) => (5, values.len() / 2, longs(values)),
                Directory(fields) => (4, 1, self.u32(self.directory(out, base, fields)).into()),
            };
            if value.len() > 4 {
                let at = base + out.len() as u32;
                out.extend(&value);
                out.resize(out.len().next_multiple_of(2), 0);
                value = self.u32(at).into();
            }
            value.resize(4, 0);
            let entry = &mut out[start + 2 + index * 12..][..12];
            entry[..2].copy_from_slice(&self.u16(*tag));
            entry[2..4].copy_from_slice(&self.u16(kind));
            entry[4..8].copy_from_slice(&self.u32(count as u32));
            entry[8..].copy_from_slice(&value);
        }
        base + start as u32
    }

    fn fields(&self, layers_at: u32) -> Vec<(u16, Field)> {
        let text = |text: &str| Bytes(2, [text.as_bytes(), b"\0"].concat());
        let long = |byte: u8, len: usize| {
            let len = if self.has_long_fields { len } else { 100 };
            vec![byte; len]
        };
        let photoshop = [
            resource(1028, "", &iptc("Secret")),
            resource(1039, "icc", b"SOURCE PROFILE!"),
            resource(1036, "", &long(b'p', 150_000)),
        ];
        let exif = vec![
            (0x829A, Rationals(vec![1, 250])),
            (0x8827, Shorts(vec![400])),
            (0x9003, text("2026:12:30 12:00:00")),
            (0x927C, Bytes(7, long(b'm', 100_000))),
            (0x9286, Bytes(7, long(b'u', 200_000))),
            (0xA005, Directory(vec![(1, text("R98"))])),
            (0xA434, text("E 24-200mm F4")),
        ];
        let gps = vec![
            (1, text("N")),
            (2, Rationals(vec![48, 1, 8, 1, 137_544, 10_000])),
            (3, text("E")),
            (4, Rationals(vec![11, 1, 34, 1, 340_464, 10_000])),
            (5, Bytes(1, vec![0])),
            (6, Rationals(vec![519, 1])),
        ];
        let mut fields = vec![
            (0x0100, Longs(vec![2])),
            (0x0101, Longs(vec![1])),
            (0x0102, Shorts(vec![8, 8, 8])),
            (0x0103, Shorts(vec![1])),
            (0x0106, Shorts(vec![2])),
            (0x010F, text("SONY")),
            (0x0110, text("ILCE-7C")),
            // The pixels are the start of the layers.
            (0x0111, Longs(vec![layers_at])),
            (0x0112, Shorts(vec![1])),
            (0x0115, Shorts(vec![3])),
            (0x0116, Longs(vec![1])),
            (0x0117, Longs(vec![6])),
            (0x011A, Rationals(vec![300, 1])),
            (0x011B, Rationals(vec![300, 1])),
            (0x0128, Shorts(vec![2])),
            (0x02BC, Bytes(1, packet("", "", &[PLACE]).into_bytes())),
            (0x83BB, Bytes(7, iptc("Secret"))),
            (PHOTOSHOP_BLOCK, Bytes(1, photoshop.concat())),
            (0x8769, Directory(exif)),
            (0x8825, Directory(gps)),
            (LAYERS, Bytes(7, Vec::new())),
            (COMMENT, Bytes(1, long(b'c', 700_000))),
            (XP_KEYWORDS, Bytes(1, xp_keywords("Secret;Beach"))),
        ];
        if self.has_long_fields {
            fields.extend([
                (TOO_LONG[0], Bytes(1, vec![1; MAX_COPIED_EXIF_BYTES + 1])),
                (TOO_LONG[1], Longs(vec![2; 750_000])),
                (LONGEST, Bytes(7, vec![3; MAX_COPIED_EXIF_BYTES])),
                (TOO_LONG[2], Bytes(2, vec![b't'; 3_000_000])),
            ]);
        }
        fields
    }

    /// The layers are a hole in the file, which takes no room on the disk.
    fn write(&self, layers: u32) -> Photo {
        let (layers_at, first) = if self.directories_last {
            (8, 8 + layers)
        } else {
            (12 << 20, 8)
        };
        let mut directories = Vec::new();
        let fields = self.fields(layers_at);
        self.directory(&mut directories, first, &fields);
        // The layers are not in memory for the writing either.
        let entry = directories[2..]
            .as_chunks::<12>()
            .0
            .iter()
            .position(|entry| entry[..2] == self.u16(LAYERS))
            .unwrap();
        let place = [self.u32(layers), self.u32(layers_at)].concat();
        directories[2 + entry * 12 + 4..][..8].copy_from_slice(&place);
        // A second picture, as of a file with several pages.
        let page = [
            (0x010F, Bytes(2, b"Other camera\0".to_vec())),
            (0x0111, Longs(vec![layers_at])),
            (0x0117, Longs(vec![6])),
        ];
        let second = self.directory(&mut directories, first, &page);
        directories[2 + fields.len() * 12..][..4].copy_from_slice(&self.u32(second));
        assert!(self.directories_last || directories.len() < layers_at as usize);

        let photo = Photo::new("source.tif", b"");
        let file = std::fs::File::create(&photo.path).unwrap();
        let magic: &[u8] = if self.little { b"II*\0" } else { b"MM\0*" };
        file.write_all_at(magic, 0).unwrap();
        file.write_all_at(&self.u32(first), 4).unwrap();
        file.write_all_at(&directories, first.into()).unwrap();
        file.write_all_at(b"LAYERS", layers_at.into()).unwrap();
        let end = u64::from(layers_at + layers);
        if file.metadata().unwrap().len() < end {
            file.set_len(end).unwrap();
        }
        photo
    }
}

fn exported(photo: &Photo, format: &str, xmp: &ExportXmp, strip_gps: bool) -> Vec<u8> {
    let settings = serde_json::from_value(serde_json::json!({
        "jpegQuality": 90, "keepMetadata": true, "stripGps": strip_gps,
        "resize": null, "filenameTemplate": null, "watermark": null,
    }))
    .unwrap();
    let output = photo.path.with_file_name(format!("export.{format}"));
    let source = photo.path.to_str().unwrap();
    crate::export::encode::save_image_with_metadata(
        &DynamicImage::new_rgb8(16, 8),
        None,
        &output,
        source,
        xmp,
        &settings,
    )
    .unwrap();
    let bytes = std::fs::read(&output).unwrap();
    // The next export does not replace a file.
    std::fs::remove_file(&output).unwrap();
    bytes
}

fn moved() -> ExportXmp {
    ExportXmp {
        gps: Some(Gps {
            lat: 21.0,
            lon: -157.0,
            alt: None,
        }),
        ..export_of(&[], "")
    }
}

#[test]
fn an_export_of_a_large_tiff_has_the_metadata_of_the_whole_file() {
    const LIMIT: u64 = 16 << 20;
    for (little, directories_last) in [(true, false), (true, true), (false, false), (false, true)] {
        let layered = Layered {
            little,
            directories_last,
            ..PLAIN
        };
        let (small, large) = (layered.write(100), layered.write(17 << 20));
        let len = |photo: &Photo| std::fs::metadata(&photo.path).unwrap().len();
        assert!(len(&small) < LIMIT && len(&large) > LIMIT);
        let formats: &[&str] = if little && !directories_last {
            &["tif", "jpg", "png", "webp", "jxl"]
        } else {
            &["tif"]
        };
        for (name, private, xmp, strip_gps) in [
            ("everything", false, export_of(&[], ""), false),
            ("private keyword", true, export_of(&[], ""), false),
            ("moved", false, moved(), false),
            ("without place", false, export_of(&[], ""), true),
        ] {
            let _rules = if private {
                Rules::private(&[&["Secret"]])
            } else {
                Rules::private(&[])
            };
            for format in formats {
                let case = format!("{name}, {format}, {little}, {directories_last}");
                let expected = exported(&small, format, &xmp, strip_gps);
                let found = exported(&large, format, &xmp, strip_gps);
                assert!(found == expected, "{case}");
                if *format != "tif" {
                    continue;
                }
                let exif = Metadata::new_from_vec(&found, FileExtension::TIFF).unwrap();
                let has = |tag| exif.get_tag_by_hex(tag, None).next().is_some();
                assert!(has(0x010F) && has(0xA434), "{case}");
                assert!(has(COMMENT) && has(LONGEST), "{case}");
                assert!(!has(LAYERS) && !TOO_LONG.into_iter().any(has), "{case}");
                // It can hold the city too, so it leaves with the place.
                assert_eq!(has(0x83BB), !private && !strip_gps, "{case}");
                assert_eq!(exif_place(&exif).is_some(), !strip_gps, "{case}");
            }
        }
    }
}

fn peak_mb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let kb: u64 = peak
        .unwrap()
        .trim()
        .trim_end_matches(" kB")
        .parse()
        .unwrap();
    kb / 1024
}

const IN_CHILD: &str = "RAPIDROOM_EXPORTED_TIFF_CHILD";

/// In a process of its own, because the peak counts all tests that run at the same time.
/// `RAPIDROOM_LAYERS_MB=1000` measures a larger file.
#[test]
fn a_layered_tiff_is_exported_without_its_layers_in_memory() {
    if std::env::var_os(IN_CHILD).is_none() {
        let name = "a_layered_tiff_is_exported_without_its_layers_in_memory";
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
    let layered = Layered {
        has_long_fields: false,
        ..PLAIN
    };
    // The file with few layers is 12 MB long, so its layers go first in this one.
    let small = Layered {
        directories_last: true,
        ..layered
    }
    .write(100);
    let large = layered.write(layers << 20);
    // A private keyword and another place are looked up in the EXIF of the source once more.
    let _rules = Rules::private(&[&["Secret"]]);
    let export =
        |photo: &Photo| ["tif", "jpg"].map(|format| exported(photo, format, &moved(), false));
    let expected = export(&small);
    let before = peak_mb();
    let started = std::time::Instant::now();
    let found = export(&large);
    let more = peak_mb() - before;
    println!(
        "{layers} MB of layers: {more} MB more memory, {:?}",
        started.elapsed()
    );
    assert!(found == expected);
    assert!(more < 50, "{more} MB more memory for {layers} MB of layers");
}
