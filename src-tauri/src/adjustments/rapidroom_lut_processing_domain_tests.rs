
use super::*;
fn cube(headers: &str) -> String {
    format!("{headers}\nLUT_3D_SIZE 2\n0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n")
}
#[test]
fn cube_domains_default_and_parse_asymmetric_bounds() {
    let unit = parse_cube(Cursor::new(cube(""))).unwrap();
    assert_eq!(unit.domain_min, [0.0; 3]);
    assert_eq!(unit.domain_max, [1.0; 3]);
    let lut = parse_cube(Cursor::new(cube(
        "DOMAIN_MIN -1 0 2\nDOMAIN_MAX 1 4 6 # domain comment",
    )))
    .unwrap();
    assert_eq!(lut.domain_min, [-1.0, 0.0, 2.0]);
    assert_eq!(lut.domain_max, [1.0, 4.0, 6.0]);
    assert_eq!(unit.data, lut.data, "Do not normalize LUT output samples");
    let max_only = parse_cube(Cursor::new(cube("DOMAIN_MAX 2 3 4"))).unwrap();
    assert_eq!(max_only.domain_min, [0.0; 3]);
    assert_eq!(max_only.domain_max, [2.0, 3.0, 4.0]);
    let min_only = parse_cube(Cursor::new(cube("DOMAIN_MIN -1 -2 -3"))).unwrap();
    assert_eq!(min_only.domain_max, [1.0; 3]);
}
#[test]
fn rejects_invalid_or_ambiguous_domain_headers() {
    for headers in [
        "DOMAIN_MIN 0 0",
        "DOMAIN_MAX 1 1 1 2",
        "DOMAIN_MIN nan 0 0",
        "DOMAIN_MAX inf 1 1",
        "DOMAIN_MIN 1 0 0",
        "DOMAIN_MIN 2 0 0",
        "DOMAIN_MAX 0 1 1",
        "DOMAIN_MAX -1 1 1",
        "DOMAIN_MIN 0 0 0\nDOMAIN_MIN 0 0 0",
        "DOMAIN_MAX 1 1 1\nDOMAIN_MAX 2 2 2",
        "DOMAIN_MIN -3.4e38 0 0\nDOMAIN_MAX 3.4e38 1 1",
        "DOMAIN_MAX 1e-40 1 1",
    ] {
        assert!(parse_cube(Cursor::new(cube(headers))).is_err(), "{headers}");
    }
    assert!(parse_cube(Cursor::new("LUT_3D_SIZE 0")).is_err());
    assert!(parse_cube(Cursor::new("LUT_3D_SIZE 4294967295")).is_err());
}
#[test]
fn cube_keyword_after_size_and_unsupported_or_non_finite_files() {
    let rows = "0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n";
    // DaVinci Resolve writes the input range after LUT_3D_SIZE.
    let resolve = format!("LUT_3D_SIZE 2\nLUT_3D_INPUT_RANGE -0.5 1.5\n{rows}");
    let lut = parse_cube(Cursor::new(resolve)).unwrap();
    assert_eq!(lut.domain_min, [-0.5; 3]);
    assert_eq!(lut.domain_max, [1.5; 3]);
    assert_eq!(lut.data.len(), 24);
    // A 1D shaper before the 3D table must be refused, not silently dropped.
    let shaper = format!("LUT_1D_SIZE 2\n0 0 0\n1 1 1\nLUT_3D_SIZE 2\n{rows}");
    let error = parse_cube(Cursor::new(shaper)).unwrap_err().to_string();
    assert!(error.contains("not supported"), "{error}");
    // Non-finite samples never reach the 3D texture.
    for bad in ["nan 0 0", "0 inf 0", "0 0 -inf"] {
        let text =
            format!("LUT_3D_SIZE 2\n{bad}\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n");
        assert!(parse_cube(Cursor::new(text)).is_err(), "{bad}");
    }
    for headers in [
        "LUT_3D_INPUT_RANGE 0",
        "LUT_3D_INPUT_RANGE nan 1",
        "LUT_3D_INPUT_RANGE 1 0",
        "LUT_3D_INPUT_RANGE 0 1\nLUT_3D_INPUT_RANGE 0 1",
        "DOMAIN_MIN 0 0 0\nLUT_3D_INPUT_RANGE 0 1",
    ] {
        assert!(parse_cube(Cursor::new(cube(headers))).is_err(), "{headers}");
    }
}
#[test]
fn ocio_baked_lustre_identity_preserves_asymmetric_colors() {
    // OpenColorIO 2.6.0 Baker, raw-to-raw, lustre format, cube size 5.
    let fixture = include_str!("testdata/ocio-lustre-identity.3dl");
    let lut = parse_3dl(Cursor::new(fixture)).unwrap();
    assert_eq!(lut.size, 5);
    for rgb in [[1.0, 0.0, 0.25], [0.125, 0.8, 0.6], [0.25, 0.5, 1.0]] {
        for (actual, expected) in lut.sample_tetrahedral(rgb).into_iter().zip(rgb) {
            assert!((actual - expected).abs() <= 0.5 / 4095.0 + f32::EPSILON);
        }
    }
}

#[test]
fn headerless_3dl_scale_follows_ocio_rules() {
    let rows = |hi: &str| {
        let mut out = String::new();
        for r in 0..2 {
            for g in 0..2 {
                for b in 0..2 {
                    let v = |c: i32| if c == 1 { hi } else { "0" };
                    out.push_str(&format!("{} {} {}\n", v(r), v(g), v(b)));
                }
            }
        }
        out
    };
    let eight_bit = parse_3dl(Cursor::new(rows("255"))).unwrap();
    assert!(eight_bit.data.iter().all(|v| *v == 0.0 || *v == 1.0));
    assert_eq!(eight_bit.data.iter().cloned().fold(0.0, f32::max), 1.0);
    let float = parse_3dl(Cursor::new(rows("1.2"))).unwrap();
    assert_eq!(float.data.iter().cloned().fold(0.0, f32::max), 1.2);
    let ten_bit = parse_3dl(Cursor::new(rows("1023"))).unwrap();
    assert_eq!(ten_bit.data.iter().cloned().fold(0.0, f32::max), 1.0);
}

#[test]
fn hald_and_3dl_keep_unit_domains() {
    let hald = parse_hald(DynamicImage::new_rgb8(8, 8)).unwrap();
    assert_eq!(hald.domain_min, [0.0; 3]);
    assert_eq!(hald.domain_max, [1.0; 3]);
    let lut = parse_3dl(Cursor::new(
        "0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1",
    ))
    .unwrap();
    assert_eq!(lut.domain_min, [0.0; 3]);
    assert_eq!(lut.domain_max, [1.0; 3]);
}
