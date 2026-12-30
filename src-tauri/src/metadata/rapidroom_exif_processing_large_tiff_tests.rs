use super::*;
use crate::decode::rapidroom_image_loader::FileRanges;
use std::os::unix::fs::FileExt;

const LAYERS: u16 = 37724;

/// A TIFF with a few EXIF fields and `layers` bytes of Photoshop layer data. The directories
/// come first, as Photoshop writes them, or last, as libtiff does.
struct Layered {
    little: bool,
    directories_last: bool,
    layers: u64,
}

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

    fn entry(&self, tag: u16, kind: u16, count: u32, value: [u8; 4]) -> Vec<u8> {
        [
            &self.u16(tag)[..],
            &self.u16(kind),
            &self.u32(count),
            &value,
        ]
        .concat()
    }

    /// The layer data is a hole in the file but for its first and last bytes, so that the
    /// file takes no room on the disk.
    fn write(&self, path: &Path) {
        let layers_at = if self.directories_last { 8 } else { 4096 };
        let first = if self.directories_last {
            8 + self.layers as u32
        } else {
            8
        };
        let (texts, exif) = (first + 200, first + 300);
        let mut directories = vec![0; 400];
        let mut put = |at: u32, bytes: &[u8]| {
            let at = (at - first) as usize;
            directories[at..at + bytes.len()].copy_from_slice(bytes);
        };
        put(
            first,
            &[
                &self.u16(5)[..],
                &self.entry(0x0100, 4, 1, self.u32(6000)),
                &self.entry(0x010f, 2, 5, self.u32(texts)),
                &self.entry(0x0110, 2, 8, self.u32(texts + 5)),
                &self.entry(0x8769, 4, 1, self.u32(exif)),
                &self.entry(LAYERS, 7, self.layers as u32, self.u32(layers_at)),
                &self.u32(0),
            ]
            .concat(),
        );
        put(texts, b"SONY\0ILCE-7C\0");
        put(texts + 20, b"2026:12:30 12:00:00\0");
        put(texts + 40, &[self.u32(1), self.u32(250)].concat());
        put(
            exif,
            &[
                &self.u16(2)[..],
                &self.entry(0x829a, 5, 1, self.u32(texts + 40)),
                &self.entry(0x9003, 2, 20, self.u32(texts + 20)),
                &self.u32(0),
            ]
            .concat(),
        );

        let file = fs::File::create(path).unwrap();
        let magic: &[u8] = if self.little { b"II*\0" } else { b"MM\0*" };
        file.write_all_at(magic, 0).unwrap();
        file.write_all_at(&self.u32(first), 4).unwrap();
        file.write_all_at(&directories, first.into()).unwrap();
        file.set_len((u64::from(layers_at) + self.layers).max(u64::from(first) + 400))
            .unwrap();
        let end = u64::from(layers_at) + self.layers;
        file.write_all_at(b"Adobe Photoshop", layers_at.into())
            .unwrap();
        file.write_all_at(b"last layer", end - 10).unwrap();
    }
}

/// How these files were read before: the parser gets the whole file.
fn from_whole_file(bytes: &[u8]) -> HashMap<String, String> {
    let exif = exif::Reader::new().read_raw(bytes.to_vec()).unwrap();
    exif.fields()
        .map(|field| {
            let text = match &field.value {
                Value::Ascii(_) => clean_ascii_value(&field.value).unwrap(),
                Value::Rational(v) if field.tag == exif::Tag::ExposureTime => {
                    rapidroom_exif_processing::exposure_time_text(v[0].num, v[0].denom)
                }
                _ => field.display_value().with_unit(&exif).to_string(),
            };
            (field.tag.to_string(), truncate_large_exif(&text))
        })
        .collect()
}

#[test]
fn a_layered_tiff_is_read_without_its_layers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("layers.tif");
    for (little, directories_last) in [(true, false), (true, true), (false, false), (false, true)] {
        Layered {
            little,
            directories_last,
            layers: 40 << 20,
        }
        .write(&path);

        let file = FileRanges::open(&path).unwrap();
        let exif = read_exif_data_in("layers.tif", &file);
        let read: u64 = file.reads().iter().map(|(_, len)| len).sum();
        let case = format!("little {little}, directories last {directories_last}");

        assert!(read < 2 << 20, "{case}: read {read} bytes");
        assert_eq!(exif["Model"], "ILCE-7C", "{case}");
        assert_eq!(exif["ExposureTime"], "1/250 s", "{case}");
        let bytes = fs::read(&path).unwrap();
        assert_eq!(exif, from_whole_file(&bytes), "{case}");
        assert_eq!(exif, read_exif_data_from_bytes("layers.tif", &bytes));
    }
}

#[test]
fn layers_within_the_prefix_and_damaged_directories_read_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("layers.tif");
    let layered = Layered {
        little: true,
        directories_last: true,
        layers: 1 << 20,
    };
    layered.write(&path);
    let bytes = fs::read(&path).unwrap();
    assert_eq!(
        read_exif_data_from_bytes("layers.tif", &bytes),
        from_whole_file(&bytes)
    );

    // Cut short, and a directory that names itself as the next one.
    let first = 8 + layered.layers as usize;
    let mut looped = bytes.clone();
    looped[first + 2 + 5 * 12..][..4].copy_from_slice(&(first as u32).to_le_bytes());
    for damaged in [&bytes[..bytes.len() - 390], &looped] {
        assert!(exif::Reader::new().read_raw(damaged.to_vec()).is_err());
        assert!(read_exif_data_from_bytes("layers.tif", damaged).is_empty());
    }
}

/// Peak memory of a scan, for `/usr/bin/time -v`: `RAPIDROOM_LAYERS_MB=300`.
#[test]
#[ignore = "a measurement"]
fn layered_tiff_memory() {
    let layers: u64 = std::env::var("RAPIDROOM_LAYERS_MB")
        .unwrap()
        .parse()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("layers.tif");
    Layered {
        little: true,
        directories_last: false,
        layers: layers << 20,
    }
    .write(&path);
    let started = std::time::Instant::now();
    let file = RawFile::open(&path).unwrap();
    assert_eq!(read_exif_data_in("layers.tif", &file)["Make"], "SONY");
    println!("read in {:?}", started.elapsed());
}
