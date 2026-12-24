//! Print phase 1 (#122): opt-in ICC export conversion and an editor soft proof.
//!
//! Both are off unless a profile is chosen. Export converts the final rendered
//! pixels (after geometry, resize, border, watermark and output sharpening) from
//! the render's output colour space to a local RGB profile and embeds that
//! profile's exact bytes. The soft proof is view state only: sRGB → printer/paper
//! profile → sRGB through LittleCMS proofing, applied to the CPU preview frame.

use crate::export::settings::ExportSettings;
use crate::render::color_space::OutputColorSpace;
use image::{DynamicImage, RgbaImage};
use lcms2::{
    CIELab, CIELabExt, CIEXYZ, CIEXYZExt, CIExyY, DisallowCache, Flags, Intent, PixelFormat,
    Profile, ThreadContext, Transform,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::sync::{Arc, Mutex};

const MAX_PROFILE_BYTES: u64 = 16 * 1024 * 1024;
const PIXELS_PER_TASK: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum PrintIntent {
    Perceptual,
    #[default]
    Relative,
}

impl PrintIntent {
    fn lcms(self) -> Intent {
        match self {
            Self::Perceptual => Intent::Perceptual,
            Self::Relative => Intent::RelativeColorimetric,
        }
    }
}

fn default_bpc() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrintProfileOptions {
    pub profile_path: String,
    #[serde(default)]
    pub intent: PrintIntent,
    #[serde(default = "default_bpc")]
    pub black_point_compensation: bool,
    /// Soft proof only: marks colours the profile cannot reproduce. Exports ignore it.
    #[serde(default)]
    pub gamut_warning: bool,
    /// Soft proof only: shows the paper's white instead of the monitor's. Exports ignore it.
    #[serde(default)]
    pub simulate_paper: bool,
}

impl PrintProfileOptions {
    fn flags(&self) -> Flags<DisallowCache> {
        let flags = Flags::NO_CACHE | Flags::COPY_ALPHA;
        if self.black_point_compensation {
            flags | Flags::BLACKPOINT_COMPENSATION
        } else {
            flags
        }
    }
}

/// Reads a bounded, local, regular ICC file. Non-blocking open keeps a FIFO from
/// hanging the caller; the header size and `acsp` signature must match.
fn read_profile(path: &str) -> Result<Vec<u8>, String> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|_| "Cannot open the chosen ICC profile".to_string())?;
    let metadata = file
        .metadata()
        .map_err(|_| "Cannot inspect the ICC profile".to_string())?;
    if !metadata.is_file() || metadata.len() < 128 || metadata.len() > MAX_PROFILE_BYTES {
        return Err("Choose a regular ICC profile file between 128 bytes and 16 MiB".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_PROFILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read the ICC profile".to_string())?;
    if bytes.len() < 128
        || bytes.len() as u64 > MAX_PROFILE_BYTES
        || u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize != bytes.len()
        || &bytes[36..40] != b"acsp"
    {
        return Err("Invalid or incomplete ICC profile".into());
    }
    Ok(bytes)
}

/// Export takes RGB output, display or colour-space profiles; the proof takes
/// RGB or CMYK output (printer/paper) profiles.
fn parse_profile(
    context: &ThreadContext,
    bytes: &[u8],
    proof: bool,
) -> Result<Profile<ThreadContext>, String> {
    if bytes.len() < 128 {
        return Err("Invalid or incomplete ICC profile".into());
    }
    let class = &bytes[12..16];
    let space = &bytes[16..20];
    let valid = if proof {
        class == b"prtr" && (space == b"RGB " || space == b"CMYK")
    } else {
        matches!(class, b"prtr" | b"mntr" | b"spac") && space == b"RGB "
    };
    if !valid {
        return Err(if proof {
            "Soft proof needs an RGB or CMYK printer/paper output profile"
        } else {
            "Export needs an RGB output or display profile; CMYK export is not supported"
        }
        .into());
    }
    Profile::new_icc_context(context, bytes).map_err(|_| "Cannot parse the ICC profile".to_string())
}

fn builtin(
    context: &ThreadContext,
    space: OutputColorSpace,
) -> Result<Profile<ThreadContext>, String> {
    Profile::new_icc_context(context, space.icc_profile())
        .map_err(|_| "Cannot open the built-in output colour profile".to_string())
}

fn transform_parallel<P: bytemuck::Pod + Send + Sync>(
    transform: &Transform<P, P, ThreadContext, DisallowCache>,
    pixels: &mut [P],
) {
    pixels
        .par_chunks_mut(PIXELS_PER_TASK)
        .for_each(|chunk| transform.transform_in_place(chunk));
}

/// Converts `image`, encoded in `source`, to the chosen profile. Alpha and the
/// channel layout are kept; samples are 16-bit. Returns the profile bytes to embed.
pub(crate) fn convert_export(
    image: &DynamicImage,
    source: OutputColorSpace,
    options: &PrintProfileOptions,
) -> Result<(DynamicImage, Vec<u8>), String> {
    let bytes = read_profile(&options.profile_path)?;
    let context = ThreadContext::new();
    let input = builtin(&context, source)?;
    let output = parse_profile(&context, &bytes, false)?;
    let error = |_| "ICC profile cannot be used for this export transform".to_string();
    let converted = if image.color().has_alpha() {
        let transform = Transform::<[u16; 4], [u16; 4], _, _>::new_flags_context(
            &context,
            &input,
            PixelFormat::RGBA_16,
            &output,
            PixelFormat::RGBA_16,
            options.intent.lcms(),
            options.flags(),
        )
        .map_err(error)?;
        let mut rgba = image.to_rgba16();
        transform_parallel(&transform, bytemuck::cast_slice_mut(rgba.as_mut()));
        DynamicImage::ImageRgba16(rgba)
    } else {
        let transform = Transform::<[u16; 3], [u16; 3], _, _>::new_flags_context(
            &context,
            &input,
            PixelFormat::RGB_16,
            &output,
            PixelFormat::RGB_16,
            options.intent.lcms(),
            options.flags(),
        )
        .map_err(error)?;
        let mut rgb = image.to_rgb16();
        transform_parallel(&transform, bytemuck::cast_slice_mut(rgb.as_mut()));
        DynamicImage::ImageRgb16(rgb)
    };
    Ok((converted, bytes))
}

/// Refuses settings the conversion cannot honour, and an unreadable or
/// ineligible profile, before anything is rendered or written.
pub(crate) fn validate_export(settings: &ExportSettings, format: &str) -> Result<(), String> {
    check_settings(settings, format)?;
    if let Some(options) = &settings.print_profile {
        let bytes = read_profile(&options.profile_path)?;
        parse_profile(&ThreadContext::new(), &bytes, false)?;
    }
    Ok(())
}

fn check_settings(settings: &ExportSettings, format: &str) -> Result<(), String> {
    if settings.print_profile.is_none() {
        return Ok(());
    }
    if !matches!(
        format.to_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "tif" | "tiff"
    ) {
        return Err("Chosen ICC export profiles are supported only for JPEG, PNG and TIFF".into());
    }
    if settings.hdr_output(format).is_some() {
        return Err("Chosen ICC export profiles cannot be combined with HDR output".into());
    }
    if settings.export_original.is_some() {
        return Err("Chosen ICC export profiles apply to rendered exports, not originals".into());
    }
    Ok(())
}

/// Export hook: `None` keeps the normal path untouched.
pub(crate) fn convert_for_export(
    image: &DynamicImage,
    format: &str,
    settings: &ExportSettings,
) -> Result<Option<(DynamicImage, Vec<u8>)>, String> {
    let Some(options) = &settings.print_profile else {
        return Ok(None);
    };
    check_settings(settings, format)?;
    convert_export(image, settings.color_space_for(format), options).map(Some)
}

type ProofTransform = Transform<[u8; 4], [u8; 4], ThreadContext, DisallowCache>;

struct Proof {
    transform: ProofTransform,
    gamut: Option<GamutTable>,
}

const GAMUT_GRID: usize = 33;
/// ΔE2000 between the colour a print should have and the one it gets. The tables of
/// real profiles are up to about 1.5 off on colours they can print.
const GAMUT_TOLERANCE: f32 = 2.0;
const GAMUT_COLOUR: [u8; 3] = [255, 0, 255];

/// How far the print of each sRGB colour misses, as a grid over sRGB. The check
/// always uses the colorimetric tables: perceptual ones move every colour on purpose.
/// Both colours are compared as seen on the paper. With black point compensation the
/// photo's tones are first fitted between paper white and ink black, so a paper's
/// lifted black does not count as a miss, unless the user turned that off and
/// shadows really are clipped.
struct GamutTable {
    corners: Vec<f32>,
    /// `Some` where all eight corners of a grid cell agree.
    cells: Vec<Option<bool>>,
}

impl GamutTable {
    fn new(
        context: &ThreadContext,
        srgb: &Profile<ThreadContext>,
        printer: &Profile<ThreadContext>,
        cmyk: bool,
        options: &PrintProfileOptions,
    ) -> Result<Self, lcms2::Error> {
        let d50 = CIExyY {
            x: 0.3457,
            y: 0.3585,
            Y: 1.0,
        };
        let lab_profile = Profile::new_lab4_context(context, &d50)?;
        let compensate =
            options.black_point_compensation || options.intent == PrintIntent::Perceptual;
        let colours: Vec<[f64; 3]> = (0..GAMUT_GRID.pow(3))
            .map(|i| {
                [
                    i / GAMUT_GRID.pow(2),
                    i / GAMUT_GRID % GAMUT_GRID,
                    i % GAMUT_GRID,
                ]
                .map(|step| step as f64 / (GAMUT_GRID - 1) as f64)
            })
            .collect();
        let source = (srgb, PixelFormat::RGB_DBL);
        let target = (&lab_profile, PixelFormat::Lab_DBL);
        let wanted: Vec<[f64; 3]> = colorimetric(context, source, target, false, &colours)?;
        // 16-bit device values clip like the real ones; floating point would not.
        let printed: Vec<[f64; 3]> = if cmyk {
            let paper = (printer, PixelFormat::CMYK_16);
            let ink: Vec<[u16; 4]> = colorimetric(context, source, paper, compensate, &colours)?;
            colorimetric(context, paper, target, false, &ink)?
        } else {
            let paper = (printer, PixelFormat::RGB_16);
            let ink: Vec<[u16; 3]> = colorimetric(context, source, paper, compensate, &colours)?;
            colorimetric(context, paper, target, false, &ink)?
        };
        let lab = |v: &[f64; 3]| CIELab {
            L: v[0],
            a: v[1],
            b: v[2],
        };
        let white = CIEXYZ::d50();
        let ink_black = if compensate {
            let neutral = CIELab {
                L: printed[0][0],
                a: 0.0,
                b: 0.0,
            };
            neutral.to_xyz(white).Y
        } else {
            0.0
        };
        let on_paper = |v: &[f64; 3]| {
            let colour = lab(v).to_xyz(white);
            let fit = |value: f64, white: f64| value * (1.0 - ink_black) + white * ink_black;
            CIEXYZ {
                X: fit(colour.X, white.X),
                Y: fit(colour.Y, white.Y),
                Z: fit(colour.Z, white.Z),
            }
            .to_lab(white)
        };
        let corners: Vec<f32> = wanted
            .iter()
            .zip(&printed)
            .map(|(wanted, printed)| {
                on_paper(wanted).cie2000_delta_e(&lab(printed), 1.0, 1.0, 1.0) as f32
            })
            .collect();
        let plane = GAMUT_GRID.pow(2);
        let cells = (0..corners.len())
            .map(|at| {
                let outside = corners[at] > GAMUT_TOLERANCE;
                [0, plane, GAMUT_GRID, plane + GAMUT_GRID]
                    .iter()
                    .flat_map(|step| [at + step, at + step + 1])
                    .all(|corner| {
                        corners
                            .get(corner)
                            .is_some_and(|error| (*error > GAMUT_TOLERANCE) == outside)
                    })
                    .then_some(outside)
            })
            .collect();
        Ok(Self { corners, cells })
    }

    fn is_outside(&self, pixel: &[u8; 4]) -> bool {
        const STEPS: usize = GAMUT_GRID - 1;
        let step = |value: u8| (usize::from(value) * STEPS / 255).min(STEPS - 1);
        let [r, g, b, _] = *pixel;
        let cell = (step(r) * GAMUT_GRID + step(g)) * GAMUT_GRID + step(b);
        if let Some(outside) = self.cells[cell] {
            return outside;
        }
        let part = |value: u8| f32::from(value) * STEPS as f32 / 255.0 - step(value) as f32;
        let mix = |from: f32, to: f32, amount: f32| from + (to - from) * amount;
        let along_b = |at: usize| mix(self.corners[at], self.corners[at + 1], part(b));
        let along_g = |at: usize| mix(along_b(at), along_b(at + GAMUT_GRID), part(g));
        mix(along_g(cell), along_g(cell + GAMUT_GRID.pow(2)), part(r)) > GAMUT_TOLERANCE
    }
}

fn colorimetric<I: bytemuck::Pod, O: bytemuck::Pod>(
    context: &ThreadContext,
    from: (&Profile<ThreadContext>, PixelFormat),
    to: (&Profile<ThreadContext>, PixelFormat),
    black_point_compensation: bool,
    source: &[I],
) -> Result<Vec<O>, lcms2::Error> {
    let mut flags = Flags::NO_CACHE | Flags::default();
    if black_point_compensation {
        flags = flags | Flags::BLACKPOINT_COMPENSATION;
    }
    let intent = Intent::RelativeColorimetric;
    let transform =
        Transform::new_flags_context(context, from.0, from.1, to.0, to.1, intent, flags)?;
    let mut target = vec![O::zeroed(); source.len()];
    transform.transform_pixels(source, &mut target);
    Ok(target)
}

/// Keyed by the profile's content as well as its path: a file replaced in place
/// builds a new transform. Reading and hashing a profile (at most 16 MiB, usually
/// under 1 MiB) costs far less than building the transform.
type ProofKey = (blake3::Hash, PrintProfileOptions);

static PROOF_CACHE: Mutex<Option<(ProofKey, Arc<Proof>)>> = Mutex::new(None);

fn proof_for(options: &PrintProfileOptions) -> Result<Arc<Proof>, String> {
    let bytes = read_profile(&options.profile_path)?;
    let key = (blake3::hash(&bytes), options.clone());
    if let Some((cached, proof)) = PROOF_CACHE.lock().unwrap().as_ref()
        && *cached == key
    {
        return Ok(Arc::clone(proof));
    }
    let context = ThreadContext::new();
    let srgb = builtin(&context, OutputColorSpace::Srgb)?;
    let printer = parse_profile(&context, &bytes, true)?;
    let error = |_| "ICC profile cannot be used for soft proofing".to_string();
    let transform = Transform::new_proofing_context(
        &context,
        &srgb,
        PixelFormat::RGBA_8,
        &srgb,
        PixelFormat::RGBA_8,
        &printer,
        options.intent.lcms(),
        if options.simulate_paper {
            Intent::AbsoluteColorimetric
        } else {
            Intent::RelativeColorimetric
        },
        options.flags() | Flags::SOFT_PROOFING,
    )
    .map_err(error)?;
    let cmyk = &bytes[16..20] == b"CMYK";
    let gamut = options
        .gamut_warning
        .then(|| GamutTable::new(&context, &srgb, &printer, cmyk, options))
        .transpose()
        .map_err(error)?;
    let proof = Arc::new(Proof { transform, gamut });
    *PROOF_CACHE.lock().unwrap() = Some((key, Arc::clone(&proof)));
    Ok(proof)
}

/// Soft-proofs an sRGB preview frame in place. The display is assumed to be sRGB.
/// With the gamut warning on, returns how many pixels it marked.
pub(crate) fn soft_proof(
    image: &mut RgbaImage,
    options: &PrintProfileOptions,
) -> Result<usize, String> {
    let proof = proof_for(options)?;
    let pixels: &mut [[u8; 4]] = bytemuck::cast_slice_mut(image.as_mut());
    let Some(gamut) = &proof.gamut else {
        transform_parallel(&proof.transform, pixels);
        return Ok(0);
    };
    Ok(pixels
        .par_chunks_mut(PIXELS_PER_TASK)
        .map(|chunk| {
            let outside: Vec<bool> = chunk.iter().map(|pixel| gamut.is_outside(pixel)).collect();
            proof.transform.transform_in_place(chunk);
            let marked = chunk
                .iter_mut()
                .zip(outside)
                .filter(|(_, outside)| *outside);
            marked
                .map(|(pixel, _)| pixel[..3].copy_from_slice(&GAMUT_COLOUR))
                .count()
        })
        .sum())
}

/// Preview hook: `None` returns the frame untouched.
pub(crate) fn soft_proof_image(
    image: DynamicImage,
    options: Option<&PrintProfileOptions>,
) -> Result<DynamicImage, String> {
    let Some(options) = options else {
        return Ok(image);
    };
    let mut rgba = match image {
        DynamicImage::ImageRgba8(rgba) => rgba,
        other => other.to_rgba8(),
    };
    soft_proof(&mut rgba, options)?;
    Ok(DynamicImage::ImageRgba8(rgba))
}

#[tauri::command]
pub async fn validate_print_profile(
    options: PrintProfileOptions,
    proof: bool,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        if proof {
            soft_proof(&mut RgbaImage::new(1, 1), &options).map(|_| ())
        } else {
            let pixel = DynamicImage::new_rgb16(1, 1);
            convert_export(&pixel, OutputColorSpace::Srgb, &options).map(|_| ())
        }
    })
    .await
    .map_err(|_| "ICC validation task failed".to_string())?
}

