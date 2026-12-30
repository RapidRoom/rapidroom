//! Title, caption, creator and copyright that were cleared in the app (#884). The source file
//! still has the old text, so `Meta::cleared` remembers the clear and exports leave the text out.

use crate::metadata::rapidroom_location::{FILE_GPS, is_removed, keep_removed};
use crate::metadata::sidecar::{ImageMetadata, Meta};
use crate::metadata::xmp::fields::Fields;
use crate::metadata::xmp_dom::{self, PhotoProperty};
use little_exif::ifd::ExifTagGroup;
use little_exif::metadata::Metadata;

const DC: (&str, &str) = ("http://purl.org/dc/elements/1.1/", "dc");
const TIFF: (&str, &str) = ("http://ns.adobe.com/tiff/1.0/", "tiff");
const EXIF: (&str, &str) = ("http://ns.adobe.com/exif/1.0/", "exif");
const EXIF_EX: (&str, &str) = ("http://cipa.jp/exif/1.0/", "exifEX");
const ACDSEE: (&str, &str) = ("http://ns.acdsee.com/iptc/1.0/", "acdsee");

const IPTC_BLOCKS: [u16; 2] = [0x83BB, 0x8649];
const DESCRIPTION: &str = "description";
const UNTOUCHED: &str = ":untouched";

struct Text {
    name: &'static str,
    exif: &'static [u16],
    xmp: &'static [((&'static str, &'static str), &'static str)],
}

/// Where the source can hold each text. ImageDescription is on its own: the metadata panel shows
/// it as the title, and exports write the caption to it.
static TEXTS: [Text; 5] = [
    Text {
        name: "title",
        // ImageTitle, XPTitle
        exif: &[0xA436, 0x9C9B],
        xmp: &[(DC, "title"), (EXIF_EX, "ImageTitle"), (ACDSEE, "caption")],
    },
    Text {
        name: "caption",
        // UserComment, XPComment, XPSubject
        exif: &[0x9286, 0x9C9C, 0x9C9F],
        xmp: &[
            (DC, "description"),
            (EXIF, "UserComment"),
            (ACDSEE, "notes"),
        ],
    },
    Text {
        name: "creator",
        // Artist, Photographer, XPAuthor
        exif: &[0x013B, 0xA437, 0x9C9D],
        xmp: &[
            (DC, "creator"),
            (TIFF, "Artist"),
            (EXIF_EX, "Photographer"),
            (ACDSEE, "author"),
        ],
    },
    Text {
        name: "copyright",
        exif: &[0x8298],
        xmp: &[(DC, "rights"), (TIFF, "Copyright")],
    },
    Text {
        name: DESCRIPTION,
        exif: &[0x010E],
        xmp: &[(TIFF, "ImageDescription")],
    },
];

fn listed<'a>(cleared: &'a [String]) -> impl Iterator<Item = &'static Text> + 'a {
    TEXTS
        .iter()
        .filter(|text| cleared.iter().any(|name| name == text.name))
}

/// Stands next to a name in `Meta::cleared` when only the undo of a first entry emptied the text:
/// the `.xmp` drops its value, and the text of the source stays in exports.
fn untouched_mark(name: &str) -> String {
    format!("{name}{UNTOUCHED}")
}

/// The texts the user cleared and has not filled again.
pub fn cleared_texts(meta: &Meta) -> Vec<String> {
    let is_blank = |name: &str| {
        match name {
            "title" => &meta.title,
            "caption" => &meta.caption,
            "creator" => &meta.creator,
            "copyright" => &meta.copyright,
            _ => return false,
        }
        .trim()
        .is_empty()
    };
    listed(&meta.cleared)
        .map(|text| text.name)
        .filter(|name| is_blank(name) && !meta.cleared.contains(&untouched_mark(name)))
        .map(str::to_string)
        .collect()
}

/// What an export leaves out: a removed location, the cleared texts, and ImageDescription with the title or the
/// caption. It stays while the panel still shows it as the title.
pub fn cleared_in_export(metadata: &ImageMetadata) -> Vec<String> {
    let mut cleared = cleared_texts(&metadata.meta);
    let is_cleared = |name: &str| cleared.iter().any(|known| known == name);
    let shown_as_title = metadata.meta.title.trim().is_empty()
        && metadata
            .exif
            .as_ref()
            .is_some_and(|exif| exif.contains_key("ImageDescription"));
    if is_cleared("title") || (is_cleared("caption") && !shown_as_title) {
        cleared.push(DESCRIPTION.to_string());
    }
    if is_removed(&metadata.meta) {
        cleared.push(FILE_GPS.to_string());
    }
    cleared
}

