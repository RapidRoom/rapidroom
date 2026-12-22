use super::*;

#[test]
fn extraction_reflects_repeatedly_on_tiny_images() {
    let input = Rgb32FImage::from_fn(3, 2, |x, y| Rgb([x as f32, y as f32, 0.0]));
    let tile = extract_tile_reflect(&input, -32, -32, 504);
    assert!(tile.iter().all(|p| p.is_finite()));
    for y in 0..504 {
        for x in 0..504 {
            assert_eq!(
                tile[[0, 0, y, x]],
                crate::ai::denoise_quality::reflect_index(x as i64 - 32, 3) as f32
            );
            assert_eq!(
                tile[[0, 1, y, x]],
                crate::ai::denoise_quality::reflect_index(y as i64 - 32, 2) as f32
            );
        }
    }
}

#[test]
#[ignore = "Local real NIND checkpoint integration; set RAPIDROOM_NIND_MODEL and RAPIDROOM_NIND_OUTPUT, under flock"]
fn real_nind_irregular_image_smoke() {
    let model = std::env::var("RAPIDROOM_NIND_MODEL").unwrap();
    let session = crate::ai::models::session_builder()
        .unwrap()
        .with_intra_threads(4)
        .unwrap()
        .commit_from_file(model)
        .unwrap();
    let session = Mutex::new(session.into());
    let input = Rgb32FImage::from_fn(513, 257, |x, y| {
        let spot = if (x as i32 - 448).pow(2) + (y as i32 - 192).pow(2) < 5 {
            0.05
        } else {
            0.0
        };
        Rgb([
            0.03 + x as f32 / 5130.0 + spot,
            0.04 + y as f32 / 2570.0 + spot,
            0.08 + spot,
        ])
    });
    for intensity in [0.1, 0.5, 0.9] {
        let result = run_ai_denoise(&input, intensity, &session, &DenoiseJob::testing())
            .unwrap()
            .to_rgb32f();
        assert_eq!(result.dimensions(), input.dimensions());
        assert!(result.pixels().all(|p| p.0.iter().all(|v| v.is_finite())));
        let name = format!("nind-{}.tiff", (intensity * 100.0) as u32);
        DynamicImage::ImageRgb16(DynamicImage::ImageRgb32F(result).to_rgb16())
            .save(std::path::Path::new(&std::env::var("RAPIDROOM_NIND_OUTPUT").unwrap()).join(name))
            .unwrap();
    }
}
