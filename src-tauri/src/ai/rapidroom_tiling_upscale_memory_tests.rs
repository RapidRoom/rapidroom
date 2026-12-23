use super::*;

// A deterministic substitute for the neural net. Tile-local variation makes
// the overlaps exercise weighted blending even on a mirrored edge.
fn predict(tile: Array4<f32>) -> Result<Array4<f32>> {
    let edge = tile.dim().2 * 2;
    Ok(Array4::from_shape_fn((1, 3, edge, edge), |(_, c, y, x)| {
        tile[[0, c, y / 2, x / 2]] * 0.875 + ((x + y * 3) % 11) as f32 / 100.0
    }))
}

fn full_frame_reference(input: &Rgb32FImage, params: TileParams) -> Rgb32FImage {
    let width = input.width() as usize;
    let height = input.height() as usize;
    let (out_w, out_h) = (width * 2, height * 2);
    let encoded: Vec<_> = input
        .iter()
        .map(|v| v.clamp(0.0, 1.0).powf(1.0 / GAMMA))
        .collect();
    let valid = (params.cs - 2 * params.margin) * 2;
    let margin = params.margin * 2;
    let weights = tile_blend_weights(TileParams {
        cs: params.cs * 2,
        margin,
        overlap: params.overlap * 2,
        ..params
    });
    let mut sums = vec![[0.0f32; 3]; out_w * out_h];
    let mut weights_sum = vec![0.0f32; out_w * out_h];
    for y0 in tile_origins(height, params) {
        for x0 in tile_origins(width, params) {
            let crop = Array4::from_shape_fn((1, 3, params.cs, params.cs), |(_, c, y, x)| {
                let x = mirror_coord(x0 + x as i32, width as i32) as usize;
                let y = mirror_coord(y0 + y as i32, height as i32) as usize;
                encoded[(y * width + x) * 3 + c]
            });
            let tile = predict(crop).unwrap();
            let (start_x, start_y) = (x0 * 2 + margin as i32, y0 * 2 + margin as i32);
            for ty in 0..valid.min(out_h - start_y as usize) {
                for tx in 0..valid.min(out_w - start_x as usize) {
                    let i = (start_y as usize + ty) * out_w + start_x as usize + tx;
                    let weight = weights[ty] * weights[tx];
                    for c in 0..3 {
                        sums[i][c] +=
                            tile[[0, c, margin + ty, margin + tx]].clamp(0.0, 1.0) * weight;
                    }
                    weights_sum[i] += weight;
                }
            }
        }
    }
    let values = sums
        .into_iter()
        .zip(weights_sum)
        .flat_map(|(sum, weight)| {
            let inverse = if weight > 0.0 { 1.0 / weight } else { 0.0 };
            sum.map(|v| (v * inverse).clamp(0.0, 1.0))
        })
        .collect();
    Rgb32FImage::from_raw(out_w as u32, out_h as u32, values).unwrap()
}

#[test]
fn upscale_rolling_weights_and_tile_gamma_match_full_frame_bits() {
    let params = TileParams {
        cs: 12,
        margin: 2,
        overlap: 3,
        ..UPSCALE_TILE
    };
    for (w, h) in [(1, 1), (4, 17), (19, 3), (18, 23), (13, 18)] {
        let input = Rgb32FImage::from_fn(w, h, |x, y| {
            Rgb([
                x as f32 / 13.0,
                y as f32 / 16.0,
                (x as f32 - y as f32) / 29.0,
            ])
        });
        let expected = full_frame_reference(&input, params);
        let actual = run_tiled(&input, params, 2, &|_| true, predict).unwrap();
        assert_eq!(actual.dimensions(), expected.dimensions());
        for (i, (&actual, &expected)) in actual.iter().zip(expected.iter()).enumerate() {
            assert_eq!(actual.to_bits(), expected.to_bits(), "{w}x{h} sample {i}");
        }
    }
}
