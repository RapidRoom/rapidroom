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
