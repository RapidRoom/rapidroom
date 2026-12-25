use super::*;
use crate::export::settings::WatermarkAnchor;
use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder, ImageFormat};
use lcms2::{Intent, PixelFormat, Profile, Transform};
use moxcms::ColorProfile;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const SIDE: u32 = 60;
const PATCHES: [[u8; 3]; 6] = [
    [255, 0, 0],
    [0, 255, 0],
    [200, 60, 40],
    [40, 140, 200],
    [128, 128, 128],
    [30, 30, 30],
];
const SPACES: [OutputColorSpace; 3] = [
    OutputColorSpace::Srgb,
    OutputColorSpace::DisplayP3,
    OutputColorSpace::AdobeRgb,
];

/// Six stripes; the lower half is see-through in part.
fn stripes() -> DynamicImage {
    DynamicImage::ImageRgba8(RgbaImage::from_fn(SIDE, SIDE, |x, y| {
        let [r, g, b] = PATCHES[(x / 10) as usize];
        Rgba([r, g, b, if y < SIDE / 2 { 255 } else { 100 }])
    }))
}

fn png(dir: &Path, name: &str, image: &DynamicImage, icc: Option<&[u8]>) -> PathBuf {
    let path = dir.join(name);
    let mut encoder = PngEncoder::new(fs::File::create(&path).unwrap());
    if let Some(icc) = icc {
        encoder.set_icc_profile(icc.to_vec()).unwrap();
    }
    image.write_with_encoder(encoder).unwrap();
    path
}

fn source(logo: &Path) -> WatermarkSource {
    WatermarkSource::Image {
        path: logo.to_string_lossy().into_owned(),
    }
}

/// The logo over the whole of a black photo.
fn export(logo: &Path, mut photo: DynamicImage, space: OutputColorSpace) -> DynamicImage {
    let settings = WatermarkSettings {
        source: source(logo),
        anchor: WatermarkAnchor::Center,
        scale: 100.0,
        offset_x: 0.0,
        offset_y: 0.0,
        opacity: 100.0,
    };
    apply_watermark(&mut photo, &settings, space).unwrap();
    photo
}

fn black(color: ColorType) -> DynamicImage {
    match color {
        ColorType::Rgba16 => DynamicImage::new_rgba16(SIDE, SIDE),
        _ => DynamicImage::new_rgba8(SIDE, SIDE),
    }
}

fn stripe_colors(image: &DynamicImage) -> Vec<[f32; 3]> {
    let image = image.to_rgba32f();
    (0..6)
        .map(|i| {
            let [r, g, b, _] = image.get_pixel(i * 10 + 5, 10).0;
            [r, g, b]
        })
        .collect()
}

/// What another colour management system makes of the same stripes.
fn expected(logo: &DynamicImage, icc: &[u8], space: OutputColorSpace) -> Vec<[f32; 3]> {
    let from = Profile::new_icc(icc).unwrap();
    let to = Profile::new_icc(space.icc_profile()).unwrap();
    let intent = Intent::RelativeColorimetric;
    let colors = stripe_colors(logo);
    let mut converted = vec![[0.0f32; 3]; colors.len()];
    if logo.color().has_color() {
        Transform::new(
            &from,
            PixelFormat::RGB_FLT,
            &to,
            PixelFormat::RGB_FLT,
            intent,
        )
        .unwrap()
        .transform_pixels(&colors, &mut converted);
    } else {
        let gray: Vec<f32> = colors.iter().map(|color| color[0]).collect();
        Transform::new(
            &from,
            PixelFormat::GRAY_FLT,
            &to,
            PixelFormat::RGB_FLT,
            intent,
        )
        .unwrap()
        .transform_pixels(&gray, &mut converted);
    }
    for value in converted.as_flattened_mut() {
        *value = value.clamp(0.0, 1.0);
    }
    converted
}

fn assert_close(what: &str, actual: &[[f32; 3]], expected: &[[f32; 3]]) {
    let values = actual.as_flattened().iter().zip(expected.as_flattened());
    let off = values.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) * 255.0;
    assert!(
        off <= 2.0,
        "{what}: {off:.1} levels off\n{actual:?}\n{expected:?}"
    );
}

/// Logos with a profile that is not sRGB: name, picture, profile.
fn tagged_logos() -> Vec<(&'static str, DynamicImage, Vec<u8>)> {
    let deep = DynamicImage::ImageRgba16(stripes().to_rgba16());
    let gray = DynamicImage::ImageLumaA8(stripes().to_luma_alpha8());
    let deep_gray = DynamicImage::ImageLumaA16(deep.to_luma_alpha16());
    let gray_profile = |gamma| ColorProfile::new_gray_with_gamma(gamma).encode().unwrap();
    let of = |space: OutputColorSpace| space.icc_profile().to_vec();
    vec![
        ("adobe.png", stripes(), of(OutputColorSpace::AdobeRgb)),
        ("p3.png", stripes(), of(OutputColorSpace::DisplayP3)),
        ("prophoto16.png", deep, of(OutputColorSpace::ProPhotoRgb)),
        ("gray.png", gray, gray_profile(1.8)),
        ("gray16.png", deep_gray, gray_profile(2.6)),
    ]
}