/// The cleared title, if the panel took it from ImageDescription and shows no caption with the same
/// text. Many programs write the caption to that tag, so the source's XMP caption can repeat it.
pub fn cleared_description(metadata: &ImageMetadata) -> Option<String> {
    let text = |key: &str| {
        let text = metadata.exif.as_ref()?.get(key)?;
        Some(text.trim().trim_matches('"').trim())
    };
    let title = text("ImageDescription").filter(|title| !title.is_empty())?;
    let cleared = cleared_texts(&metadata.meta);
    (cleared.iter().any(|name| name == "title")
        && metadata.meta.caption.trim().is_empty()
        && text("UserComment") != Some(title))
    .then(|| title.to_string())
}

/// The names in `Meta::cleared` follow what the `.xmp` had, but a cleared text stays listed until
/// it is filled again.
pub fn with_cleared_texts(meta: &Meta, mut cleared: Vec<String>) -> Vec<String> {
    for name in cleared_texts(meta) {
        if !cleared.contains(&name) {
            cleared.push(name);
        }
    }
    keep_untouched(meta, &mut cleared);
    keep_removed(meta, &mut cleared);
    cleared
}

/// Carries the marks of undone entries over to a new list, as long as it has the names, and the
/// names of a newer version.
pub fn keep_untouched(meta: &Meta, cleared: &mut Vec<String>) {
    let marks: Vec<_> = cleared.iter().map(|name| untouched_mark(name)).collect();
    cleared.extend(marks.into_iter().filter(|mark| meta.cleared.contains(mark)));
    cleared.extend(meta.cleared.iter().filter(|name| !is_known(name)).cloned());
}

fn is_known(name: &str) -> bool {
    let name = name.strip_suffix(UNTOUCHED).unwrap_or(name);
    Fields::blank_names(&Meta::default()).contains(&name)
        || name == FILE_GPS
        || TEXTS.iter().any(|text| text.name == name)
}

/// Records the texts a patch from the metadata panel clears. Undoing a first entry also sends an
/// empty text, and lists it as `untouched`.
pub fn record_cleared_texts(
    meta: &mut Meta,
    patch: [(&str, &Option<String>); 4],
    untouched: &[String],
) {
    for (name, value) in patch {
        let Some(value) = value else {
            continue;
        };
        let mark = untouched_mark(name);
        meta.cleared.retain(|known| known != name && *known != mark);
        if value.trim().is_empty() {
            let is_undone = untouched.iter().any(|known| known == name);
            meta.cleared
                .push(if is_undone { mark } else { name.to_string() });
        }
    }
}

/// The IPTC blocks can repeat every one of these texts, so they leave as a whole.
pub fn drop_exif_texts(metadata: &mut Metadata, cleared: &[String]) {
    for text in listed(cleared) {
        for id in text.exif.iter().chain(&IPTC_BLOCKS) {
            for group in [ExifTagGroup::GENERIC, ExifTagGroup::EXIF] {
                metadata.get_ifd_mut(group, 0).remove_tag(*id);
            }
        }
    }
}

/// `None` when the packet can't be read, because the text could still be in it.
pub fn without_cleared_texts(
    packet: &str,
    cleared: &[String],
    description: Option<&str>,
) -> Option<String> {
    let packet = packet.trim_end_matches('\0');
    let mut cleared = cleared.to_vec();
    if description.is_some_and(|text| {
        xmp_dom::photo_properties(packet, DC.0).is_ok_and(|found| {
            matches!(found.get("description"), Some(PhotoProperty::Scalar(caption)) if caption == text)
        })
    }) {
        cleared.push("caption".to_string());
    }
    let properties: Vec<_> = listed(&cleared).flat_map(|text| text.xmp).collect();
    xmp_dom::without_properties(packet, |uri, prefix, local| {
        properties.iter().any(|((expected, canonical), name)| {
            local == *name && uri.map_or(prefix == *canonical, |uri| uri == *expected)
        })
    })
    .inspect_err(|error| log::warn!("Left the source's XMP out of an export: {error}"))
    .ok()
}
