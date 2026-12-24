//! Gamut warning and paper white (#863), on a small synthetic printer/paper.
use super::tests::CACHE_TESTS;
use super::*;
use image::Rgba;
use std::io::Write;

const PAPER_BLACK_L: f64 = 16.0;
const PAPER_MAX_CHROMA: f64 = 40.0;
const PAPER_WHITE_XYZ: [f64; 3] = [0.80, 0.82, 0.62];

fn be16(value: f64) -> [u8; 2] {
    ((value * 65535.0).round().clamp(0.0, 65535.0) as u16).to_be_bytes()
}

/// An `mft2` table with an identity 2×2×2 grid, so its curves are the whole profile.
fn mft2(input: [&dyn Fn(f64) -> f64; 3], output: [&dyn Fn(f64) -> f64; 3]) -> Vec<u8> {
    const ENTRIES: u16 = 4096;
    let mut tag = b"mft2\0\0\0\0\x03\x03\x02\0".to_vec();
    for i in 0..9 {
        tag.extend((if i % 4 == 0 { 0x10000i32 } else { 0 }).to_be_bytes());
    }
    tag.extend(ENTRIES.to_be_bytes());
    tag.extend(2u16.to_be_bytes());
    let curve = |tag: &mut Vec<u8>, f: &dyn Fn(f64) -> f64, entries: u16| {
        for i in 0..entries {
            tag.extend(be16(f(f64::from(i) / f64::from(entries - 1))));
        }
    };
    for f in input {
        curve(&mut tag, f, ENTRIES);
    }
    for corner in 0..8u8 {
        for bit in [4, 2, 1] {
            tag.extend(be16(f64::from(u8::from(corner & bit != 0))));
        }
    }
    for f in output {
        curve(&mut tag, f, 2);
    }
    tag
}

/// An RGB printer whose device values are L*, a* and b* of the print: black ink at
/// L* 16, nothing beyond a*/b* ±40, on a dark, yellowish paper. The perceptual table
/// halves all chroma, as real ones compress colours.
fn paper() -> tempfile::NamedTempFile {
    paper_with_black(PAPER_BLACK_L)
}

