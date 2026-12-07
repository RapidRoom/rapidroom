
use super::*;

#[test]
fn source_id_follows_the_uploaded_picture() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.arw");
    std::fs::write(&path, b"raw").unwrap();
    let path = path.to_string_lossy().to_string();
    let first = DynamicImage::new_rgb8(4, 4);
    let mut patched = first.to_rgb8();
    patched.put_pixel(1, 1, image::Rgb([200, 10, 10]));
    let patched = DynamicImage::ImageRgb8(patched);
    let id = generate_source_id(&path, &first).unwrap();
    assert_eq!(id, generate_source_id(&path, &first.clone()).unwrap());
    // A first replace has been applied: same file, same mtime, different picture.
    assert_ne!(id, generate_source_id(&path, &patched).unwrap());
}
