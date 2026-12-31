struct Params {
    grid: Grid,
    color: vec4<f32>,
    pick: vec4<f32>,
    blend: vec4<f32>,
    finish: vec4<f32>,
    samples: array<vec4<f32>, 5>,
}

@group(0) @binding(7) var<uniform> params: Params;

const LUMINANCE: u32 = 1u;
const SAMPLE_REFERENCE: u32 = 2u;
const ERODE: u32 = 1u;
const FIRST: u32 = 4u;
const STATIC: u32 = 8u;
const RANGE_V2: u32 = 16u;

fn srgb8(working: vec3<f32>) -> vec3<f32> {
    let linear = srgb_to_linear(max(working, vec3<f32>(0.0)));
    let srgb = linear_to_srgb(fit_gamut(WORKING_TO_SRGB * linear, 0.0, vec3<f32>(0.0)));
    return floor(clamp(srgb, vec3<f32>(0.0), vec3<f32>(1.0)) * 255.0 + 0.5);
}

fn luma8(c: vec3<f32>) -> f32 {
    return 0.299 * c.r + 0.587 * c.g + 0.114 * c.b;
}

fn reference_color() -> vec3<f32> {
    if ((params.grid.flags & SAMPLE_REFERENCE) != 0u) {
        return srgb8(textureLoad(t0, vec2<u32>(params.pick.xy), 0).rgb);
    }
    return params.color.rgb;
}

fn axis() -> vec2<i32> {
    return select(vec2<i32>(1, 0), vec2<i32>(0, 1), params.grid.channel == 1u);
}

fn kernel_weight(index: u32) -> f32 {
    let group = data[index / 4u];
    switch index % 4u {
        case 0u: { return group.x; }
        case 1u: { return group.y; }
        case 2u: { return group.z; }
        default: { return group.w; }
    }
}

fn step_value(p: vec2<u32>) -> f32 {
    if ((params.grid.flags & STATIC) != 0u) {
        return floor(textureLoad(layers, p, i32(params.blend.w), 0).r * 255.0 + 0.5);
    }
    return textureLoad(t1, p, 0).r;
}

fn combined(p: vec2<u32>) -> f32 {
    var value = step_value(p);
    if (params.blend.x > 0.5) {
        value = 255.0 - value;
    }
    value = floor(value * params.blend.y);
    var previous = 0.0;
    if ((params.grid.flags & FIRST) == 0u) {
        previous = textureLoad(t0, p, 0).r;
    }
    switch u32(params.blend.z) {
        case 1u: { return max(previous - value, 0.0); }
        case 2u: { return min(previous, value); }
        default: { return max(previous, value); }
    }
}

// Version 2 ranges: the classification of masks/rapidroom_range.rs.
fn srgb_linear_mean(at: vec2<i32>, reach: i32) -> vec3<f32> {
    let last = vec2<i32>(params.grid.dst) - 1;
    var sum = vec3<f32>(0.0);
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            let q = clamp(at + vec2<i32>(x, y), vec2<i32>(0), last);
            sum = sum + srgb8(textureLoad(t0, q, 0).rgb);
        }
    }
    let side = f32(2 * reach + 1);
    return srgb_to_linear(sum / (side * side * 255.0));
}

fn srgb_oklab(c: vec3<f32>) -> vec3<f32> {
    let lms = pow(vec3<f32>(
        dot(c, vec3<f32>(0.4122215, 0.5363325, 0.051446)),
        dot(c, vec3<f32>(0.2119035, 0.6806995, 0.107397)),
        dot(c, vec3<f32>(0.0883025, 0.2817188, 0.6299787))
    ), vec3<f32>(1.0 / 3.0));
    return vec3<f32>(
        dot(lms, vec3<f32>(0.2104543, 0.7936178, -0.004072)),
        dot(lms, vec3<f32>(1.9779985, -2.4285922, 0.4505937)),
        dot(lms, vec3<f32>(0.025904, 0.7827718, -0.8086758))
    );
}

fn range_color_distance(a: vec3<f32>, b: vec3<f32>) -> f32 {
    let chroma = vec2<f32>(length(a.yz), length(b.yz));
    let saturation = chroma / max(vec2<f32>(a.x, b.x), vec2<f32>(0.15));
    var angle = 0.0;
    if (min(chroma.x, chroma.y) > 1.0e-6) {
        angle = atan2(a.y * b.z - a.z * b.y, dot(a.yz, b.yz));
    }
    return length(vec3<f32>(
        (b.x - a.x) / 0.35,
        log((saturation.y + 0.04) / (saturation.x + 0.04)) / 0.788,
        angle / 0.454 * smoothstep(0.02, 0.08, saturation.x) * smoothstep(0.0, 0.06, saturation.y)
    ));
}