/// `--icc-profile <path>`, `--icc-intent relative|perceptual`, `--no-icc-bpc`.
pub(crate) struct CliProfile {
    path: Option<String>,
    intent: PrintIntent,
    bpc: bool,
    options_given: bool,
}

impl Default for CliProfile {
    fn default() -> Self {
        Self {
            path: None,
            intent: PrintIntent::Relative,
            bpc: true,
            options_given: false,
        }
    }
}

impl CliProfile {
    /// Consumes an ICC flag and its value. `Ok(false)` means `flag` is not one.
    pub(crate) fn parse<'a>(
        &mut self,
        flag: &str,
        args: &mut impl Iterator<Item = &'a String>,
    ) -> Result<bool, String> {
        match flag {
            "--icc-profile" => {
                let path = args
                    .next()
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                    .ok_or("Missing local profile path for --icc-profile")?;
                self.path = Some(path.clone());
            }
            "--icc-intent" => {
                self.options_given = true;
                self.intent = match args.next().map(String::as_str) {
                    Some("relative") => PrintIntent::Relative,
                    Some("perceptual") => PrintIntent::Perceptual,
                    _ => return Err("--icc-intent expects relative or perceptual".into()),
                };
            }
            "--no-icc-bpc" => {
                self.options_given = true;
                self.bpc = false;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(crate) fn finish(self) -> Result<Option<PrintProfileOptions>, String> {
        if self.options_given && self.path.is_none() {
            return Err("ICC intent/BPC options require --icc-profile".into());
        }
        Ok(self.path.map(|profile_path| PrintProfileOptions {
            profile_path,
            intent: self.intent,
            black_point_compensation: self.bpc,
            gamut_warning: false,
            simulate_paper: false,
        }))
    }
}

#[cfg(test)]
#[path = "print_proof_paper_tests.rs"]
mod paper_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};
    use lcms2::{CIExyY, CIExyYTRIPLE, ProfileClassSignature, ToneCurve};
    use std::io::Write;

    /// The proof cache is process-wide; tests that assert hits and misses take turns.
    pub(crate) static CACHE_TESTS: Mutex<()> = Mutex::new(());

    fn xy(x: f64, y: f64) -> CIExyY {
        CIExyY { x, y, Y: 1.0 }
    }

    /// A gamma-1.8 RGB output-class profile, written to a temporary file.
    pub(crate) fn fixture() -> (tempfile::NamedTempFile, Vec<u8>) {
        let gamma = ToneCurve::new(1.8);
        let primaries = CIExyYTRIPLE {
            Red: xy(0.64, 0.33),
            Green: xy(0.30, 0.60),
            Blue: xy(0.15, 0.06),
        };
        let mut profile =
            Profile::new_rgb(&xy(0.3127, 0.3290), &primaries, &[&gamma, &gamma, &gamma]).unwrap();
        profile.set_device_class(ProfileClassSignature::OutputClass);
        let bytes = profile.icc().unwrap();
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&bytes).unwrap();
        (file, bytes)
    }

    pub(crate) fn options(file: &tempfile::NamedTempFile) -> PrintProfileOptions {
        PrintProfileOptions {
            profile_path: file.path().to_string_lossy().into(),
            intent: PrintIntent::Relative,
            black_point_compensation: true,
            gamut_warning: false,
            simulate_paper: false,
        }
    }

    /// A pure gamma change between two profiles with sRGB primaries is analytic:
    /// mid grey must land where 1.8 and the sRGB curve agree in linear light.
    #[test]
    fn export_conversion_matches_the_analytic_gamma_change_and_keeps_alpha_and_bytes() {
        let (file, bytes) = fixture();
        let grey = 32768u16;
        let image = DynamicImage::ImageRgba16(ImageBuffer::from_pixel(
            3,
            2,
            Rgba([grey, grey, grey, 12345]),
        ));
        let (converted, embedded) =
            convert_export(&image, OutputColorSpace::Srgb, &options(&file)).unwrap();
        assert_eq!(embedded, bytes);
        let srgb = f64::from(grey) / 65535.0;
        let linear = ((srgb + 0.055) / 1.055).powf(2.4);
        let expected = linear.powf(1.0 / 1.8) * 65535.0;
        for pixel in converted.to_rgba16().pixels() {
            assert_eq!(pixel[3], 12345);
            for channel in &pixel.0[..3] {
                assert!(
                    (f64::from(*channel) - expected).abs() < 160.0,
                    "{channel} vs {expected}"
                );
            }
        }
        let rgb = DynamicImage::ImageRgb16(ImageBuffer::from_pixel(2, 2, image::Rgb([grey; 3])));
        let (converted, _) = convert_export(&rgb, OutputColorSpace::Srgb, &options(&file)).unwrap();
        assert!(matches!(converted, DynamicImage::ImageRgb16(_)));
    }

    #[test]
    fn every_output_colour_space_is_a_valid_conversion_source() {
        let (file, _) = fixture();
        let image = DynamicImage::new_rgb16(2, 2);
        for space in [
            OutputColorSpace::Srgb,
            OutputColorSpace::DisplayP3,
            OutputColorSpace::AdobeRgb,
            OutputColorSpace::ProPhotoRgb,
            OutputColorSpace::Rec2020,
        ] {
            convert_export(&image, space, &options(&file)).unwrap();
        }
    }

    #[test]
    fn malformed_oversized_non_file_and_ineligible_profiles_are_rejected() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&[0; 128]).unwrap();
        assert!(read_profile(file.path().to_str().unwrap()).is_err());
        file.as_file().set_len(MAX_PROFILE_BYTES + 1).unwrap();
        assert!(read_profile(file.path().to_str().unwrap()).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(read_profile(dir.path().to_str().unwrap()).is_err());
        assert!(read_profile("/does-not-exist/profile.icc").is_err());
        let context = ThreadContext::new();
        let mut link = Profile::new_srgb();
        link.set_device_class(ProfileClassSignature::LinkClass);
        assert!(parse_profile(&context, &link.icc().unwrap(), false).is_err());
        // A display profile may be an export target but is not a printer to proof.
        let display = Profile::new_srgb().icc().unwrap();
        assert!(parse_profile(&context, &display, false).is_ok());
        assert!(parse_profile(&context, &display, true).is_err());
    }

    #[test]
    fn soft_proof_changes_colours_keeps_alpha_and_reuses_the_cached_transform() {
        let _turn = CACHE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (file, _) = fixture();
        let options = options(&file);
        let source = RgbaImage::from_fn(16, 4, |x, y| {
            Rgba([(x * 16) as u8, (y * 60) as u8, 200, 77])
        });
        let mut proofed = source.clone();
        soft_proof(&mut proofed, &options).unwrap();
        assert!(proofed.pixels().all(|p| p[3] == 77));
        let first = proof_for(&options).unwrap();
        assert!(Arc::ptr_eq(&first, &proof_for(&options).unwrap()));
        let mut perceptual = options.clone();
        perceptual.intent = PrintIntent::Perceptual;
        assert!(!Arc::ptr_eq(&first, &proof_for(&perceptual).unwrap()));
        let mut no_bpc = options.clone();
        no_bpc.black_point_compensation = false;
        assert!(!Arc::ptr_eq(&first, &proof_for(&no_bpc).unwrap()));
        // An RGB output profile with sRGB primaries and in-gamut colours round-trips
        // closely; the proof must not invent a large shift.
        for (a, b) in source.pixels().zip(proofed.pixels()) {
            for c in 0..3 {
                assert!(a[c].abs_diff(b[c]) <= 2, "{a:?} → {b:?}");
            }
        }
    }

    /// A profile replaced at the same path (same length, mtime restored) must not
    /// keep proofing through the old transform.
    #[test]
    fn soft_proof_cache_follows_profile_content_not_path() {
        let _turn = CACHE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (file, original) = fixture();
        let options = options(&file);
        let modified = file.as_file().metadata().unwrap().modified().unwrap();
        let first = proof_for(&options).unwrap();
        let mut replaced = original.clone();
        // Change a byte in the profile description tag area, keeping length.
        let at = replaced.len() - 1;
        replaced[at] ^= 0x01;
        std::fs::write(file.path(), &replaced).unwrap();
        file.as_file().set_modified(modified).unwrap();
        assert_eq!(
            std::fs::metadata(file.path()).unwrap().len(),
            original.len() as u64
        );
        let second = proof_for(&options).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        std::fs::write(file.path(), &original).unwrap();
        assert!(!Arc::ptr_eq(&second, &proof_for(&options).unwrap()));
    }

    #[test]
    fn export_guard_refuses_unsupported_formats_hdr_and_originals() {
        let (file, _) = fixture();
        let mut settings: ExportSettings = serde_json::from_value(serde_json::json!({
            "jpegQuality":90, "keepMetadata":false, "stripGps":true,
            "resize":null, "filenameTemplate":null, "watermark":null,
        }))
        .unwrap();
        assert!(validate_export(&settings, "webp").is_ok());
        settings.print_profile = Some(options(&file));
        for format in ["jpg", "JPEG", "png", "tif", "tiff"] {
            assert!(validate_export(&settings, format).is_ok(), "{format}");
        }
        for format in ["webp", "jxl", "avif"] {
            assert!(validate_export(&settings, format).is_err(), "{format}");
        }
        settings.hdr = true;
        assert!(validate_export(&settings, "jpg").is_err());
        settings.hdr = false;
        settings.export_original = Some(crate::export::settings::OriginalExportOptions {
            crop: true,
            keep_exposure: false,
        });
        assert!(validate_export(&settings, "jpg").is_err());
        settings.print_profile = None;
        assert!(validate_export(&settings, "jpg").is_ok());
        // An ineligible profile is refused up front, not after the render.
        settings.export_original = None;
        let mut link = Profile::new_srgb();
        link.set_device_class(ProfileClassSignature::LinkClass);
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&link.icc().unwrap()).unwrap();
        settings.print_profile = Some(options(&file));
        assert!(validate_export(&settings, "jpg").is_err());
        settings.print_profile = Some(PrintProfileOptions {
            profile_path: "/does-not-exist/paper.icc".into(),
            ..options(&file)
        });
        assert!(validate_export(&settings, "jpg").is_err());
    }

    fn export_settings(dpi: Option<u16>, keep_metadata: bool) -> ExportSettings {
        serde_json::from_value(serde_json::json!({
            "jpegQuality":100, "keepMetadata":keep_metadata, "stripGps":true,
            "resize":null, "filenameTemplate":null, "watermark":null, "dpi":dpi,
        }))
        .unwrap()
    }

    fn photo() -> DynamicImage {
        DynamicImage::ImageRgb16(ImageBuffer::from_fn(7, 3, |x, y| {
            image::Rgb([
                (x * 9231) as u16,
                (y * 28713) as u16,
                ((x + y) * 7271) as u16,
            ])
        }))
    }

    /// The real encoder converts once and embeds the same bytes it converted to,
    /// for every supported format, bit depth and DPI combination.
    #[test]
    fn chosen_profile_export_embeds_the_converting_profile_in_jpeg_png_and_tiff() {
        use crate::export::encode::encode_image_to_bytes;
        use crate::export::settings::TiffBitDepth;
        use image::ImageDecoder;
        let (file, profile) = fixture();
        let image = photo();
        let (expected, _) =
            convert_export(&image, OutputColorSpace::Srgb, &options(&file)).unwrap();
        assert_ne!(expected.to_rgb16(), image.to_rgb16());
        for dpi in [None, Some(300)] {
            let mut settings = export_settings(dpi, false);
            settings.print_profile = Some(options(&file));
            for depth in [TiffBitDepth::Eight, TiffBitDepth::Sixteen] {
                settings.tiff_bit_depth = depth;
                let bytes = encode_image_to_bytes(&image, "tiff", &settings, None, None).unwrap();
                let mut decoder =
                    tiff::decoder::Decoder::new(std::io::Cursor::new(&bytes)).unwrap();
                assert_eq!(
                    decoder.get_tag_u8_vec(tiff::tags::Tag::IccProfile).unwrap(),
                    profile
                );
                let decoded = image::load_from_memory(&bytes).unwrap();
                match depth {
                    TiffBitDepth::Sixteen => assert_eq!(decoded.to_rgb16(), expected.to_rgb16()),
                    TiffBitDepth::Eight => assert_eq!(decoded.to_rgb8(), expected.to_rgb8()),
                }
            }
            let bytes = encode_image_to_bytes(&image, "png", &settings, None, None).unwrap();
            let mut decoder =
                image::codecs::png::PngDecoder::new(std::io::Cursor::new(&bytes)).unwrap();
            assert_eq!(decoder.icc_profile().unwrap().unwrap(), profile);
            assert_eq!(
                image::load_from_memory(&bytes).unwrap().to_rgb16(),
                expected.to_rgb16()
            );
            let bytes = encode_image_to_bytes(&image, "jpeg", &settings, None, None).unwrap();
            let mut decoder =
                image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(bytes)).unwrap();
            assert_eq!(decoder.icc_profile().unwrap().unwrap(), profile);
            assert!(encode_image_to_bytes(&image, "webp", &settings, None, None).is_err());
        }
    }

    /// With metadata kept, a converted export must not claim sRGB in EXIF.
    #[test]
    fn chosen_profile_export_marks_exif_colour_space_uncalibrated() {
        use little_exif::{exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata};
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jpeg");
        let plain = export_settings(None, false);
        let source_bytes =
            crate::export::encode::encode_image_to_bytes(&photo(), "jpeg", &plain, None, None)
                .unwrap();
        std::fs::write(&source, source_bytes).unwrap();
        let (file, _) = fixture();
        let colour_space = |settings: &ExportSettings, name: &str| {
            let out = dir.path().join(name);
            crate::export::encode::save_image_with_metadata(
                &photo(),
                None,
                &out,
                source.to_str().unwrap(),
                &crate::metadata::export_metadata::ExportXmp::from_metadata(&Default::default()),
                settings,
            )
            .unwrap();
            let metadata =
                Metadata::new_from_vec(&std::fs::read(out).unwrap(), FileExtension::JPEG).unwrap();
            match metadata.get_tag(&ExifTag::ColorSpace(Vec::new())).next() {
                Some(ExifTag::ColorSpace(value)) => value[0],
                other => panic!("no ColorSpace tag: {other:?}"),
            }
        };
        let mut settings = export_settings(None, true);
        assert_eq!(colour_space(&settings, "srgb.jpeg"), 1);
        settings.print_profile = Some(options(&file));
        assert_eq!(colour_space(&settings, "custom.jpeg"), 0xFFFF);
    }

    #[test]
    fn cli_flags_are_opt_in_and_validate_values() {
        let parse = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            let mut cli = CliProfile::default();
            let mut iter = args.iter();
            while let Some(flag) = iter.next() {
                if !cli.parse(flag, &mut iter)? {
                    return Err(format!("not an ICC flag: {flag}"));
                }
            }
            cli.finish()
        };
        assert_eq!(parse(&[]), Ok(None));
        let options = parse(&[
            "--icc-profile",
            "paper.icc",
            "--icc-intent",
            "perceptual",
            "--no-icc-bpc",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(options.profile_path, "paper.icc");
        assert_eq!(options.intent, PrintIntent::Perceptual);
        assert!(!options.black_point_compensation);
        assert!(parse(&["--icc-profile"]).is_err());
        assert!(parse(&["--icc-profile", "--output"]).is_err());
        assert!(parse(&["--icc-intent", "absolute"]).is_err());
        assert!(parse(&["--no-icc-bpc"]).is_err());
    }
}
