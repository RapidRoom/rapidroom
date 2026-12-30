use super::*;

#[test]
fn sigma_20_200_matches_sony_exif_and_loads_measured_lensfun_profile() {
    let db = load_bundled_db();
    let exif = HashMap::from([
        ("Make".into(), "SONY".into()),
        ("Model".into(), "ILCE-7CM2".into()),
        (
            "LensModel".into(),
            "20-200mm F3.5-6.3 DG | Contemporary 025".into(),
        ),
        ("FocalLength".into(), "20 mm".into()),
        ("FNumber".into(), "3.5".into()),
    ]);
    let (maker, model) = lens_identity_from_exif(&db, &exif, &serde_json::Value::Null).unwrap();
    assert_eq!(maker, "Sigma");
    assert!(model.contains("20-200mm"));
    let profile = profile_from_exif(&db, &exif, None).unwrap();
    assert_eq!(
        profile.distortion,
        Some([
            1.0,
            0.0,
            f64::from(-0.0645567_f32),
            0.0,
            f64::from(0.0117469_f32),
            0.0,
            0.0
        ])
    );
    assert!(profile.tca.is_none());
}

#[test]
fn sigma_lensfun_profiles_preserve_the_measured_anchors() {
    let db = load_bundled_db();
    let lens = db
        .lenses
        .iter()
        .find(|lens| {
            lens.get_maker() == "Sigma" && lens.get_full_model_name().contains("TCA not included")
        })
        .unwrap();
    let mut distortion_count = 0;
    let mut vignette_count = 0;
    for calibration in lens.calibrations() {
        match calibration {
            CalibrationElement::Distortion(d) => {
                let profile = lens.profile(
                    &Shot {
                        focal: Some(d.focal),
                        ..Shot::default()
                    },
                    Some(1.0),
                );
                let k1 = f64::from(d.k1.unwrap());
                let k2 = f64::from(d.k2.unwrap());
                if k1 == 0.0 && k2 == 0.0 {
                    assert!(profile.distortion.is_none());
                } else {
                    assert_eq!(profile.distortion, Some([1.0, 0.0, k1, 0.0, k2, 0.0, 0.0]));
                }
                assert!((profile.distortion_scale.powi(2) - 3.25).abs() < 1e-12);
                for step in 0..=100 {
                    let r = f64::from(step) / 100.0 * profile.distortion_scale;
                    assert!(1.0 + 3.0 * k1 * r.powi(2) + 5.0 * k2 * r.powi(4) > 0.0);
                }
                distortion_count += 1;
            }
            CalibrationElement::Vignetting(v) => {
                let profile = lens.profile(
                    &Shot {
                        focal: Some(v.focal),
                        aperture: Some(v.aperture),
                        distance: v.distance,
                        ..Shot::default()
                    },
                    Some(1.0),
                );
                let coefficients = [v.k1.unwrap(), v.k2.unwrap(), v.k3.unwrap()].map(f64::from);
                assert_eq!(profile.vignetting, Some(coefficients));
                vignette_count += 1;
            }
            _ => {}
        }
    }
    assert_eq!((distortion_count, vignette_count), (51, 99));
}

#[test]
fn sigma_tca_donor_terms_and_provenance_are_retained() {
    let donor: LensDatabase = quick_xml::de::from_str(include_str!(
        "../../../rapidroom/lens-profiles/sigma-20-200/source/local-sigma-20-200.xml"
    ))
    .unwrap();
    let terms: Vec<_> = donor.lenses[0]
        .calibrations()
        .filter_map(|calibration| match calibration {
            CalibrationElement::Tca(tca) => Some(tca),
            _ => None,
        })
        .collect();
    assert_eq!(terms.len(), 51);
    assert!(terms.iter().all(|t| t.model == "poly3"));
    assert!(
        terms
            .iter()
            .any(|t| t.br.unwrap_or(0.0) != 0.0 && t.bb.unwrap_or(0.0) != 0.0)
    );
    let attribution = include_str!(
        "../../../rapidroom/lens-profiles/sigma-20-200/source/local-sigma-20-200.README.md"
    );
    assert!(attribution.contains("CC-BY-SA") && attribution.contains("207"));
}

fn warp(planes: usize, center: (f64, f64)) -> Opcode {
    Opcode::WarpRectilinear(WarpRectilinear {
        version: 0x0103_0000,
        flags: 0,
        coeffs: vec![
            rawler::dng::opcodes::WarpRectilinearCoeffs {
                k_r0: 0.98,
                k_r1: 0.03,
                k_r2: -0.01,
                k_r3: 0.002,
                k_t0: 0.0,
                k_t1: 0.0,
            };
            planes
        ],
        c_x: center.0,
        c_y: center.1,
    })
}

fn stored(opcode: Opcode, orientation: Orientation) -> EmbeddedLens {
    let size = Dim2::new(6, 4);
    EmbeddedLens {
        opcodes: vec![opcode],
        stage: size,
        crop: rawler::imgop::Rect::new(rawler::imgop::Point::zero(), size),
        orientation,
        camera: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    }
}

