struct Transform {
    rect: vec4<f32>,
    clip: vec4<f32>,
    window: vec2<f32>,
    image_size: vec2<f32>,
    texture_size: vec2<f32>,
    pixelated: f32,
    hdr_white: f32,
    bg_primary: vec4<f32>,
    bg_secondary: vec4<f32>,
    original_size: vec2<f32>,
    split_origin: vec2<f32>,
    split_normal: vec2<f32>,
    split_offset: vec2<f32>,
    lut: vec4<f32>,
    frame_curve: vec4<f32>,
    frame_to_srgb: mat3x3<f32>,
    linear_max: f32,
    checker: f32,
    peak: vec4<f32>,
    peak_color: vec4<f32>,
    peak_map: vec4<f32>,
    peak_u: vec4<f32>,
    peak_v: vec4<f32>,
    clipping: vec4<f32>,
};

@group(0) @binding(0) var<uniform> transform: Transform;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var original_tex: texture_2d<f32>;
@group(0) @binding(4) var color_lut: texture_3d<f32>;
@group(0) @binding(5) var focus_map: texture_2d<f32>;

struct VertexOutput {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) id: u32) -> VertexOutput {
    let uvs = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 1.0)
    );
    let pos = uvs[id];

    let uv_x = transform.clip.x + pos.x * transform.clip.z;
    let uv_y = transform.clip.y + pos.y * transform.clip.w;

    let half_pixel_x = 0.5;
    let half_pixel_y = 0.5;
    let outset_x = (pos.x * 2.0 - 1.0) * half_pixel_x;
    let outset_y = (pos.y * 2.0 - 1.0) * half_pixel_y;

    let screen_x = uv_x + outset_x;
    let screen_y = uv_y + outset_y;

    let ndc_x = (screen_x / transform.window.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_y / transform.window.y) * 2.0;

    var out: VertexOutput;
    out.pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);

    out.uv = vec2<f32>(
        (uv_x - transform.rect.x) / transform.rect.z,
        (uv_y - transform.rect.y) / transform.rect.w
    );

    return out;
}

fn average_footprint(layer: texture_2d<f32>, center: vec2<f32>, footprint: vec2<f32>, image_size: vec2<f32>, texture_size: vec2<f32>) -> vec4<f32> {
    let low = max(center - footprint * 0.5, vec2<f32>(0.0));
    let high = min(center + footprint * 0.5, image_size);
    let first = floor(low);

    var sum = vec4<f32>(0.0);
    for (var y = first.y; y < high.y; y += 2.0) {
        for (var x = first.x; x < high.x; x += 2.0) {
            let texel = vec2<f32>(x, y);
            let near = min(texel + 1.0, high) - max(texel, low);
            let far = max(min(texel + 2.0, high) - texel - 1.0, vec2<f32>(0.0));
            let weight = near + far;
            let position = (texel + 0.5 + far / weight) / texture_size;
            sum += textureSampleLevel(layer, samp, position, 0.0) * weight.x * weight.y;
        }
    }
    return sum / ((high.x - low.x) * (high.y - low.y));
}

fn sample_layer(layer: texture_2d<f32>, uv: vec2<f32>, image_size: vec2<f32>, texture_size: vec2<f32>) -> vec4<f32> {
    let adjusted_uv = uv * (image_size / texture_size);
    let half_texel = vec2<f32>(0.5, 0.5) / texture_size;

    let min_uv = half_texel;
    let max_uv = (image_size / texture_size) - half_texel;

    if (transform.pixelated > 0.5) {
        let texel_coords = floor(adjusted_uv * texture_size);
        let nearest_uv = (texel_coords + vec2<f32>(0.5, 0.5)) / texture_size;

        let clamped_nearest = clamp(nearest_uv, min_uv, max_uv);
        return textureSampleLevel(layer, samp, clamped_nearest, 0.0);
    }

    let footprint = image_size / transform.rect.zw;
    if (max(footprint.x, footprint.y) > 1.0) {
        return average_footprint(layer, uv * image_size, max(footprint, vec2<f32>(1.0)), image_size, texture_size);
    }

    let clamped_uv = clamp(adjusted_uv, min_uv, max_uv);
    return textureSampleLevel(layer, samp, clamped_uv, 0.0);
}

