//! File name templates shared by batch rename, export and import.
//!
//! A template is literal text with `{token}` placeholders. Rename renders in
//! strict mode, where an unknown token is an error; export and import render
//! leniently and keep unknown tokens as written, as they always have.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use chrono::{DateTime, FixedOffset};

use crate::library::tagging::COLOR_TAG_PREFIX;
use crate::metadata::rapidroom_cleared_texts::cleared_texts;
use crate::metadata::sidecar::ImageMetadata;

pub const TOKENS: &[&str] = &[
    "original_filename",
    "original_filename_number",
    "sequence",
    "YYYY",
    "MM",
    "DD",
    "hh",
    "mm",
    "ss",
    "title",
    "author",
    "copyright",
    "comments",
    "rating",
    "stars",
    "camera",
    "lens",
    "iso",
    "focal",
    "folder",
    "label",
    "group",
    "member",
];

const MIN_GROUP_WIDTH: usize = 4;
const MIN_MEMBER_WIDTH: usize = 2;

/// Metadata of one photo, read only when a template asks for it.
pub struct PhotoFacts {
    source_path: std::path::PathBuf,
    sidecar_path: std::path::PathBuf,
    sidecar: OnceLock<ImageMetadata>,
    shown: OnceLock<ImageMetadata>,
    exif: OnceLock<HashMap<String, String>>,
}

impl PhotoFacts {
    pub fn new(source_path: &Path) -> Self {
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(source_path);
        Self::of_sidecar(source_path, &sidecar)
    }

    /// The facts of the photo, or of the virtual copy whose `.rrdata` is `sidecar_path`.
    pub fn of_sidecar(source_path: &Path, sidecar_path: &Path) -> Self {
        PhotoFacts {
            source_path: source_path.to_path_buf(),
            sidecar_path: sidecar_path.to_path_buf(),
            sidecar: OnceLock::new(),
            shown: OnceLock::new(),
            exif: OnceLock::new(),
        }
    }

    #[cfg(test)]
    pub fn with_values(
        source_path: &Path,
        sidecar: ImageMetadata,
        exif: HashMap<String, String>,
    ) -> Self {
        PhotoFacts {
            source_path: source_path.to_path_buf(),
            sidecar_path: crate::metadata::sidecar::get_primary_sidecar_path(source_path),
            shown: OnceLock::from(sidecar.clone()),
            sidecar: OnceLock::from(sidecar),
            exif: OnceLock::from(exif),
        }
    }

    fn sidecar(&self) -> &ImageMetadata {
        self.sidecar
            .get_or_init(|| crate::metadata::sidecar::load_sidecar(&self.sidecar_path))
    }

    /// The values the library shows, some of which may only be in the `.xmp`.
    fn shown(&self) -> &ImageMetadata {
        self.shown.get_or_init(|| {
            crate::metadata::xmp::rapidroom::with_shown_values(
                &self.source_path,
                &self.sidecar_path,
                self.sidecar().clone(),
            )
        })
    }

    /// A title, creator or copyright as the metadata panel shows it: set here or in the `.xmp`,
    /// else from the EXIF. Empty once it was cleared.
    fn shown_text(&self, name: &str, keys: &[&str]) -> String {
        let meta = &self.shown().meta;
        let set = match name {
            "title" => &meta.title,
            "creator" => &meta.creator,
            _ => &meta.copyright,
        };
        let value = if !set.trim().is_empty() {
            Some(set.as_str())
        } else if cleared_texts(meta).iter().any(|known| known == name) {
            None
        } else {
            self.exif_value(keys)
        };
        value.map(sanitize_filename_component).unwrap_or_default()
    }

    pub(crate) fn stack(&self) -> Option<&crate::library::photo_stacks::StackMember> {
        self.sidecar().stack.as_ref()
    }

    pub fn exif(&self) -> &HashMap<String, String> {
        self.exif.get_or_init(|| {
            if let Some(exif) = self.sidecar().exif.clone() {
                return exif;
            }
            crate::metadata::sidecar::load_sidecar_with_exif(&self.sidecar_path, &self.source_path)
                .exif
                .unwrap_or_default()
        })
    }

