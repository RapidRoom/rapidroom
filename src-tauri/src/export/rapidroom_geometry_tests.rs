use super::*;
use crate::export::settings::TiffBitDepth;

fn resize_only_settings(mode: ResizeMode, value: u32) -> ExportSettings {
    ExportSettings {
        instagram: None,
        dpi: None,
        jpeg_quality: 90,
        tiff_bit_depth: TiffBitDepth::Sixteen,
        jxl_bit_depth: Default::default(),
        color_space: OutputColorSpace::Srgb,
        hdr: false,
        hdr_headroom: 1.0,
        resize: Some(ResizeOptions {
            mode,
            value,
            dont_enlarge: false,
        }),
        border: None,
        pad: None,
        keep_metadata: false,
        preserve_timestamps: false,
        strip_gps: false,
        strip_private_metadata: false,
        filename_template: None,
        watermark: None,
        export_masks: false,
        preserve_folders: false,
        destination_type: None,
        subfolder: None,
        on_conflict: None,
        export_original: None,
        output_sharpening: None,
        print_profile: None,
    }
}

#[test]
fn resize_without_border_or_padding_hits_exact_target_dimensions() {
    let cases = [
        (6000, 3376, 1920),
        (6000, 3376, 2048),
        (6000, 3376, 2560),
        (5472, 3648, 2048),
        (7952, 5304, 1080),
        (5000, 4000, 2048),
        (4000, 5000, 2048),
        (6192, 4128, 2048),
    ];

    for (src_w, src_h, long_edge) in cases {
        let settings = resize_only_settings(ResizeMode::LongEdge, long_edge);
        let expected = compute_export_output_size(src_w, src_h, &settings);
        assert_eq!(expected.0.max(expected.1), long_edge);

        let image = DynamicImage::new_luma8(src_w, src_h);
        let (resized, geometry) =
            apply_export_geometry(image, &settings, OutputColorSpace::Srgb).unwrap();
        assert_eq!(
            resized.dimensions(),
            expected,
            "failed for {src_w}x{src_h} -> long edge {long_edge}"
        );
        assert_eq!((geometry.canvas_w, geometry.canvas_h), expected);
        assert_eq!(resized.width().max(resized.height()), long_edge);
    }
}

#[test]
fn zero_resize_value_keeps_a_nonempty_export() {
    let settings = resize_only_settings(ResizeMode::Width, 0);
    let image = DynamicImage::new_luma8(32, 12);
    let (resized, _) = apply_export_geometry(image, &settings, OutputColorSpace::Srgb).unwrap();
    assert_eq!(resized.dimensions(), (1, 1));
    assert_eq!(compute_export_output_size(32, 12, &settings), (1, 1));
}

#[test]
fn resize_without_border_or_padding_hits_requested_edge_across_modes() {
    let mut seed: u64 = 0x5EED_CAFE_1234_5678;
    let mut next_u32 = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as u32
    };

    for _ in 0..40 {
        let src_w = 100 + (next_u32() % 600);
        let src_h = 100 + (next_u32() % 600);
        let target = 50 + (next_u32() % 400);

        for mode in [
            ResizeMode::LongEdge,
            ResizeMode::ShortEdge,
            ResizeMode::Width,
            ResizeMode::Height,
        ] {
            let settings = resize_only_settings(mode.clone(), target);
            let expected = compute_export_output_size(src_w, src_h, &settings);
            let image = DynamicImage::new_luma8(src_w, src_h);
            let (resized, _) =
                apply_export_geometry(image, &settings, OutputColorSpace::Srgb).unwrap();
            assert_eq!(resized.dimensions(), expected);
            match mode {
                ResizeMode::LongEdge => {
                    assert_eq!(resized.width().max(resized.height()), target)
                }
                ResizeMode::ShortEdge => {
                    assert_eq!(resized.width().min(resized.height()), target)
                }
                ResizeMode::Width => assert_eq!(resized.width(), target),
                ResizeMode::Height => assert_eq!(resized.height(), target),
            }
        }
    }
}
