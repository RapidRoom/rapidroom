use super::*;
use crate::ai::denoising::DenoiseJob;
use crate::ai::lama::run_lama_inpainting;
use crate::ai::processing::{generate_image_embeddings, run_depth_anything_model, run_sam_decoder};
use crate::ai::tiling::run_ai_denoise;
use image::{DynamicImage, GenericImageView, GrayImage, ImageBuffer, Luma, Rgb};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::PathBuf;

fn checksum(path: &std::path::Path) -> String {
    let mut file = std::fs::File::open(path).unwrap();
    let mut digest = Sha256::new();
    let mut chunk = [0; 65536];
    loop {
        let count = file.read(&mut chunk).unwrap();
        if count == 0 {
            break;
        }
        digest.update(&chunk[..count]);
    }
    hex::encode(digest.finalize())
}

#[test]
#[ignore = "Local original-checkpoint AI feature compatibility; set RAPIDROOM_AI_COMPAT_MODELS/OUT and ORT_DYLIB_PATH, under flock"]
fn real_other_ai_features_on_selected_runtime() {
    let root = PathBuf::from(std::env::var("RAPIDROOM_AI_COMPAT_MODELS").unwrap());
    let out = PathBuf::from(std::env::var("RAPIDROOM_AI_COMPAT_OUT").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let raw_session = |file: &str, hash: &str| {
        let path = root.join(file);
        assert_eq!(
            checksum(&path),
            hash,
            "original checkpoint required: {file}"
        );
        session_builder()
            .unwrap()
            .with_intra_threads(4)
            .unwrap()
            .with_execution_providers([ort::ep::CPU::default().build().error_on_failure()])
            .unwrap()
            .commit_from_file(path)
            .unwrap()
    };
    let session = |file: &str, hash: &str| Mutex::new(ModelSession::from(raw_session(file, hash)));
    let image = DynamicImage::ImageRgb8(ImageBuffer::from_fn(320, 240, |x, y| {
        let checker = if (x / 16 + y / 16) % 2 == 0 { 25 } else { 0 };
        if (110..210).contains(&x) && (80..200).contains(&y) {
            Rgb([190, 45 + checker, 40])
        } else if y < 100 {
            Rgb([60, 100, 160 + checker])
        } else {
            Rgb([60 + checker, 95 + checker, 50])
        }
    }));
    image.save(out.join("input.png")).unwrap();
    let mut rows = Vec::new();
    {
        let started = std::time::Instant::now();
        let encoder = Mutex::new(raw_session(ENCODER_FILENAME, ENCODER_SHA256));
        let embeddings = generate_image_embeddings(&image, &encoder).unwrap();
        assert!(embeddings.embeddings.iter().all(|v| v.is_finite()));
        drop(encoder);
        let decoder = Mutex::new(raw_session(DECODER_FILENAME, DECODER_SHA256));
        let mask = run_sam_decoder(
            &decoder,
            &embeddings,
            (150., 120.),
            (150., 120.),
            Some(&image),
        )
        .unwrap();
        assert_eq!(mask.dimensions(), image.dimensions());
        mask.save(out.join("sam.png")).unwrap();
        rows.push(serde_json::json!({"feature":"SAM encoder/point decoder","seconds":started.elapsed().as_secs_f64(),"shape":mask.dimensions()}));
    }
    // Upstream replaced the sky and U2NetP subject models with EfficientSAM3/BiRefNet.
    {
        let (name, file, hash, run) = (
            "depth",
            DEPTH_FILENAME,
            DEPTH_SHA256,
            run_depth_anything_model::<u8>,
        );
        let started = std::time::Instant::now();
        let model = session(file, hash);
        let mask = run(&image, &model).unwrap();
        // Depth returns its unpadded inference-size map; the command rescales it.
        let expected = if name == "depth" {
            (518, 389)
        } else {
            image.dimensions()
        };
        assert_eq!(mask.dimensions(), expected);
        mask.save(out.join(format!("{name}.png"))).unwrap();
        rows.push(serde_json::json!({"feature":name,"seconds":started.elapsed().as_secs_f64(),"shape":mask.dimensions()}));
    }
    {
        let started = std::time::Instant::now();
        let mut model = ModelSession::from(raw_session(LAMA_FILENAME, LAMA_SHA256));
        let mask = GrayImage::from_fn(320, 240, |x, y| {
            Luma([if (140..170).contains(&x) && (110..140).contains(&y) {
                255
            } else {
                0
            }])
        });
        let (filled, x0, y0) = run_lama_inpainting(&image, &mask, &mut model).unwrap();
        assert!(x0 + filled.width() <= image.width() && y0 + filled.height() <= image.height());
        filled.save(out.join("remove.png")).unwrap();
        rows.push(serde_json::json!({"feature":"LaMa remove","seconds":started.elapsed().as_secs_f64(),"shape":filled.dimensions()}));
    }
    {
        let started = std::time::Instant::now();
        let path = root.join(DENOISE_FILENAME);
        assert_eq!(checksum(&path), DENOISE_SHA256);
        let model = Mutex::new(nind_test_session(&path));
        let result =
            run_ai_denoise(&image.to_rgb32f(), 0.5, &model, &DenoiseJob::testing()).unwrap();
        assert_eq!(result.dimensions(), image.dimensions());
        assert!(result.to_rgb32f().as_raw().iter().all(|v| v.is_finite()));
        result.to_rgb8().save(out.join("legacy-nind.png")).unwrap();
        rows.push(serde_json::json!({"feature":"legacy NIND","seconds":started.elapsed().as_secs_f64(),"shape":result.dimensions()}));
    }
    {
        let started = std::time::Instant::now();
        let model = session(CLIP_MODEL_FILENAME, CLIP_MODEL_SHA256);
        let tokenizer =
            tokenizers::Tokenizer::from_file(root.join(CLIP_TOKENIZER_FILENAME)).unwrap();
        let (tags, embedding) = crate::library::tagging::generate_tags_and_embedding_with_clip(
            &image,
            &model,
            &tokenizer,
            Some(vec![
                "a red object".into(),
                "a landscape".into(),
                "a cat".into(),
                "a building".into(),
            ]),
            3,
        )
        .unwrap();
        assert!(!tags.is_empty());
        assert_eq!(embedding.len(), 512);
        rows.push(serde_json::json!({"feature":"CLIP tags","seconds":started.elapsed().as_secs_f64(),"tags":tags}));
    }
    let report = serde_json::json!({"runtime":ort::info(),"fixtures":"deterministic RGB only; no camera-quality claim","rows":rows});
    std::fs::write(
        out.join("features.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    println!("{report}");
}