fn range_v2(p: vec2<i32>) -> f32 {
    let linear = srgb_linear_mean(p, 1);
    if ((params.grid.flags & LUMINANCE) != 0u) {
        let y = dot(linear, vec3<f32>(0.2126, 0.7152, 0.0722));
        let light = select(1.16 * pow(min(y, 1.0), 1.0 / 3.0) - 0.16, y * 9.032963, y <= 0.008856452);
        let limits = params.color;
        let enter = select(smoothstep(min(limits.x, limits.y - 0.005), limits.y, light), 1.0, limits.y <= 0.0);
        let leave = select(1.0 - smoothstep(limits.z, max(limits.w, limits.z + 0.005), light), 1.0, limits.z >= 1.0);
        return enter * leave;
    }
    let lab = srgb_oklab(linear);
    var nearest = 1.0e9;
    for (var i = 0u; i < min(u32(params.pick.z), 5u); i++) {
        let picked = params.samples[i];
        var color = picked.xyz;
        if (picked.w > 0.5) {
            color = srgb_oklab(srgb_linear_mean(vec2<i32>(picked.xy), 3));
        }
        nearest = min(nearest, range_color_distance(color, lab));
    }
    let unit = params.color.w / 0.45;
    return 1.0 - smoothstep(0.6 * unit, 1.4 * unit, nearest);
}

@compute @workgroup_size(8, 8, 1)
fn rm_eval(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    if ((params.grid.flags & RANGE_V2) != 0u) {
        let value = floor(range_v2(vec2<i32>(id.xy)) * 255.0 + 0.5);
        textureStore(out_r32, id.xy, vec4<f32>(value, 0.0, 0.0, 0.0));
        return;
    }
    let pixel = srgb8(textureLoad(t0, id.xy, 0).rgb);
    let reference = reference_color();
    let tolerance = params.color.w;
    var value = 0.0;
    if ((params.grid.flags & LUMINANCE) != 0u) {
        let distance = abs(luma8(pixel) - luma8(reference));
        if (distance <= tolerance) {
            value = floor((1.0 - distance / tolerance) * 255.0);
        }
    } else {
        let d = pixel - reference;
        let distance_sq = d.r * d.r + d.g * d.g + d.b * d.b;
        if (distance_sq <= tolerance) {
            value = floor((1.0 - sqrt(distance_sq) / sqrt(tolerance)) * 255.0);
        }
    }
    textureStore(out_r32, id.xy, vec4<f32>(value, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn rm_grow(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let dir = axis();
    let p = vec2<i32>(id.xy);
    let along = dot(p, dir);
    let last = dot(vec2<i32>(params.grid.dst), dir) - 1;
    let radius = i32(params.grid.radius);
    let erode = (params.grid.flags & ERODE) != 0u;
    var value = select(0.0, 255.0, erode);
    for (var i = max(along - radius, 0); i <= min(along + radius, last); i++) {
        let tap = textureLoad(t0, p + dir * (i - along), 0).r;
        value = select(max(value, tap), min(value, tap), erode);
    }
    textureStore(out_r32, id.xy, vec4<f32>(value, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn rm_blur(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let dir = axis();
    let p = vec2<i32>(id.xy);
    let last = vec2<i32>(params.grid.dst) - 1;
    let radius = i32(params.grid.radius);
    var sum = 0.0;
    for (var i = 0; i <= 2 * radius; i++) {
        let q = clamp(p + dir * (i - radius), vec2<i32>(0), last);
        sum = sum + textureLoad(t0, q, 0).r * kernel_weight(u32(i));
    }
    textureStore(out_r32, id.xy, vec4<f32>(clamp(floor(sum), 0.0, 255.0), 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn rm_combine(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    textureStore(out_r32, id.xy, vec4<f32>(combined(id.xy), 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn rm_pack(@builtin(global_invocation_id) id: vec3<u32>) {
    let width = params.grid.dst.x;
    if (id.x * 4u >= width || id.y >= params.grid.dst.y) { return; }
    var word = 0u;
    for (var k = 0u; k < 4u; k++) {
        let x = id.x * 4u + k;
        if (x < width) {
            var value = combined(vec2<u32>(x, id.y));
            if (params.finish.x > 0.5) {
                value = 255.0 - value;
            }
            value = floor(value * params.finish.y);
            word = word | (u32(value) << (8u * k));
        }
    }
    atomicStore(&scratch[id.y * params.grid.src.x + id.x], word);
}

@compute @workgroup_size(8, 8, 1)
fn rm_cutout(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    var cut = textureLoad(t0, id.xy, 0).rg;
    let plain = params.grid.radius;
    let keyed = params.grid.channel;
    for (var layer = 0u; layer < min(textureNumLayers(layers), 32u); layer++) {
        let bit = 1u << layer;
        if (((plain | keyed) & bit) != 0u) {
            let value = textureLoad(layers, id.xy, i32(layer), 0).r;
            cut = max(cut, vec2<f32>(select(0.0, value, (plain & bit) != 0u), select(0.0, value, (keyed & bit) != 0u)));
        }
    }
    textureStore(out_f16, id.xy, vec4<f32>(cut, 0.0, 1.0));
}