    pub fn rating(&self) -> u8 {
        crate::metadata::exif_processing::resolve_rating(&self.source_path, self.shown()).min(5)
    }

    pub fn color_label(&self) -> Option<String> {
        self.shown()
            .legacy_tags()
            .as_ref()?
            .iter()
            .find_map(|tag| tag.strip_prefix(COLOR_TAG_PREFIX))
            .map(str::to_string)
    }

    fn exif_value(&self, keys: &[&str]) -> Option<&str> {
        let exif = self.exif();
        keys.iter()
            .find_map(|k| exif.get(*k))
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
    }
}

pub struct NamingContext<'a> {
    pub source_path: &'a Path,
    pub sequence: usize,
    pub total: usize,
    /// The day and time of the name are the ones on this clock: the camera's.
    pub date: DateTime<FixedOffset>,
    /// `(group, member)`, both 1-based. Only batch rename has groups.
    pub group: Option<(usize, usize)>,
    pub group_count: usize,
    /// Size of the largest group, for the width of `{member}`.
    pub member_count: usize,
    pub facts: &'a PhotoFacts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateError {
    UnknownToken(String),
    GroupTokenOutsideRename(String),
    UnclosedBrace,
}

impl std::fmt::Display for TemplateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TemplateError::UnknownToken(token) => write!(f, "Unknown token {{{}}}", token),
            TemplateError::GroupTokenOutsideRename(token) => {
                write!(f, "{{{}}} is only available when renaming", token)
            }
            TemplateError::UnclosedBrace => write!(f, "A {{ has no matching }}"),
        }
    }
}

/// Longest stem we produce, in bytes. File systems cap a name at 255 bytes; this
/// leaves room for an extension and a `_VC01` style suffix.
pub const MAX_STEM_BYTES: usize = 200;

const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

fn is_invalid_name_char(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control()
}

/// Windows treats `CON`, `con.txt` and `CON.backup.jpg` as the device, so only the
/// part before the first dot counts.
pub fn is_reserved_windows_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    RESERVED_WINDOWS_NAMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(base))
}

fn truncate_bytes(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// Turn text into one file or folder name that is safe on Windows, SMB shares and
/// Unix: invalid characters become `replacement`, leading and trailing dots and
/// spaces go, a reserved device name gets a `_` prefix, and the result is at most
/// `max_bytes` bytes. Returns an empty string when nothing usable is left.
pub fn portable_component(name: &str, replacement: char, max_bytes: usize) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            if is_invalid_name_char(c) {
                replacement
            } else {
                c
            }
        })
        .collect();
    let is_edge = |c: char| c == '.' || c.is_whitespace();
    let mut out = replaced.trim_matches(is_edge).to_string();
    if out.is_empty() {
        return out;
    }
    if is_reserved_windows_name(&out) {
        out.insert(0, '_');
    }
    truncate_bytes(&out, max_bytes)
        .trim_end_matches(is_edge)
        .to_string()
}

/// A file name stem (no extension), capped at [`MAX_STEM_BYTES`].
pub fn portable_stem(name: &str, replacement: char) -> String {
    portable_component(name, replacement, MAX_STEM_BYTES)
}

/// A relative folder path typed by a user or built from a date format. Each
/// component is made portable; empty and `.` parts are dropped and `..` is kept
/// as is for the caller to judge.
pub fn portable_relative_dir(path: &str) -> std::path::PathBuf {
    path.split(['/', '\\'])
        .filter_map(|part| match part.trim() {
            "" | "." => None,
            ".." => Some("..".to_string()),
            part => Some(portable_component(part, '_', 255)).filter(|c| !c.is_empty()),
        })
        .collect()
}