fn frame_to_linear(encoded: vec3<f32>) -> vec3<f32> {
    let curve = transform.frame_curve;
    let value = max(encoded, vec3<f32>(0.0));
    let toe = value / max(curve.z, 0.000001);
    let power = pow((value + curve.y) / (1.0 + curve.y), vec3<f32>(1.0 / curve.x));
    return select(power, toe, value <= vec3<f32>(curve.w * curve.z));
}

fn present(color: vec4<f32>) -> vec4<f32> {
    if (transform.hdr_white > 0.0) {
        let linear = transform.frame_to_srgb * frame_to_linear(color.rgb) * transform.hdr_white;
        return vec4<f32>(min(linear, vec3<f32>(transform.linear_max)), color.a);
    }
    if (transform.lut.x > 0.0) {
        let shaped = pow(frame_to_linear(min(color.rgb, vec3<f32>(1.0))), vec3<f32>(transform.lut.z));
        let position = shaped * transform.lut.x + transform.lut.y;
        return vec4<f32>(textureSampleLevel(color_lut, samp, position, 0.0).rgb, color.a);
    }
    return color;
}

fn over_checker(color: vec4<f32>, position: vec2<f32>) -> vec4<f32> {
    if (transform.checker <= 0.0) {
        return color;
    }
    let base = transform.bg_secondary.rgb;
    let lift = select(-1.0, 1.0, dot(base, SRGB_LUMA_COEFF) < 0.5);
    let cell = vec2<i32>(floor((position - transform.rect.xy) / transform.checker));
    let shade = select(0.035, 0.07, ((cell.x + cell.y) & 1) == 1);
    let tile = clamp(base + lift * shade, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(color.rgb + tile * (1.0 - color.a), 1.0);
}

fn peak_luma(rgb: vec3<f32>) -> f32 {
    return dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn peak_box(corner: vec2<f32>) -> f32 {
    let size = transform.image_size;
    let tex_size = transform.texture_size;
    let uv = clamp(corner / tex_size, vec2<f32>(0.5) / tex_size, (size - vec2<f32>(0.5)) / tex_size);
    return peak_luma(textureSampleLevel(tex, samp, uv, 0.0).rgb);
}

fn peak_box4(corner: vec2<f32>) -> f32 {
    return 0.25 * (peak_box(corner + vec2<f32>(-1.0, -1.0)) + peak_box(corner + vec2<f32>(1.0, -1.0))
        + peak_box(corner + vec2<f32>(-1.0, 1.0)) + peak_box(corner + vec2<f32>(1.0, 1.0)));
}

fn peak_turn(here: f32, right: f32, left: f32, below: f32, above: f32) -> f32 {
    let turn = abs(right + left - 2.0 * here) + abs(below + above - 2.0 * here);
    let lean = 0.5 * (abs(right - left) + abs(below - above));
    return min(turn, lean);
}

fn peak_detail(uv: vec2<f32>) -> f32 {
    let corner = floor(uv * transform.image_size + vec2<f32>(0.5));
    let fine = peak_turn(
        peak_box(corner),
        peak_box(corner + vec2<f32>(2.0, 0.0)),
        peak_box(corner - vec2<f32>(2.0, 0.0)),
        peak_box(corner + vec2<f32>(0.0, 2.0)),
        peak_box(corner - vec2<f32>(0.0, 2.0))
    );
    let coarse = peak_turn(
        peak_box4(corner),
        peak_box4(corner + vec2<f32>(4.0, 0.0)),
        peak_box4(corner - vec2<f32>(4.0, 0.0)),
        peak_box4(corner + vec2<f32>(0.0, 4.0)),
        peak_box4(corner - vec2<f32>(0.0, 4.0))
    );
    return min(fine, 2.0 * coarse);
}

fn map_peak(blur: f32, detail: f32) -> f32 {
    if (blur < 0.0) {
        return 0.0;
    }
    let limit = 0.6 * pow(4.0, clamp(transform.peak.y, 0.0, 1.0));
    let in_focus = 1.0 - smoothstep(limit, limit * 1.5, blur);
    let visible = smoothstep(0.012, 0.03, detail);
    return in_focus * visible;
}

fn map_texel(uv: vec2<f32>) -> vec2<f32> {
    let p = vec3<f32>(uv, 1.0);
    let map_uv = vec2<f32>(dot(transform.peak_u.xyz, p), dot(transform.peak_v.xyz, p));
    return map_uv * vec2<f32>(textureDimensions(focus_map, 0));
}

fn map_blur(texel: vec2<f32>, footprint: f32) -> f32 {
    let base = vec2<f32>(textureDimensions(focus_map, 0));
    if (texel.x < 0.0 || texel.y < 0.0 || texel.x >= base.x || texel.y >= base.y) {
        return -1.0;
    }
    let levels = i32(transform.peak_map.y);
    let level = clamp(i32(ceil(log2(max(footprint, 1.0)))), 0, levels - 1);
    let dims = vec2<i32>(textureDimensions(focus_map, level));
    let at = min(vec2<i32>(floor(texel / exp2(f32(level)))), dims - vec2<i32>(1));
    let code = textureLoad(focus_map, at, level).r * 255.0;
    if (code > 254.5) {
        return -1.0;
    }
    return code / 32.0;
}

fn spots_average(center: vec2<f32>, radius: f32, taps: i32) -> f32 {
    let half_texel = vec2<f32>(0.5);
    var sum = 0.0;
    for (var i = 0; i < taps; i++) {
        let angle = 2.3999632 * f32(i);
        let offset = radius * sqrt((f32(i) + 0.5) / f32(taps)) * vec2<f32>(cos(angle), sin(angle));
        let at = clamp(center + offset, half_texel, transform.image_size - half_texel);
        sum += peak_luma(textureSampleLevel(tex, samp, at / transform.texture_size, 0.0).rgb);
    }
    return sum / f32(taps);
}

// "Visualize Spots": white where the photo differs from its surroundings by more than the limit.
// The radii follow the photo's size, as in src/utils/rapidroom/spotsView.ts.
fn spots_shade(uv: vec2<f32>, limit: f32) -> f32 {
    let long_edge = max(transform.image_size.x, transform.image_size.y);
    let footprint = transform.image_size / transform.rect.zw;
    let small = max(max(long_edge * 0.0008, 0.75), 0.5 * max(footprint.x, footprint.y));
    let center = uv * transform.image_size;
    let around = spots_average(center, long_edge * 0.006, 40);
    let step = abs(spots_average(center, small, 12) - around) / (0.3 + 0.7 * around);
    return smoothstep(0.75, 1.25, step / limit);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let map_at = map_texel(in.uv);
    let footprint = max(length(dpdx(map_at)), length(dpdy(map_at)));

    let is_original = dot(in.pos.xy - transform.split_origin, transform.split_normal) < 0.0;
    let uv = select(in.uv, in.uv + transform.split_offset / transform.rect.zw, is_original);

    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return present(transform.bg_secondary);
    }

    if (is_original) {
        return present(sample_layer(original_tex, uv, transform.original_size, transform.original_size));
    }
    let sampled = sample_layer(tex, uv, transform.image_size, transform.texture_size);
    if (transform.clipping.x > 2.5) {
        return present(vec4<f32>(vec3<f32>(spots_shade(uv, transform.clipping.w)), 1.0));
    }
    if (transform.clipping.x > 0.5) {
        let straight = sampled.rgb / max(sampled.a, 0.000001);
        var thresholded: vec3<f32>;
        if (transform.clipping.x < 1.5) {
            thresholded = select(vec3<f32>(0.0), vec3<f32>(1.0), straight >= vec3<f32>(transform.clipping.y));
        } else {
            thresholded = select(vec3<f32>(0.0), vec3<f32>(1.0), straight > vec3<f32>(transform.clipping.z));
        }
        return present(over_checker(vec4<f32>(thresholded * sampled.a, sampled.a), in.pos.xy));
    }
    let colour = over_checker(sampled, in.pos.xy);
    if (transform.peak.x <= 0.0 || transform.peak_map.x <= 0.5) {
        return present(colour);
    }
    let strength = map_peak(map_blur(map_at, footprint), peak_detail(uv));
    let marked = mix(colour.rgb, transform.peak_color.rgb, strength * transform.peak.x);
    return present(vec4<f32>(marked, colour.a));
}
