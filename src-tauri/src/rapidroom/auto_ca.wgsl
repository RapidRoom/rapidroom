// Mirrors corner_extension in adjustments/auto_ca.rs. k.w is the fit's reach.
fn auto_ca_corner_extension(k: vec4<f32>, r: f32) -> f32 {
    let corner = min(r, 1.0);
    if (corner <= k.w || k.z == 0.0) {
        return 0.0;
    }
    let slope = 2.0 * k.w * (k.y + 2.0 * k.w * k.w * k.z);
    return clamp(0.75 * slope * (corner - k.w), -0.0004, 0.0004);
}