/// Make a metadata value safe to use as part of a file name: strip characters
/// that are invalid on Windows/Unix or could escape the target directory,
/// collapse whitespace, trim trailing dots, and cap the length.
pub fn sanitize_filename_component(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| if is_invalid_name_char(c) { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let capped: String = collapsed
        .trim_matches(|c| c == '.' || c == ' ')
        .chars()
        .take(100)
        .collect();
    truncate_bytes(&capped, 200)
        .trim_end_matches(['.', ' '])
        .to_string()
}

/// Every `{token}` in a template that is not a known token.
pub fn unknown_tokens(template: &str) -> Vec<String> {
    let mut unknown = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            break;
        };
        let name = &after[..close];
        if !TOKENS.contains(&name)
            && sequence_width(name).is_none()
            && !unknown.iter().any(|u| u == name)
        {
            unknown.push(name.to_string());
        }
        rest = &after[close + 1..];
    }
    unknown
}

pub fn render_strict(template: &str, ctx: &NamingContext) -> Result<String, TemplateError> {
    render(template, ctx, true)
}

pub fn render_lenient(template: &str, ctx: &NamingContext) -> String {
    render(template, ctx, false).unwrap_or_else(|_| template.to_string())
}

fn render(template: &str, ctx: &NamingContext, strict: bool) -> Result<String, TemplateError> {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            if strict {
                return Err(TemplateError::UnclosedBrace);
            }
            out.push_str(&rest[open..]);
            return Ok(out);
        };
        let name = &after[..close];
        match token_value(name, ctx) {
            Ok(value) => out.push_str(&value),
            Err(e) if strict => return Err(e),
            Err(_) => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn token_value(name: &str, ctx: &NamingContext) -> Result<String, TemplateError> {
    let facts = ctx.facts;
    let text = |keys: &[&str]| {
        facts
            .exif_value(keys)
            .map(sanitize_filename_component)
            .unwrap_or_default()
    };
    if let Some(width) = sequence_width(name) {
        return Ok(pad(ctx.sequence, width));
    }
    let value = match name {
        "original_filename" => ctx
            .source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("image")
            .to_string(),
        "original_filename_number" => {
            let stem = ctx
                .source_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("image");
            let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
            stem[prefix.len()..].to_string()
        }
        "sequence" => pad(ctx.sequence, ctx.total.to_string().len()),
        "YYYY" => ctx.date.format("%Y").to_string(),
        "MM" => ctx.date.format("%m").to_string(),
        "DD" => ctx.date.format("%d").to_string(),
        "hh" => ctx.date.format("%H").to_string(),
        "mm" => ctx.date.format("%M").to_string(),
        "ss" => ctx.date.format("%S").to_string(),
        "title" => facts.shown_text("title", &["ImageDescription", "XPTitle"]),
        "author" => facts.shown_text("creator", &["Artist"]),
        "copyright" => facts.shown_text("copyright", &["Copyright"]),
        "comments" => text(&["UserComment", "XPComment"]),
        "rating" => facts.rating().to_string(),
        "stars" => format!("{}star", facts.rating()),
        "camera" => text(&["Model"]),
        "lens" => text(&["LensModel"]),
        "iso" => facts
            .exif_value(&[
                "PhotographicSensitivity",
                "ISOSpeedRatings",
                "ISOSpeed",
                "ISO",
            ])
            .and_then(leading_number)
            .map(|n| format_number(n.trunc()))
            .unwrap_or_default(),
        "focal" => facts
            .exif_value(&["FocalLength"])
            .and_then(leading_number)
            .map(|n| format!("{}mm", format_number(n)))
            .unwrap_or_default(),
        "folder" => ctx
            .source_path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| sanitize_filename_component(&n.to_string_lossy()))
            .unwrap_or_default(),
        "label" => facts
            .color_label()
            .map(|l| sanitize_filename_component(&l))
            .unwrap_or_default(),
        "group" | "member" => {
            let Some((group, member)) = ctx.group else {
                return Err(TemplateError::GroupTokenOutsideRename(name.to_string()));
            };
            if name == "group" {
                pad(
                    group,
                    MIN_GROUP_WIDTH.max(ctx.group_count.to_string().len()),
                )
            } else {
                pad(
                    member,
                    MIN_MEMBER_WIDTH.max(ctx.member_count.to_string().len()),
                )
            }
        }
        _ => return Err(TemplateError::UnknownToken(name.to_string())),
    };
    Ok(value)
}

