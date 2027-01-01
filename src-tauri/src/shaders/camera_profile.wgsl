// Rendering through a camera profile (#1142). The table is made by adjustments/dcp/render.rs.
fn camera_profiled() -> bool {
    return has_feature(F_CAMERA_PROFILE) && adjustments.global.camera_profile.x > 0.0;
}

fn camera_profile_texel(at: vec3<i32>) -> vec3<f32> {
    return textureLoad(camera_profile_texture, at, 0).rgb;
}

// Scene-linear working colour to display-encoded working colour, tetrahedral like the LUTs.
fn sample_camera_profile(scene: vec3<f32>) -> vec3<f32> {
    let last = f32(textureDimensions(camera_profile_texture).x) - 1.0;
    let position = log(1.0 + max(scene, vec3<f32>(0.0)) / PROFILE_TABLE_KNEE) / PROFILE_TABLE_RANGE;
    let scaled = clamp(position, vec3<f32>(0.0), vec3<f32>(1.0)) * last;
    let base = min(floor(scaled), vec3<f32>(last - 1.0));
    let f = scaled - base;

    let high = max(f.x, max(f.y, f.z));
    let low = min(f.x, min(f.y, f.z));
    let middle = max(min(f.x, f.y), min(max(f.x, f.y), f.z));
    // The first step goes along the axis with the largest fraction, the last along the smallest.
    var first = vec3<i32>(0, 0, 1);
    if (f.x >= f.y && f.x >= f.z) {
        first = vec3<i32>(1, 0, 0);
    } else if (f.y >= f.z) {
        first = vec3<i32>(0, 1, 0);
    }
    var before_last = vec3<i32>(0, 1, 1);
    if (f.z <= f.x && f.z <= f.y) {
        before_last = vec3<i32>(1, 1, 0);
    } else if (f.y <= f.x) {
        before_last = vec3<i32>(1, 0, 1);
    }

    let corner = vec3<i32>(base);
    return camera_profile_texel(corner) * (1.0 - high)
        + camera_profile_texel(corner + first) * (high - middle)
        + camera_profile_texel(corner + before_last) * (middle - low)
        + camera_profile_texel(corner + vec3<i32>(1)) * low;
}

fn camera_profile_transform(scene: vec3<f32>) -> vec3<f32> {
    let neutral = unmatched_transform(scene);
    var shown = sample_camera_profile(scene);
    if (adjustments.global.hdr_headroom > 1.0) {
        shown = scale_display(shown, hdr_gain(neutral));
    }
    return mix(neutral, shown, adjustments.global.camera_profile.y);
}
