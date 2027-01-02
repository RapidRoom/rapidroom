use super::*;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// A folder of raws for a long run by hand: each file gets the same damage as the small ones.
const RAWS: &str = "RAPIDROOM_DAMAGED_RAWS";
const ROUNDS: &str = "RAPIDROOM_DAMAGED_ROUNDS";
const CHILD_DIR: &str = "RAPIDROOM_DAMAGED_CHILD";
const CHILD_RAW: &str = "RAPIDROOM_DAMAGED_RAW";

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }
}

fn dng() -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drone.DNG");
    crate::adjustments::rapidroom_lens::dng_lens_tests::drone_dng(&path);
    std::fs::read(path).unwrap()
}

/// An old Kodak raw: a plain TIFF, read by another decoder than a DNG.
fn kodak(width: u32, height: u32) -> Vec<u8> {
    use rawler::formats::tiff::TiffWriter;
    use rawler::tags::TiffCommonTag;
    let mut file = std::io::Cursor::new(Vec::new());
    let tiff = TiffWriter::new(&mut file).unwrap();
    let mut root = tiff.new_directory();
    root.add_tag(TiffCommonTag::Make, "KODAK");
    root.add_tag(TiffCommonTag::Model, "DCS460D         FILE VERSION 3");
    root.add_tag(TiffCommonTag::NewSubFileType, 0_u32);
    root.add_tag(TiffCommonTag::ImageWidth, width);
    root.add_tag(TiffCommonTag::ImageLength, height);
    root.add_tag(TiffCommonTag::StripOffsets, 8_u32);
    root.add_tag(TiffCommonTag::GrayResponse, &vec![0_u16; 256]);
    tiff.build(root).unwrap();
    let mut file = file.into_inner();
    file.resize(file.len() + 64 * 64, 7);
    file
}

fn is_accepted(bytes: &[u8]) -> bool {
    get_decoder(&RawSource::new_from_slice(bytes)).is_ok()
}

/// Every TIFF entry of a file, as (tag, place of its 12 bytes), and the data that it points to.
/// Camera formats hold several small TIFFs, in boxes and maker notes.
fn tiff_entries(bytes: &[u8]) -> (Vec<(u16, usize)>, Vec<Range<usize>>) {
    let (mut entries, mut data) = (Vec::new(), Vec::new());
    for base in 0..bytes.len().saturating_sub(8) {
        let little = match &bytes[base..base + 4] {
            b"II*\0" | b"IIU\0" | b"IIRO" => true,
            b"MM\0*" => false,
            _ => continue,
        };
        let read = |at: usize, len: usize| {
            let value = bytes.get(at..at.checked_add(len)?)?;
            let add = |n: usize, byte: &u8| n << 8 | usize::from(*byte);
            Some(match little {
                true => value.iter().rev().fold(0, add),
                false => value.iter().fold(0, add),
            })
        };
        let mut lists = Vec::from_iter(read(base + 4, 4));
        let mut seen = HashSet::new();
        while let Some(list) = lists.pop() {
            let at = base + list;
            let Some(count) = read(at, 2).filter(|count| seen.insert(list) && *count < 512) else {
                continue;
            };
            for entry in (0..count).map(|index| at + 2 + index * 12) {
                let (Some(tag), Some(count), Some(value)) =
                    (read(entry, 2), read(entry + 4, 4), read(entry + 8, 4))
                else {
                    break;
                };
                entries.push((tag as u16, entry));
                match tag {
                    0x14a if count > 1 => {
                        let lists_at = (0..count.min(16)).map(|i| base + value + i * 4);
                        lists.extend(lists_at.filter_map(|at| read(at, 4)));
                    }
                    0x14a | 0x8769 | 0x8825 | 0xf000 => lists.push(value),
                    _ if count > 4 && base + value + 64 < bytes.len() => {
                        data.push(base + value..base + value + count.min(64));
                    }
                    _ => {}
                }
            }
            lists.extend(read(at + 2 + count * 12, 4).filter(|next| *next > 0));
        }
    }
    (entries, data)
}

/// The sizes that are no TIFF entries: a RAF's own list and header, and Canon's picture box.
fn other_places(bytes: &[u8]) -> Vec<Range<usize>> {
    let header = 0..bytes.len().min(160);
    let mut places = vec![header];
    if bytes.starts_with(b"FUJIFILM") {
        let list = u32::from_be_bytes(bytes[0x5c..0x60].try_into().unwrap()) as usize;
        places.push(list..(list + 200).min(bytes.len()));
    }
    let boxes = bytes.windows(4).take(1 << 20).enumerate();
    places.extend(
        boxes
            .filter(|(_, name)| *name == b"CMP1")
            .map(|(at, _)| at..at + 60),
    );
    places
}