/// `{sequence:N}` pads the sequence to at least N digits (one or two digits).
fn sequence_width(name: &str) -> Option<usize> {
    let digits = name.strip_prefix("sequence:")?;
    if !(1..=2).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn pad(value: usize, width: usize) -> String {
    format!("{:0width$}", value, width = width.max(1))
}

fn leading_number(value: &str) -> Option<f64> {
    let start = value.find(|c: char| c.is_ascii_digit())?;
    let number: String = value[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    number.trim_end_matches('.').parse().ok()
}

fn format_number(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 {
        format!("{}", rounded as i64)
    } else {
        format!("{:.1}", rounded)
    }
}

/// Checks a rendered name (without extension) before any file is touched.
pub fn validate_stem(stem: &str) -> Result<(), String> {
    if stem.trim().is_empty() {
        return Err("The new name is empty".to_string());
    }
    if stem == "." || stem == ".." {
        return Err(format!("\"{}\" is not a valid file name", stem));
    }
    if let Some(c) = stem.chars().find(|c| is_invalid_name_char(*c)) {
        return Err(format!(
            "\"{}\" contains {:?}, which is not allowed in file names",
            stem, c
        ));
    }
    if stem.ends_with(' ') || stem.starts_with(' ') {
        return Err(format!("\"{}\" starts or ends with a space", stem));
    }
    if stem.ends_with('.') {
        return Err(format!("\"{}\" ends with a dot", stem));
    }
    if is_reserved_windows_name(stem) {
        return Err(format!("\"{}\" is a reserved name on Windows", stem));
    }
    if stem.len() > MAX_STEM_BYTES {
        return Err(format!(
            "\"{}…\" is too long",
            stem.chars().take(40).collect::<String>()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::path::PathBuf;

    fn facts(rating: u8, tags: &[&str], exif: &[(&str, &str)]) -> PhotoFacts {
        let sidecar = ImageMetadata {
            meta: crate::metadata::sidecar::Meta {
                rating,
                rating_is_explicit: true,
                ..crate::metadata::sidecar::Meta::from_tags(
                    tags.iter().map(|t| t.to_string()).collect(),
                )
            },
            ..ImageMetadata::default()
        };
        let exif = exif
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        PhotoFacts::with_values(Path::new("/trips/Iceland 2025/IMG_0042.ARW"), sidecar, exif)
    }

    fn render_with(
        template: &str,
        facts: &PhotoFacts,
        group: Option<(usize, usize)>,
    ) -> Result<String, TemplateError> {
        let path = PathBuf::from("/trips/Iceland 2025/IMG_0042.ARW");
        let date = chrono::Local
            .with_ymd_and_hms(2025, 10, 9, 14, 5, 33)
            .unwrap()
            .fixed_offset();
        render_strict(
            template,
            &NamingContext {
                source_path: &path,
                sequence: 7,
                total: 120,
                date,
                group,
                group_count: 3,
                member_count: 12,
                facts,
            },
        )
    }

    fn sample() -> PhotoFacts {
        facts(
            3,
            &["user:trip", "color:red"],
            &[
                ("Model", "ILCE-7M4"),
                ("LensModel", "FE 24-70mm F2.8 GM II"),
                ("PhotographicSensitivity", "400"),
                ("FocalLength", "35"),
                ("ImageDescription", "Glacier: lagoon/ice"),
                ("Artist", "Jane Doe"),
                ("Copyright", "© 2025 Jane"),
                ("UserComment", "first light"),
            ],
        )
    }

    #[test]
    fn renders_every_token() {
        let f = sample();
        let cases = [
            ("{original_filename}", "IMG_0042"),
            ("{original_filename_number}", "0042"),
            ("{sequence}", "007"),
            ("{sequence:4}_{sequence:1}", "0007_7"),
            ("{YYYY}{MM}{DD}-{hh}{mm}", "20251009-1405"),
            ("{title}", "Glacier lagoon ice"),
            ("{author}", "Jane Doe"),
            ("{copyright}", "© 2025 Jane"),
            ("{comments}", "first light"),
            ("{rating}", "3"),
            ("{stars}", "3star"),
            ("{camera}", "ILCE-7M4"),
            ("{lens}", "FE 24-70mm F2.8 GM II"),
            ("{iso}", "400"),
            ("{focal}", "35mm"),
            ("{folder}", "Iceland 2025"),
            ("{label}", "red"),
            ("{group}-{member}", "0002-05"),
        ];
        for (template, expected) in cases {
            assert_eq!(
                render_with(template, &f, Some((2, 5))).unwrap(),
                expected,
                "{}",
                template
            );
        }
        let all: String = TOKENS.iter().map(|t| format!("{{{}}}", t)).collect();
        assert!(render_with(&all, &f, Some((1, 1))).is_ok());
    }

    #[test]
    fn missing_metadata_renders_empty_and_unrated_is_zero_stars() {
        let f = facts(0, &[], &[]);
        assert_eq!(
            render_with("a{camera}{lens}{iso}{focal}{label}{title}b", &f, None).unwrap(),
            "ab"
        );
        assert_eq!(
            render_with("{rating}_{stars}", &f, None).unwrap(),
            "0_0star"
        );
    }

    #[test]
    fn texts_set_here_win_over_the_exif_and_cleared_ones_stay_empty() {
        let mut sidecar = ImageMetadata::default();
        sidecar.meta.title = "Set here".into();
        sidecar.meta.cleared = vec!["creator".into()];
        let exif = [
            ("ImageDescription", "From the camera"),
            ("Artist", "Jane Doe"),
            ("Copyright", "Jane 2025"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let f = PhotoFacts::with_values(Path::new("/p/IMG.ARW"), sidecar, exif.into());
        assert_eq!(
            render_with("{title}_{author}_{copyright}", &f, None).unwrap(),
            "Set here__Jane 2025"
        );
    }

    #[test]
    fn number_formats() {
        let f = facts(
            0,
            &[],
            &[("FocalLength", "24.5 mm"), ("ISOSpeed", "ISO 3200")],
        );
        assert_eq!(
            render_with("{focal}_{iso}", &f, None).unwrap(),
            "24.5mm_3200"
        );
        let f = facts(0, &[], &[("FocalLength", "50.0")]);
        assert_eq!(render_with("{focal}", &f, None).unwrap(), "50mm");
    }

    #[test]
    fn unknown_tokens_are_errors_in_strict_mode_and_literal_otherwise() {
        let f = sample();
        assert_eq!(
            render_with("{sequense}", &f, None),
            Err(TemplateError::UnknownToken("sequense".into()))
        );
        assert_eq!(
            render_with("a{b", &f, None),
            Err(TemplateError::UnclosedBrace)
        );
        assert_eq!(
            render_with("{group}", &f, None),
            Err(TemplateError::GroupTokenOutsideRename("group".into()))
        );
        let path = PathBuf::from("/x/IMG.jpg");
        let ctx = NamingContext {
            source_path: &path,
            sequence: 1,
            total: 1,
            date: chrono::Local::now().fixed_offset(),
            group: None,
            group_count: 0,
            member_count: 0,
            facts: &f,
        };
        assert_eq!(
            render_lenient("{original_filename}_{dcp_title}", &ctx),
            "IMG_{dcp_title}"
        );
        assert_eq!(render_lenient("{original_filename}_{", &ctx), "IMG_{");
        assert_eq!(unknown_tokens("{a}{sequence}{b}{a}"), vec!["a", "b"]);
        assert_eq!(
            unknown_tokens("{sequence:4}{sequence:123}{sequence:}{sequence:+1}"),
            vec!["sequence:123", "sequence:", "sequence:+1"]
        );
    }

    #[test]
    fn metadata_values_cannot_escape_the_folder() {
        let f = facts(
            0,
            &[],
            &[("Model", "../../etc/passwd"), ("Artist", "a\\b:c*d?\u{0}e")],
        );
        let name = render_with("{camera}_{author}", &f, None).unwrap();
        assert!(validate_stem(&name).is_ok(), "{}", name);
        assert_eq!(name, "etc passwd_a b c d e");
    }

    #[test]
    fn validates_rendered_names() {
        assert!(validate_stem("trip_001").is_ok());
        assert!(validate_stem("").is_err());
        assert!(validate_stem("  ").is_err());
        assert!(validate_stem("..").is_err());
        assert!(validate_stem("a/b").is_err());
        assert!(validate_stem("a:b").is_err());
        assert!(validate_stem("trailing ").is_err());
        assert!(validate_stem("con").is_err());
        assert!(validate_stem(&"x".repeat(201)).is_err());
    }

    #[test]
    fn reserved_device_names_are_caught_with_any_extension_and_case() {
        for name in [
            "CON",
            "con",
            "Prn",
            "AUX",
            "nul",
            "COM1",
            "com9",
            "LPT1",
            "lpt9",
            "CON.txt",
            "nul.tar.gz",
            "Com3.backup",
            "LPT\u{b2}",
            "con .txt",
        ] {
            assert!(is_reserved_windows_name(name), "{}", name);
            assert!(validate_stem(name).is_err(), "{}", name);
        }
        for name in [
            "COM0",
            "COM10",
            "CONSOLE",
            "console.txt",
            "LPT",
            "my.con",
            "aux1",
        ] {
            assert!(!is_reserved_windows_name(name), "{}", name);
            assert!(validate_stem(name).is_ok(), "{}", name);
        }
    }

    #[test]
    fn portable_names_fix_what_windows_and_smb_reject() {
        assert_eq!(portable_stem("CON", '_'), "_CON");
        assert_eq!(portable_stem("aux.edited", '_'), "_aux.edited");
        assert_eq!(portable_stem("photo.. ", '_'), "photo");
        assert_eq!(portable_stem(" .photo. ", '_'), "photo");
        assert_eq!(
            portable_stem("a<b>:c\"d/e\\f|g?h*i\u{7}j", '_'),
            "a_b__c_d_e_f_g_h_i_j"
        );
        assert_eq!(portable_stem("...", '_'), "");
        assert_eq!(portable_stem("IMG_0001", '_'), "IMG_0001");
        assert_eq!(portable_stem("Ünïcode 写真", '_'), "Ünïcode 写真");
    }

    #[test]
    fn portable_names_are_capped_in_bytes_on_a_character_boundary() {
        let long = "写".repeat(100);
        let name = portable_stem(&long, '_');
        assert!(name.len() <= MAX_STEM_BYTES, "{}", name.len());
        assert_eq!(name.chars().count(), MAX_STEM_BYTES / 3);
        assert!(validate_stem(&name).is_ok());
        assert_eq!(portable_component(&"x".repeat(300), '_', 255).len(), 255);
        let dotted = format!("{}.{}", "x".repeat(199), "tail");
        assert_eq!(portable_stem(&dotted, '_'), "x".repeat(199));
    }

    #[test]
    fn long_metadata_values_stay_under_the_byte_cap() {
        let f = facts(0, &[], &[("Model", &"写".repeat(150))]);
        let name = render_with("{camera}", &f, None).unwrap();
        assert!(name.len() <= 200, "{}", name.len());
    }

    #[test]
    fn portable_relative_dirs_clean_each_component() {
        use std::path::PathBuf;
        assert_eq!(
            portable_relative_dir("/exports/CON/edited. /nul.d"),
            PathBuf::from("exports/_CON/edited/_nul.d")
        );
        assert_eq!(
            portable_relative_dir("2025\\10:09"),
            PathBuf::from("2025/10_09")
        );
        assert_eq!(portable_relative_dir(" / ./ "), PathBuf::new());
    }

    #[test]
    fn validates_dots_and_byte_length() {
        assert!(validate_stem("name.").is_err());
        assert!(validate_stem("con.").is_err());
        assert!(validate_stem(&"写".repeat(67)).is_err());
        assert!(validate_stem(&"写".repeat(66)).is_ok());
    }
}