/// The stored centre must land where the same point of the picture lands when it is turned.
#[test]
fn an_off_centre_warp_turns_with_the_picture() {
    let (x, y) = (1u32, 2u32);
    let center = ((x as f64 + 0.5) / 6.0, (y as f64 + 0.5) / 4.0);
    for orientation in [
        Orientation::Normal,
        Orientation::HorizontalFlip,
        Orientation::Rotate180,
        Orientation::VerticalFlip,
        Orientation::Transpose,
        Orientation::Rotate90,
        Orientation::Transverse,
        Orientation::Rotate270,
    ] {
        let mut picture = image::RgbImage::new(6, 4);
        picture.put_pixel(x, y, image::Rgb([255; 3]));
        let turned = crate::render::geometry::apply_orientation(
            image::DynamicImage::ImageRgb8(picture),
            orientation,
        )
        .to_rgb8();
        let (u, v, _) = turned
            .enumerate_pixels()
            .find(|(_, _, pixel)| pixel[0] == 255)
            .unwrap();
        let profile = embedded_profile(&stored(warp(1, center), orientation)).unwrap();
        let [cx, cy] = profile.distortion_center.unwrap();
        assert!(
            (cx - (u as f64 + 0.5) / turned.width() as f64).abs() < 1e-9
                && (cy - (v as f64 + 0.5) / turned.height() as f64).abs() < 1e-9,
            "{orientation:?}: {cx} {cy}, pixel {u} {v}"
        );
    }
}

/// Decoding aligns the colours of three planes around the middle, so the warp stays there too.
#[test]
fn a_three_plane_warp_keeps_the_middle_of_the_picture() {
    let off = embedded_profile(&stored(warp(3, (0.25, 0.5)), Orientation::Normal)).unwrap();
    let middle = embedded_profile(&stored(warp(3, (0.5, 0.5)), Orientation::Normal)).unwrap();
    assert_eq!(off, middle);
    assert_eq!(off.distortion_center, None);
}

#[test]
fn embedded_distortion_joins_a_lensfun_lateral_ca_without_changing_either() {
    use crate::render::geometry::{GeometryParams, WarpModel};
    let own = embedded_profile(&stored(warp(1, (0.4, 0.5)), Orientation::Normal)).unwrap();
    let model = |lens: &LensProfile| {
        WarpModel::new(
            &GeometryParams {
                lens: Some(lens.clone()),
                ..Default::default()
            },
            600,
            400,
        )
    };
    let tca = Some([1.001, 0.999, 0.0, 0.0, 0.0, 0.0]);
    for (tca, scale) in [(None, 0.0), (tca, 1.3)] {
        let found = LensProfile {
            tca,
            distortion_scale: scale,
            vignetting: Some([-0.1, 0.0, 0.0]),
            vignetting_scale: 1.1,
            ..Default::default()
        };
        let joined = with_embedded_distortion(&found, &own).unwrap();
        assert_eq!(joined.tca, found.tca);
        assert_eq!(joined.vignetting, found.vignetting);
        assert_eq!(joined.vignetting_scale, found.vignetting_scale);
        if tca.is_some() {
            assert_eq!(joined.distortion_scale, found.distortion_scale);
        }
        let (own, joined) = (model(&own), model(&joined));
        for (x, y) in [(0.0, 0.0), (600.0, 400.0), (130.0, 350.0), (240.0, 200.0)] {
            let (a, b) = (own.source_point(x, y), joined.source_point(x, y));
            assert!((a.0 - b.0).hypot(a.1 - b.1) < 1e-3, "{a:?} {b:?}");
        }
    }
    let none = LensProfile::default();
    assert!(with_embedded_distortion(&none, &none).is_none());
}

/// Edits from 2.9 and before keep their picture, so only new edits find these lenses.
#[test]
fn only_new_edits_find_a_lens_whose_words_are_in_another_order() {
    let db = load_bundled_db();
    let found = |make: &str, model: &str, lens: &str, edit: serde_json::Value| {
        let exif = HashMap::from([
            ("Make".to_string(), make.to_string()),
            ("Model".to_string(), model.to_string()),
            ("LensModel".to_string(), lens.to_string()),
            ("FocalLength".to_string(), "35 mm".to_string()),
        ]);
        lens_identity_from_exif(&db, &exif, &edit)
    };
    let auto = |version: u64| serde_json::json!({ "lensCorrectionMode": "auto", "cameraLensCorrectionVersion": version });
    for (make, model, lens, range) in [
        ("SONY", "ILCE-6400", "E 17-70mm F2.8 B070", "17-70mm"),
        (
            "NIKON CORPORATION",
            "NIKON D7100",
            "AF-S DX VR Zoom-Nikkor 18-105mm f/3.5-5.6G ED",
            "18-105mm",
        ),
    ] {
        for version in 0..=2 {
            assert_eq!(found(make, model, lens, auto(version)), None, "{lens}");
        }
        let (_, name) = found(make, model, lens, auto(3)).expect(lens);
        assert!(name.contains(range), "{lens}: {name}");
    }
    // A lens that was found before stays the same one.
    let known = |version| {
        found(
            "SONY",
            "ILCE-7CM2",
            "20-200mm F3.5-6.3 DG | Contemporary 025",
            auto(version),
        )
    };
    assert!(known(2).is_some());
    assert_eq!(known(2), known(3));
}