fn paper_with_black(black: f64) -> tempfile::NamedTempFile {
    const L_SCALE: f64 = 65280.0 / 65535.0 / 100.0;
    const AB_SCALE: f64 = 256.0 / 65535.0;
    // Real tables are coarse: colours the paper holds still come back up to ΔE 1 off.
    let coarse = |v: f64| (v * 64.0).round() / 64.0;
    let l = |v: f64| coarse((v / L_SCALE - black) / (100.0 - black));
    let l_back = |v: f64| (black + v * (100.0 - black)) * L_SCALE;
    let ab = |v: f64| coarse((v / AB_SCALE - 128.0 + PAPER_MAX_CHROMA) / (2.0 * PAPER_MAX_CHROMA));
    let ab_muted = |v: f64| (ab(v) - 0.5) / 2.0 + 0.5;
    let ab_back = |v: f64| (128.0 - PAPER_MAX_CHROMA + v * 2.0 * PAPER_MAX_CHROMA) * AB_SCALE;
    let line = |v: f64| v;
    let to_lab = mft2([&line, &line, &line], [&l_back, &ab_back, &ab_back]);
    let mut white = b"XYZ \0\0\0\0".to_vec();
    for value in PAPER_WHITE_XYZ {
        white.extend(((value * 65536.0) as i32).to_be_bytes());
    }
    let tags: [(&[u8; 4], Vec<u8>); 5] = [
        (b"A2B0", to_lab.clone()),
        (b"A2B1", to_lab),
        (
            b"B2A0",
            mft2([&l, &ab_muted, &ab_muted], [&line, &line, &line]),
        ),
        (b"B2A1", mft2([&l, &ab, &ab], [&line, &line, &line])),
        (b"wtpt", white),
    ];
    let mut header = vec![0u8; 128];
    header[8] = 2;
    header[9] = 0x40;
    header[12..24].copy_from_slice(b"prtrRGB Lab ");
    header[36..40].copy_from_slice(b"acsp");
    for (at, value) in [(68, 0xF6D6u32), (72, 0x10000), (76, 0xD32D)] {
        header[at..at + 4].copy_from_slice(&value.to_be_bytes());
    }
    let mut table = (tags.len() as u32).to_be_bytes().to_vec();
    let mut data = Vec::new();
    for (name, tag) in tags {
        let at = 128 + 4 + 12 * 5 + data.len() as u32;
        table.extend(name);
        table.extend(at.to_be_bytes());
        table.extend((tag.len() as u32).to_be_bytes());
        data.extend(tag);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    let size = (header.len() + table.len() + data.len()) as u32;
    header[..4].copy_from_slice(&size.to_be_bytes());
    let mut file = tempfile::NamedTempFile::new().unwrap();
    for part in [header, table, data] {
        file.write_all(&part).unwrap();
    }
    file
}

fn options(file: &tempfile::NamedTempFile) -> PrintProfileOptions {
    super::tests::options(file)
}

fn proofed(colour: [u8; 3], options: &PrintProfileOptions) -> [u8; 3] {
    let [r, g, b] = colour;
    let mut image = RgbaImage::from_pixel(1, 1, Rgba([r, g, b, 9]));
    soft_proof(&mut image, options).unwrap();
    let Rgba([r, g, b, alpha]) = *image.get_pixel(0, 0);
    assert_eq!(alpha, 9);
    [r, g, b]
}

fn turn() -> std::sync::MutexGuard<'static, ()> {
    CACHE_TESTS.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn gamut_warning_marks_only_colours_the_paper_cannot_hold() {
    let _turn = turn();
    let file = paper();
    for (intent, bpc) in [
        (PrintIntent::Relative, true),
        (PrintIntent::Perceptual, true),
        (PrintIntent::Perceptual, false),
    ] {
        let warn = PrintProfileOptions {
            intent,
            black_point_compensation: bpc,
            gamut_warning: true,
            ..options(&file)
        };
        // Skin, foliage, a dull sky, a brown: chroma up to about 30.
        for inside in [
            [200, 160, 140],
            [100, 115, 80],
            [130, 150, 175],
            [90, 65, 50],
        ] {
            assert_ne!(
                proofed(inside, &warn),
                GAMUT_COLOUR,
                "{inside:?} {intent:?}"
            );
        }
        for grey in 0..=255 {
            assert_ne!(proofed([grey; 3], &warn), GAMUT_COLOUR, "{grey} {intent:?}");
        }
        for outside in [
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [0, 255, 255],
            [255, 255, 0],
            [230, 90, 20],
        ] {
            assert_eq!(
                proofed(outside, &warn),
                GAMUT_COLOUR,
                "{outside:?} {intent:?}"
            );
        }
    }
}

/// On a paper with a weak black, like newsprint, small misses in deep shadows stay
/// small: they are judged as seen on the paper, not stretched back to the photo.
#[test]
fn gamut_warning_leaves_shadows_alone_on_a_paper_with_weak_black() {
    let _turn = turn();
    let file = paper_with_black(43.0);
    let warn = PrintProfileOptions {
        gamut_warning: true,
        ..options(&file)
    };
    for shade in 0..=60u8 {
        for tint in [[0, 0, 0], [0, 6, 2], [6, 2, 0], [0, 0, 6]] {
            let shadow = tint.map(|tint: u8| shade + tint);
            assert_ne!(proofed(shadow, &warn), GAMUT_COLOUR, "{shadow:?}");
        }
    }
}

/// Without black point compensation the paper clips deep shadows for real.
#[test]
fn gamut_warning_marks_shadows_only_when_they_are_clipped() {
    let _turn = turn();
    let file = paper();
    let clipped = PrintProfileOptions {
        black_point_compensation: false,
        gamut_warning: true,
        ..options(&file)
    };
    assert_eq!(proofed([0; 3], &clipped), GAMUT_COLOUR);
    assert_eq!(proofed([15; 3], &clipped), GAMUT_COLOUR);
    assert_ne!(proofed([60; 3], &clipped), GAMUT_COLOUR);
}

/// Unmarked pixels are the plain proof, and the count matches the marked ones.
#[test]
fn gamut_warning_leaves_the_rest_of_the_proof_alone() {
    let _turn = turn();
    let file = paper();
    let source = RgbaImage::from_fn(256, 512, |x, y| {
        Rgba([x as u8, (y / 2) as u8, (x * y / 512) as u8, 255])
    });
    let mut plain = source.clone();
    assert_eq!(soft_proof(&mut plain, &options(&file)).unwrap(), 0);
    let warn = PrintProfileOptions {
        gamut_warning: true,
        ..options(&file)
    };
    let mut warned = source.clone();
    let marked = soft_proof(&mut warned, &warn).unwrap();
    let changed = plain.pixels().zip(warned.pixels()).filter(|(a, b)| a != b);
    let mut count = 0;
    for (_, pixel) in changed {
        assert_eq!(pixel.0[..3], GAMUT_COLOUR);
        count += 1;
    }
    assert_eq!(count, marked);
    assert!(marked > 10_000 && marked < 120_000, "{marked}");
}

/// The per-cell shortcut must not change a single decision.
#[test]
fn gamut_cells_agree_with_the_interpolated_table() {
    let _turn = turn();
    let file = paper();
    let warn = PrintProfileOptions {
        gamut_warning: true,
        ..options(&file)
    };
    let proof = proof_for(&warn).unwrap();
    let fast = proof.gamut.as_ref().unwrap();
    let slow = GamutTable {
        corners: fast.corners.clone(),
        cells: vec![None; fast.cells.len()],
    };
    for i in 0..1u32 << 18 {
        let [r, g, b] = [i >> 12, i >> 6 & 63, i & 63].map(|v| (v * 255 / 63) as u8);
        let pixel = [r, g, b, 255];
        assert_eq!(
            fast.is_outside(&pixel),
            slow.is_outside(&pixel),
            "{pixel:?}"
        );
    }
}

/// Both options off is LittleCMS's proof as it was before #863, byte for byte.
#[test]
fn the_proof_with_both_options_off_is_unchanged() {
    let _turn = turn();
    let file = paper();
    let source = RgbaImage::from_fn(128, 128, |x, y| {
        Rgba([(x * 2) as u8, (y * 2) as u8, (x ^ y) as u8, 200])
    });
    for bpc in [true, false] {
        for intent in [PrintIntent::Relative, PrintIntent::Perceptual] {
            let options = PrintProfileOptions {
                intent,
                black_point_compensation: bpc,
                ..options(&file)
            };
            let context = ThreadContext::new();
            let srgb = builtin(&context, OutputColorSpace::Srgb).unwrap();
            let bytes = read_profile(&options.profile_path).unwrap();
            let printer = parse_profile(&context, &bytes, true).unwrap();
            let before: ProofTransform = Transform::new_proofing_context(
                &context,
                &srgb,
                PixelFormat::RGBA_8,
                &srgb,
                PixelFormat::RGBA_8,
                &printer,
                intent.lcms(),
                Intent::RelativeColorimetric,
                options.flags() | Flags::SOFT_PROOFING,
            )
            .unwrap();
            let mut expected = source.clone();
            before.transform_in_place(bytemuck::cast_slice_mut(expected.as_mut()));
            let mut now = source.clone();
            soft_proof(&mut now, &options).unwrap();
            assert_eq!(now, expected);
        }
    }
    let untouched = soft_proof_image(DynamicImage::ImageRgba8(source.clone()), None).unwrap();
    assert_eq!(untouched, DynamicImage::ImageRgba8(source));
}

#[test]
fn simulated_paper_shows_the_media_white_and_keeps_the_ink_black() {
    let _turn = turn();
    let file = paper();
    let plain = options(&file);
    let simulated = PrintProfileOptions {
        simulate_paper: true,
        ..options(&file)
    };
    assert!(proofed([255; 3], &plain).iter().all(|v| *v >= 254));
    // Media white relative to the D50 white of the profile connection space, as sRGB.
    let context = ThreadContext::new();
    let xyz = Profile::new_xyz_context(&context);
    let srgb = builtin(&context, OutputColorSpace::Srgb).unwrap();
    let from = (&xyz, PixelFormat::XYZ_DBL);
    let to = (&srgb, PixelFormat::RGB_8);
    let expected: Vec<[u8; 3]> =
        colorimetric(&context, from, to, false, &[PAPER_WHITE_XYZ]).unwrap();
    let white = proofed([255; 3], &simulated);
    for (white, expected) in white.iter().zip(expected[0]) {
        assert!(white.abs_diff(expected) <= 2, "{white} vs {expected}");
    }
    assert!(white[2] < white[0], "yellowish paper: {white:?}");
    // The ink's black is no monitor black in either view.
    assert!(proofed([0; 3], &plain)[0] > 30);
    assert!(proofed([0; 3], &simulated)[0] > 25);
}

#[test]
fn export_ignores_the_proof_only_options() {
    let file = paper();
    let image = DynamicImage::ImageRgb8(image::RgbImage::from_fn(64, 64, |x, y| {
        image::Rgb([(x * 4) as u8, (y * 4) as u8, 128])
    }));
    let plain = convert_export(&image, OutputColorSpace::Srgb, &options(&file)).unwrap();
    let extra = PrintProfileOptions {
        gamut_warning: true,
        simulate_paper: true,
        ..options(&file)
    };
    let same = convert_export(&image, OutputColorSpace::Srgb, &extra).unwrap();
    assert_eq!(plain, same);
}
