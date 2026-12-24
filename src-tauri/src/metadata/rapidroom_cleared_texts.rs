//! Title, caption, creator and copyright that were cleared in the app (#884). The source file
//! still has the old text, so `Meta::cleared` remembers the clear and exports leave the text out.

use crate::metadata::sidecar::Meta;
use crate::metadata::xmp_dom;
use little_exif::ifd::ExifTagGroup;
use little_exif::metadata::Metadata;

const DC: (&str, &str) = ("http://purl.org/dc/elements/1.1/", "dc");
const TIFF: (&str, &str) = ("http://ns.adobe.com/tiff/1.0/", "tiff");
const EXIF: (&str, &str) = ("http://ns.adobe.com/exif/1.0/", "exif");
const ACDSEE: (&str, &str) = ("http://ns.acdsee.com/iptc/1.0/", "acdsee");

const IPTC_BLOCKS: [u16; 2] = [0x83BB, 0x8649];

struct Text {
    name: &'static str,
    exif: &'static [u16],
    xmp: &'static [((&'static str, &'static str), &'static str)],
}

/// Where the source can hold each text. ImageDescription is under both title and caption: the
/// metadata panel shows it as the title, and exports write the caption to it.
static TEXTS: [Text; 4] = [
    Text {
        name: "title",
        // ImageDescription, ImageTitle, XPTitle
        exif: &[0x010E, 0xA436, 0x9C9B],
        xmp: &[
            (DC, "title"),
            (TIFF, "ImageDescription"),
            (ACDSEE, "caption"),
        ],
    },
    Text {
        name: "caption",
        // ImageDescription, UserComment, XPComment, XPSubject
        exif: &[0x010E, 0x9286, 0x9C9C, 0x9C9F],
        xmp: &[
            (DC, "description"),
            (TIFF, "ImageDescription"),
            (EXIF, "UserComment"),
            (ACDSEE, "notes"),
        ],
    },
    Text {
        name: "creator",
        // Artist, Photographer, XPAuthor
        exif: &[0x013B, 0xA437, 0x9C9D],
        xmp: &[(DC, "creator"), (TIFF, "Artist"), (ACDSEE, "author")],
    },
    Text {
        name: "copyright",
        exif: &[0x8298],
        xmp: &[(DC, "rights"), (TIFF, "Copyright")],
    },
];

fn listed<'a>(cleared: &'a [String]) -> impl Iterator<Item = &'static Text> + 'a {
    TEXTS
        .iter()
        .filter(|text| cleared.iter().any(|name| name == text.name))
}

/// The texts the user cleared and has not filled again.
pub fn cleared_texts(meta: &Meta) -> Vec<String> {
    let is_blank = |name: &str| {
        match name {
            "title" => &meta.title,
            "caption" => &meta.caption,
            "creator" => &meta.creator,
            _ => &meta.copyright,
        }
        .trim()
        .is_empty()
    };
    listed(&meta.cleared)
        .map(|text| text.name)
        .filter(|name| is_blank(name))
        .map(str::to_string)
        .collect()
}

/// A cleared text stays listed until it is filled again. The other names in `Meta::cleared`
/// follow what the `.xmp` had.
pub fn with_cleared_texts(meta: &Meta, mut cleared: Vec<String>) -> Vec<String> {
    cleared.retain(|name| TEXTS.iter().all(|text| text.name != name));
    cleared.extend(cleared_texts(meta));
    cleared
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
        meta.cleared.retain(|known| known != name);
        if value.trim().is_empty() && !untouched.iter().any(|known| known == name) {
            meta.cleared.push(name.to_string());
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
pub fn without_cleared_texts(packet: &str, cleared: &[String]) -> Option<String> {
    let properties: Vec<_> = listed(cleared).flat_map(|text| text.xmp).collect();
    xmp_dom::without_properties(packet, |uri, prefix, local| {
        properties.iter().any(|((expected, canonical), name)| {
            local == *name && uri.map_or(prefix == *canonical, |uri| uri == *expected)
        })
    })
    .inspect_err(|error| log::warn!("Left the source's XMP out of an export: {error}"))
    .ok()
}