type Step = (&'static str, fn(&[u8]));

/// Everything that opening a photo, its thumbnail and the Denoise window ask of a raw.
const HEADER: [Step; 6] = [
    ("first look", |bytes| {
        crate::decode::raw_processing::read_as_shot(bytes);
    }),
    ("size", |bytes| {
        crate::decode::raw_processing::get_raw_dimensions(bytes);
    }),
    ("lens", |bytes| {
        crate::decode::raw_processing::embedded_lens(bytes);
    }),
    ("frame", |bytes| {
        crate::decode::raw_processing::developed_frame(bytes);
    }),
    ("metadata", |bytes| {
        crate::metadata::exif_processing::read_raw_metadata_in(bytes);
    }),
    ("denoise methods", |bytes| {
        crate::ai::rapidroom_denoise_methods::from_header(&RawSource::new_from_slice(bytes));
    }),
];
/// Slow with a real raw, so only for some of the damaged files.
const PICTURES: [Step; 2] = [
    ("preview", |bytes| {
        crate::decode::rapidroom_image_loader::embedded_preview(bytes, None);
    }),
    ("decode", |bytes| {
        let _ = crate::decode::raw_processing::develop_raw_image(
            bytes, true, 0.0, 0.0, false, None, false, None,
        );
    }),
];

#[test]
fn a_size_that_does_not_fit_in_the_file_is_refused() {
    for (width, height, accepted) in [
        (64, 64, true),
        (6000, 4000, true),
        (u32::MAX, 64, false),
        (1 << 17, 1 << 17, false),
    ] {
        assert_eq!(is_accepted(&kodak(width, height)), accepted, "{width}");
    }

    let whole = dng();
    assert!(is_accepted(&whole));
    for tag in [IMAGE_WIDTH, IMAGE_LENGTH, SAMPLES_PER_PIXEL] {
        let mut damaged = whole.clone();
        set_tag(&mut damaged, tag, 1 << 24);
        assert!(!is_accepted(&damaged), "{tag:#x}");
    }

    let mut minolta = vec![0; 64];
    minolta[7] = 40;
    minolta[8..12].copy_from_slice(b"\0PRD");
    minolta[24..28].copy_from_slice(&[1, 2, 3, 4]);
    assert_eq!(minolta_size(&minolta), Some((0x304, 0x102)));
    let words: [u32; 15] = [0, 0, 0, 0, 20, 0, 0, 2, 0, 0x108, 4, 4, 70, 0x109, 4];
    let word = |at: usize| words.iter().chain(&[4, 50]).nth(at / 4).copied();
    assert_eq!(phase_one_size(word), Some((70, 50)));
}

fn set_tag(bytes: &mut [u8], tag: u16, value: u32) {
    let entries = tiff_entries(bytes).0;
    let place = entries.iter().find(|(found, _)| *found == tag);
    let at = place.expect("the tag").1;
    bytes[at + 2..at + 4].copy_from_slice(&4_u16.to_le_bytes());
    bytes[at + 4..at + 8].copy_from_slice(&1_u32.to_le_bytes());
    bytes[at + 8..at + 12].copy_from_slice(&value.to_le_bytes());
}

/// Memory that the system refuses ends the process, so each damaged raw is read in a child.
#[cfg(target_os = "linux")]
#[test]
fn no_damage_in_a_raw_ends_the_app() {
    let mut raws = vec!["drone.DNG".to_string(), "kodak.DCS".to_string()];
    if let Some(dir) = std::env::var_os(RAWS) {
        let files = std::fs::read_dir(dir).unwrap();
        raws.extend(files.map(|file| file.unwrap().path().display().to_string()));
    }
    let read = |raw: &String| {
        let dir = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!(
                    "{}::read_a_damaged_raw",
                    &module_path!()["rapidraw_lib::".len()..]
                ),
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD_DIR, dir.path())
            .env(CHILD_RAW, raw)
            .output()
            .unwrap();
        let last = std::fs::read_to_string(dir.path().join("last")).unwrap_or_default();
        let output = String::from_utf8_lossy(&child.stderr);
        println!("{raw}: {:?} at {last}\n{output}", child.status);
        child.status.success() && last == "done"
    };
    // Four at a time: each child decodes whole pictures.
    let mut failed = Vec::new();
    for raws in raws.chunks(4) {
        std::thread::scope(|scope| {
            let children: Vec<_> = raws
                .iter()
                .map(|raw| (raw, scope.spawn(|| read(raw))))
                .collect();
            for (raw, child) in children {
                if !child.join().unwrap() {
                    failed.push(raw);
                }
            }
        });
    }
    assert!(failed.is_empty(), "{failed:?}");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run by no_damage_in_a_raw_ends_the_app"]
fn read_a_damaged_raw() {
    let Some(dir) = std::env::var_os(CHILD_DIR) else {
        return;
    };
    let last = std::path::Path::new(&dir).join("last");
    let most = libc::rlimit {
        rlim_cur: 8 << 30,
        rlim_max: 8 << 30,
    };
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &most) }, 0);

    static PANICS: std::sync::Mutex<BTreeMap<String, usize>> =
        std::sync::Mutex::new(BTreeMap::new());
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(ToString::to_string);
        let mut panics = PANICS.lock().unwrap_or_else(|e| e.into_inner());
        *panics.entry(place.unwrap_or_default()).or_default() += 1;
    }));
    let run = |label: &str, bytes: &[u8], (step, read): Step| {
        std::fs::write(&last, format!("{label}, {step}")).unwrap();
        catch_unwind(AssertUnwindSafe(|| read(bytes))).is_err()
    };

    let name = std::env::var(CHILD_RAW).unwrap();
    let whole = match name.as_str() {
        "drone.DNG" => dng(),
        "kodak.DCS" => kodak(64, 64),
        path => std::fs::read(path).unwrap(),
    };
    let rounds = std::env::var(ROUNDS).map_or(1500, |rounds| rounds.parse().unwrap());
    let mut uncaught = BTreeMap::<String, usize>::new();
    assert!(is_accepted(&whole), "{name}");
    let (entries, data) = tiff_entries(&whole);
    let places: Vec<_> = other_places(&whole).into_iter().chain(data).collect();
    let sizes = entries.iter().filter(|(tag, _)| {
        [
            IMAGE_WIDTH,
            IMAGE_LENGTH,
            SAMPLES_PER_PIXEL,
            TILE_WIDTH,
            TILE_LENGTH,
        ]
        .contains(tag)
    });
    let sizes: Vec<_> = sizes.map(|(_, at)| *at).collect();
    let mut random = Random(0x1278);
    let mut bytes = whole.clone();
    for round in 0..rounds {
        let mut changed = Vec::new();
        for _ in 0..1 + random.below(3) {
            let value = match random.below(6) {
                0 => u32::MAX,
                1 => 0x7fff_ffff,
                2 => 1 << random.below(32),
                3 => 0,
                _ => random.next() as u32,
            };
            // A size, any entry, or a byte of the data.
            let (at, len) = match random.below(4) {
                0 if !sizes.is_empty() => (sizes[random.below(sizes.len())] + 8, 4),
                1 | 2 if !entries.is_empty() => {
                    let at = entries[random.below(entries.len())].1;
                    (at + [0, 2, 4, 8, 8][random.below(5)], 4)
                }
                _ => {
                    let place = places[random.below(places.len())].clone();
                    (place.start + random.below(place.len()), 1 + random.below(4))
                }
            };
            let end = (at + len).min(bytes.len());
            bytes[at..end].copy_from_slice(&value.to_le_bytes()[..end - at]);
            changed.push(at..end);
        }
        let label = format!("{name}, round {round}, {changed:?}");
        let pictures = (round % 8 == 0).then_some(PICTURES);
        for step in HEADER.into_iter().chain(pictures.into_iter().flatten()) {
            if run(&label, &bytes, step) {
                *uncaught.entry(step.0.to_string()).or_default() += 1;
            }
        }
        for place in changed {
            bytes[place.clone()].copy_from_slice(&whole[place]);
        }
    }
    eprintln!("not caught by: {uncaught:?}, panics: {:?}", PANICS.lock());
    // The callers of a whole decode catch its panics.
    uncaught.remove("decode");
    uncaught.remove("preview");
    assert!(uncaught.is_empty(), "{uncaught:?}");
    std::fs::write(&last, "done").unwrap();
}
