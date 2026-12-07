// Affected-areas view (Alt held on one control). Drawn instead of the photo for that
// preview only. Kind 0, the default, leaves the photo path untouched.
const INFLUENCE_HSL: u32 = 1u;
const INFLUENCE_TONE: u32 = 2u;
const INFLUENCE_GRADING: u32 = 3u;
const INFLUENCE_TONE_PROBE: f32 = 0.5;
const INFLUENCE_TONE_EV: f32 = 0.35;
const INFLUENCE_TONE_BASE: f32 = 0.7;

fn hsl_band_weight(color: vec3<f32>, index: u32) -> f32 {
    let safe_color = max(color, vec3<f32>(0.0));
    if (distance(safe_color.r, safe_color.g) < 0.001 && distance(safe_color.g, safe_color.b) < 0.001) {
        return 0.0;
    }
    let hsv = working_to_hsv(safe_color);
    let band = min(index / 3u, 7u);
    var total = 0.0;
    var own = 0.0;
    for (var i = 0u; i < 8u; i = i + 1u) {
        let weight = get_raw_hsl_influence(hsv.x, HSL_RANGES[i].center, HSL_RANGES[i].width);
        total += weight;
        if (i == band) {
            own = weight;
        }
    }
    let gate = select(smoothstep(0.05, 0.20, hsv.y), smoothstep(0.0, 1.0, hsv.y), index % 3u == 2u);
    return own / max(total, 1.0e-6) * gate;
}

fn grading_zone_weight(color: vec3<f32>, index: u32, blending: f32, balance: f32) -> f32 {
    let scene_lightness = signed_cbrt(get_luma(max(color, vec3<f32>(0.0))));
    let lightness = 0.5 * (display_lightness(scene_lightness - CG_SLOPE_STEP) + display_lightness(scene_lightness + CG_SLOPE_STEP));
    let regions = color_grade_regions(lightness, CG_FEATHER_MIN + CG_FEATHER_RANGE * blending, balance);
    let zone = min(index, 2u);
    if (zone == 0u) { return regions.x; }
    if (zone == 1u) { return regions.y; }
    return regions.z;
}

fn tone_probe_weight(base: vec3<f32>, lower: vec3<f32>, upper: vec3<f32>) -> f32 {
    let at = log2(max(get_luma(max(base, vec3<f32>(0.0))), TONE_FLOOR));
    let down = abs(log2(max(get_luma(max(lower, vec3<f32>(0.0))), TONE_FLOOR)) - at);
    let up = abs(log2(max(get_luma(max(upper, vec3<f32>(0.0))), TONE_FLOOR)) - at);
    return 1.0 - exp(-0.5 * (down + up) / INFLUENCE_TONE_EV);
}
