
pub fn xmp_packet(rating: &str) -> Vec<u8> {
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
             <x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"XMP Core 5.1.2\">\
             <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
             <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
             xmp:Rating=\"{rating}\"/></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
    )
    .into_bytes()
}

/// A TIFF with one IFD; values longer than four bytes go after the IFD.
pub fn tiff(little: bool, entries: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
    let u16b = |v: u16| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let u32b = |v: u32| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let mut out = if little {
        b"II".to_vec()
    } else {
        b"MM".to_vec()
    };
    out.extend(u16b(42));
    out.extend(u32b(8));
    out.extend(u16b(entries.len() as u16));
    let mut data_offset = 8 + 2 + entries.len() * 12 + 4;
    let mut data: Vec<u8> = Vec::new();
    for (tag, kind, count, value) in entries {
        out.extend(u16b(*tag));
        out.extend(u16b(*kind));
        out.extend(u32b(*count));
        if value.len() <= 4 {
            let mut inline = value.clone();
            inline.resize(4, 0);
            out.extend(inline);
        } else {
            out.extend(u32b(data_offset as u32));
            data_offset += value.len();
            data.extend(value);
        }
    }
    out.extend(u32b(0));
    out.extend(data);
    out
}

/// Laid out like a Sony ARW: IFD0 with Make, Model, the EXIF Rating tag
/// and the XMP packet (tag 700).
pub fn sony_arw(little: bool, xmp_rating: Option<&str>, exif_rating: Option<u16>) -> Vec<u8> {
    let short = |v: u16| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
        .to_vec()
    };
    let mut entries = vec![
        (0x010f, 2, 5, b"SONY\0".to_vec()),
        (0x0110, 2, 10, b"ILCE-7CM2\0".to_vec()),
    ];
    if let Some(rating) = exif_rating {
        entries.push((0x4746, 3, 1, short(rating)));
    }
    if let Some(rating) = xmp_rating {
        let packet = xmp_packet(rating);
        entries.push((0x02bc, 1, packet.len() as u32, packet));
    }
    tiff(little, &entries)
}

pub fn jpeg(segments: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8];
    for (marker, payload) in segments {
        out.extend([0xff, *marker]);
        out.extend(((payload.len() + 2) as u16).to_be_bytes());
        out.extend(payload);
    }
    out.extend([0xff, 0xda, 0x00, 0x02, 0xff, 0xd9]);
    out
}

pub fn xmp_app1(rating: &str) -> (u8, Vec<u8>) {
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend(xmp_packet(rating));
    (0xe1, payload)
}

pub fn exif_app1(rating: u16) -> (u8, Vec<u8>) {
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend(tiff(
        false,
        &[(0x4746, 3, 1, rating.to_be_bytes().to_vec())],
    ));
    (0xe1, payload)
}