#[test]
fn a_logo_with_a_profile_keeps_its_colors_in_the_export_and_the_preview() {
    let dir = TempDir::new().unwrap();
    for (name, logo, icc) in tagged_logos() {
        let path = png(dir.path(), name, &logo, Some(&icc));
        for space in SPACES {
            for depth in [ColorType::Rgba8, ColorType::Rgba16] {
                let exported = export(&path, black(depth), space);
                assert_close(
                    &format!("{name} as {space:?}, {depth:?}"),
                    &stripe_colors(&exported),
                    &expected(&logo, &icc, space),
                );
            }
        }
        let preview = load_watermark(&source(&path)).unwrap().preview();
        assert_close(
            &format!("preview of {name}"),
            &stripe_colors(&DynamicImage::ImageRgba8(preview.clone())),
            &expected(&logo, &icc, OutputColorSpace::Srgb),
        );
        assert_eq!(preview.get_pixel(5, 50)[3], 100, "{name}");
    }
}

/// Such a TIFF is small, and the decoder leaves its profile out.
#[test]
fn the_profile_of_a_small_tiff_logo_is_used() {
    let dir = TempDir::new().unwrap();
    let logo = DynamicImage::ImageRgb8(stripes().to_rgb8());
    let mut profile = OutputColorSpace::AdobeRgb.profile();
    let curve: Vec<u16> = (0..4096)
        .map(|i| ((i as f32 / 4095.0).powf(2.2) * 65535.0).round() as u16)
        .collect();
    for trc in [
        &mut profile.red_trc,
        &mut profile.green_trc,
        &mut profile.blue_trc,
    ] {
        *trc = Some(moxcms::ToneReprCurve::Lut(curve.clone()));
    }
    let icc = profile.encode().unwrap();
    let path = dir.path().join("logo.tif");
    let mut encoder = tiff::encoder::TiffEncoder::new(fs::File::create(&path).unwrap()).unwrap();
    let mut image = encoder
        .new_image::<tiff::encoder::colortype::RGB8>(SIDE, SIDE)
        .unwrap();
    image
        .encoder()
        .write_tag(tiff::tags::Tag::IccProfile, icc.as_slice())
        .unwrap();
    image.write_data(logo.as_bytes()).unwrap();

    let exported = export(&path, black(ColorType::Rgba8), OutputColorSpace::Srgb);
    assert_close(
        "tiff",
        &stripe_colors(&exported),
        &expected(&logo, &icc, OutputColorSpace::Srgb),
    );
}

#[test]
fn the_profile_of_a_small_grey_tiff_logo_is_used() {
    let dir = TempDir::new().unwrap();
    let logo = DynamicImage::ImageLuma8(stripes().to_luma8());
    let icc = ColorProfile::new_gray_with_gamma(1.8).encode().unwrap();
    let path = dir.path().join("logo.tif");
    let mut encoder = tiff::encoder::TiffEncoder::new(fs::File::create(&path).unwrap()).unwrap();
    let mut image = encoder
        .new_image::<tiff::encoder::colortype::Gray8>(SIDE, SIDE)
        .unwrap();
    image
        .encoder()
        .write_tag(tiff::tags::Tag::IccProfile, icc.as_slice())
        .unwrap();
    image.write_data(logo.as_bytes()).unwrap();

    let exported = export(&path, black(ColorType::Rgba8), OutputColorSpace::Srgb);
    assert_close(
        "grey tiff",
        &stripe_colors(&exported),
        &expected(&logo, &icc, OutputColorSpace::Srgb),
    );
}

#[test]
fn a_logo_without_a_usable_profile_stays_as_it_was() {
    let dir = TempDir::new().unwrap();
    let logo = stripes();
    let gray = DynamicImage::ImageLumaA8(logo.to_luma_alpha8());
    let gray_profile = ColorProfile::new_gray_with_gamma(1.8).encode().unwrap();
    let srgb = OutputColorSpace::Srgb.icc_profile();
    let adobe = OutputColorSpace::AdobeRgb.icc_profile();
    let cases: [(&DynamicImage, Option<&[u8]>); 6] = [
        (&logo, None),
        (&logo, Some(srgb)),
        (&logo, Some(b"not a profile")),
        (&logo, Some(&gray_profile)),
        (&gray, None),
        (&gray, Some(adobe)),
    ];
    for (i, (logo, icc)) in cases.into_iter().enumerate() {
        let path = png(dir.path(), &format!("{i}.png"), logo, icc);
        for space in SPACES {
            let mut before = black(ColorType::Rgba8).to_rgba8();
            let top = in_color_space(logo.clone(), space).to_rgba8();
            imageops::overlay(&mut before, &top, 0, 0);
            let exported = export(&path, black(ColorType::Rgba8), space);
            assert_eq!(exported.as_bytes(), before.as_raw(), "case {i}, {space:?}");
        }
        let preview = load_watermark(&source(&path)).unwrap().preview();
        assert_eq!(preview, logo.to_rgba8(), "case {i}");
    }

    let photo = DynamicImage::ImageRgb8(logo.to_rgb8());
    for (name, format) in [
        ("logo.jpg", ImageFormat::Jpeg),
        ("logo.webp", ImageFormat::WebP),
        ("logo.tif", ImageFormat::Tiff),
        ("logo.bmp", ImageFormat::Bmp),
    ] {
        let path = dir.path().join(name);
        photo.save_with_format(&path, format).unwrap();
        let decoded = image::open(&path).unwrap().to_rgba8();
        let exported = export(&path, black(ColorType::Rgba8), OutputColorSpace::Srgb);
        assert_eq!(exported.as_bytes(), decoded.as_raw(), "{name}");
    }
}
