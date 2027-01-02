use quick_xml::{Reader, events::Event};
use std::{borrow::Cow, fs::OpenOptions, io::Read, ops::Range, path::Path};

pub(crate) const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 200_000;
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const XMP_META: &str = "adobe:ns:meta/";
const RAPIDROOM: &str = "https://rapidroom.org/ns/metadata/1.0/";
const SUBJECT_ENCODING: &str = "SubjectEncoding";
const LITERAL_SUBJECTS: &str = "literal-v1";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const LIGHTROOM: &str = "http://ns.adobe.com/lightroom/1.0/";
const DARKTABLE: &str = "http://darktable.sf.net/";
pub(crate) const CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";

#[derive(Debug)]
pub(crate) enum Error {
    Unsafe(&'static str),
    Malformed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsafe(s) => write!(f, "XMP refused: {s}"),
            Self::Malformed(s) => write!(f, "Malformed XMP: {s}"),
        }
    }
}

fn malformed(e: impl std::fmt::Display) -> Error {
    Error::Malformed(e.to_string())
}

#[cfg(test)]
pub(crate) static READS: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

pub(crate) fn read_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    #[cfg(test)]
    READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(path.to_path_buf());
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "XMP requires a regular file of at most 16 MiB",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "XMP exceeds 16 MiB",
        ));
    }
    Ok(bytes)
}

pub(crate) fn read(path: &Path) -> Result<String, String> {
    let content = String::from_utf8(read_bytes(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    validate(&content).map_err(|e| e.to_string())?;
    Ok(content)
}

struct Attribute {
    name: String,
    value: String,
    range: Range<usize>,
}

struct Node {
    name: String,
    parent: Option<usize>,
    attributes: Vec<Attribute>,
    start: Range<usize>,
    end: Range<usize>,
    empty: bool,
    children: Vec<usize>,
}

struct Document<'a> {
    content: &'a str,
    nodes: Vec<Node>,
}

impl<'a> Document<'a> {
    fn parse(content: &'a str) -> Result<Self, Error> {
        if content.len() > MAX_BYTES {
            return Err(Error::Unsafe("size exceeds 16 MiB"));
        }
        // Refuse even incomplete declarations before any attempted repair.
        if content.contains("<!DOCTYPE") {
            return Err(Error::Unsafe("DOCTYPE is unsupported"));
        }
        if content.chars().any(|c| !xml_char(c)) {
            return Err(malformed("invalid XML character"));
        }
        let mut reader = Reader::from_str(content);
        reader.config_mut().check_comments = true;
        let mut nodes = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut roots = 0;
        let mut count = 0;
        loop {
            let offset = reader.buffer_position() as usize;
            let event = reader.read_event().map_err(malformed)?;
            let finish = reader.buffer_position() as usize;
            count += 1;
            if count > MAX_NODES {
                return Err(Error::Unsafe("node count exceeds 200000"));
            }
            match event {
                Event::Start(ref start) | Event::Empty(ref start) => {
                    if stack.len() >= MAX_DEPTH {
                        return Err(Error::Unsafe("depth exceeds 64"));
                    }
                    if stack.is_empty() {
                        roots += 1;
                        if roots != 1 {
                            return Err(malformed("multiple root elements"));
                        }
                    }
                    let mut attributes = Vec::new();
                    for attribute in start.attributes() {
                        let a = attribute.map_err(malformed)?;
                        count += 1;
                        if count > MAX_NODES {
                            return Err(Error::Unsafe("node count exceeds 200000"));
                        }
                        let name = a.key.as_ref();
                        let raw = a.value.as_ref();
                        if raw.contains('<') {
                            return Err(malformed("unescaped attribute markup"));
                        }
                        let value = quick_xml::escape::unescape(raw)
                            .map_err(malformed)?
                            .into_owned();
                        if value.chars().any(|c| !xml_char(c)) {
                            return Err(malformed("invalid attribute character reference"));
                        }
                        let mut from = a.key.as_ref().as_ptr() as usize - content.as_ptr() as usize;
                        while from > offset && content.as_bytes()[from - 1].is_ascii_whitespace() {
                            from -= 1;
                        }
                        let to = a.value.as_ref().as_ptr() as usize + a.value.len() + 1
                            - content.as_ptr() as usize;
                        attributes.push(Attribute {
                            name: name.into(),
                            value,
                            range: from..to,
                        });
                    }
                    let empty = matches!(event, Event::Empty(_));
                    nodes.push(Node {
                        name: start.name().as_ref().into(),
                        parent: stack.last().copied(),
                        attributes,
                        start: offset..finish,
                        end: finish..finish,
                        empty,
                        children: Vec::new(),
                    });
                    let child = nodes.len() - 1;
                    if let Some(&parent) = stack.last() {
                        nodes[parent].children.push(child);
                    }
                    if !empty {
                        stack.push(nodes.len() - 1);
                    }
                }
                Event::End(_) => {
                    let index = stack.pop().ok_or_else(|| malformed("unexpected end tag"))?;
                    nodes[index].end = offset..finish;
                }
                Event::Text(text) => {
                    let text = text.as_ref();
                    if stack.is_empty() && !text.trim().trim_start_matches('\u{feff}').is_empty() {
                        return Err(malformed("text outside root"));
                    }
                    if text.contains("]]>") {
                        return Err(malformed("unescaped CDATA terminator"));
                    }
                }
                Event::GeneralRef(reference) => {
                    if stack.is_empty() {
                        return Err(malformed("reference outside root"));
                    }
                    let raw = reference.as_ref();
                    let decoded = quick_xml::escape::unescape(&format!("&{raw};"))
                        .map_err(malformed)?
                        .into_owned();
                    if decoded.chars().any(|c| !xml_char(c)) {
                        return Err(malformed("invalid character reference"));
                    }
                }
                Event::CData(_) if stack.is_empty() => return Err(malformed("CDATA outside root")),
                Event::DocType(_) => return Err(Error::Unsafe("DOCTYPE is unsupported")),
                Event::Eof => break,
                _ => {}
            }
        }
        if roots != 1 || !stack.is_empty() {
            return Err(malformed("missing or unclosed root"));
        }
        Ok(Self { content, nodes })
    }

    fn namespace(&self, mut index: usize, prefix: &str) -> Option<&str> {
        loop {
            for attribute in &self.nodes[index].attributes {
                if attribute.name.strip_prefix("xmlns:") == Some(prefix) {
                    return Some(&attribute.value);
                }
                if prefix.is_empty() && attribute.name == "xmlns" {
                    return Some(&attribute.value);
                }
            }
            index = self.nodes[index].parent?;
        }
    }

    fn matches(&self, index: usize, name: &str, uri: &str, local: &str) -> bool {
        if name == "xmlns" || name.starts_with("xmlns:") {
            return false;
        }
        let (prefix, actual) = name.split_once(':').unwrap_or(("", name));
        let canonical = match uri {
            RDF => "rdf",
            XMP => "xmp",
            DC => "dc",
            CRS => "crs",
            LIGHTROOM => "lr",
            DARKTABLE => "darktable",
            _ => "",
        };
        actual == local
            && self
                .namespace(index, prefix)
                .map_or(!canonical.is_empty() && prefix == canonical, |ns| ns == uri)
    }

    fn descriptions(&self) -> impl Iterator<Item = usize> + '_ {
        self.nodes.iter().enumerate().filter_map(|(i, n)| {
            (self.matches(i, &n.name, RDF, "Description")
                && n.parent
                    .is_none_or(|p| self.matches(p, &self.nodes[p].name, RDF, "RDF")))
            .then_some(i)
        })
    }

    fn about(&self, index: usize) -> Option<&str> {
        self.nodes[index]
            .attributes
            .iter()
            .find(|a| a.name.contains(':') && self.matches(index, &a.name, RDF, "about"))
            .map(|a| a.value.as_str())
    }

    fn image_descriptions(&self) -> impl Iterator<Item = usize> + '_ {
        let first = self.descriptions().next();
        let about = first.and_then(|i| self.about(i));
        self.descriptions().filter(move |&i| {
            Some(i) == first || about.is_some_and(|value| self.about(i) == Some(value))
        })
    }

    fn photo_subjects(&self) -> Vec<usize> {
        let mut subjects: Vec<_> = self.image_descriptions().collect();
        // Older preset fragments store properties directly on a non-RDF root.
        // Never use this fallback when an RDF image subject is present.
        if subjects.is_empty()
            && let Some(root) = self.nodes.iter().position(|node| node.parent.is_none())
            && !self.matches(root, &self.nodes[root].name, RDF, "RDF")
        {
            subjects.push(root);
        }
        subjects
    }

    fn children<'b>(
        &'b self,
        parent: usize,
        uri: &'b str,
        local: &'b str,
    ) -> impl Iterator<Item = usize> + 'b {
        self.nodes[parent]
            .children
            .iter()
            .copied()
            .filter(move |&i| self.matches(i, &self.nodes[i].name, uri, local))
    }

    fn text(&self, index: usize) -> Option<String> {
        let n = &self.nodes[index];
        if n.empty {
            return Some(String::new());
        }
        let mut reader = Reader::from_str(&self.content[n.start.end..n.end.start]);
        let mut result = String::new();
        loop {
            match reader.read_event().ok()? {
                Event::Text(t) => result.push_str(t.as_ref()),
                Event::CData(t) => result.push_str(t.as_ref()),
                Event::GeneralRef(r) => result
                    .push_str(&quick_xml::escape::unescape(&format!("&{};", r.as_ref())).ok()?),
                Event::Comment(_) | Event::PI(_) => {}
                Event::Eof => return Some(result),
                _ => return None,
            }
        }
    }

    fn scalar(&self, local: &str) -> Option<String> {
        for i in self.image_descriptions() {
            for a in &self.nodes[i].attributes {
                if a.name.contains(':') && self.matches(i, &a.name, XMP, local) {
                    return Some(a.value.clone());
                }
            }
            if let Some(child) = self.children(i, XMP, local).next() {
                return self.text(child);
            }
        }
        None
    }

    /// A plain value of `index`, as its attribute or as a child of its own.
    fn field(&self, index: usize, uri: &str, key: &str) -> Option<String> {
        self.nodes[index]
            .attributes
            .iter()
            .find(|a| self.matches(index, &a.name, uri, key))
            .map(|a| a.value.clone())
            .or_else(|| {
                self.children(index, uri, key)
                    .next()
                    .and_then(|i| self.text(i))
            })
    }

    fn list(&self, property: usize) -> Option<Vec<String>> {
        let container = *self.nodes[property].children.first()?;
        let name = &self.nodes[container].name;
        if !self.matches(container, name, RDF, "Seq") && !self.matches(container, name, RDF, "Bag")
        {
            return None;
        }
        self.children(container, RDF, "li")
            .map(|i| self.text(i).map(|s| s.trim().to_string()))
            .collect()
    }

    /// The packet without the properties of the subjects that `dropped` names by namespace, prefix
    /// and local name.
    fn without(
        &self,
        is_subject: impl Fn(usize) -> bool,
        dropped: impl Fn(Option<&str>, &str, &str) -> bool,
    ) -> String {
        let mut edits: Vec<Range<usize>> = Vec::new();
        let mut removed = vec![false; self.nodes.len()];
        let dropped = |index: usize, name: &str| {
            let (prefix, local) = name.split_once(':').unwrap_or(("", name));
            dropped(self.namespace(index, prefix), prefix, local)
        };
        for (index, node) in self.nodes.iter().enumerate() {
            if node.parent.is_some_and(|parent| removed[parent]) {
                removed[index] = true;
            } else if node.parent.is_some_and(&is_subject) && dropped(index, &node.name) {
                removed[index] = true;
                edits.push(node.start.start..node.end.end);
            } else if is_subject(index) {
                for attribute in &node.attributes {
                    // Unprefixed attributes have no XML namespace, including on
                    // elements with a default namespace. Keep declarations too.
                    if attribute.name.contains(':')
                        && !attribute.name.starts_with("xmlns:")
                        && dropped(index, &attribute.name)
                    {
                        edits.push(attribute.range.clone());
                    }
                }
            }
        }
        edits.sort_by_key(|range| std::cmp::Reverse(range.start));
        let mut clean = self.content.to_string();
        for range in edits {
            clean.replace_range(range, "");
        }
        clean
    }

    fn prefix(&self, index: usize, preferred: &str, uri: &str) -> (String, String) {
        for suffix in 0..MAX_NODES {
            let prefix = if suffix == 0 {
                preferred.into()
            } else {
                format!("rr{preferred}{suffix}")
            };
            match self.namespace(index, &prefix) {
                Some(ns) if ns == uri => return (prefix, String::new()),
                None => return (prefix.clone(), format!(" xmlns:{prefix}=\"{uri}\"")),
                _ => {}
            }
        }
        unreachable!("bounded namespace declarations")
    }
}

fn xml_char(c: char) -> bool {
    matches!(c as u32, 9 | 10 | 13 | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff)
}

/// `text` without the characters that XML can't hold, such as the hidden ones that come along when
/// a text is copied from a PDF. Word's line break and a form feed become a new line.
pub(crate) fn xml_text(text: &str) -> Cow<'_, str> {
    if text.chars().all(xml_char) {
        return Cow::Borrowed(text);
    }
    let text: String = text
        .chars()
        .map(|c| {
            if matches!(c, '\u{b}' | '\u{c}') {
                '\n'
            } else {
                c
            }
        })
        .filter(|c| xml_char(*c))
        .collect();
    Cow::Owned(text.trim().to_string())
}

/// For text that is written into a packet: one bad character makes the whole packet unreadable.
pub(crate) fn escape(text: &str) -> String {
    quick_xml::escape::escape(xml_text(text)).into_owned()
}

pub(crate) fn partial_escape(text: &str) -> String {
    quick_xml::escape::partial_escape(xml_text(text)).into_owned()
}

pub(crate) fn validate(content: &str) -> Result<(), Error> {
    Document::parse(content).map(|_| ())
}

pub(crate) enum PhotoProperty {
    Scalar(String),
    List(Vec<String>),
    Structured,
}

/// Read only properties of the image subject, never fields of a nested look/mask.
pub(crate) fn photo_properties(
    content: &str,
    uri: &str,
) -> Result<std::collections::HashMap<String, PhotoProperty>, Error> {
    let doc = Document::parse(content)?;
    let mut properties = std::collections::HashMap::new();
    for description in doc.photo_subjects() {
        for attr in &doc.nodes[description].attributes {
            if let Some((_, local)) = attr.name.split_once(':')
                && doc.matches(description, &attr.name, uri, local)
            {
                properties
                    .entry(local.to_string())
                    .or_insert_with(|| PhotoProperty::Scalar(attr.value.trim().to_string()));
            }
        }
        for &child in &doc.nodes[description].children {
            let name = &doc.nodes[child].name;
            let local = name
                .split_once(':')
                .map_or(name.as_str(), |(_, local)| local);
            if !doc.matches(child, name, uri, local) || properties.contains_key(local) {
                continue;
            }
            let value = if let Some(text) = doc.text(child) {
                Some(PhotoProperty::Scalar(text.trim().to_string()))
            } else if let Some(container) = doc.nodes[child].children.first().copied() {
                let node = &doc.nodes[container];
                if doc.matches(container, &node.name, RDF, "Seq")
                    || doc.matches(container, &node.name, RDF, "Bag")
                {
                    doc.children(container, RDF, "li")
                        .map(|i| doc.text(i).map(|s| s.trim().to_string()))
                        .collect::<Option<Vec<_>>>()
                        .map(PhotoProperty::List)
                } else if doc.matches(container, &node.name, RDF, "Alt") {
                    let items: Vec<_> = doc.children(container, RDF, "li").collect();
                    items
                        .iter()
                        .copied()
                        .find(|&i| {
                            doc.nodes[i]
                                .attributes
                                .iter()
                                .any(|a| a.name == "xml:lang" && a.value == "x-default")
                        })
                        .or_else(|| items.first().copied())
                        .and_then(|i| doc.text(i))
                        .map(|s| PhotoProperty::Scalar(s.trim().to_string()))
                } else {
                    // Qualified simple properties carry rdf:value inside their resource.
                    let resource = if doc.matches(container, &node.name, RDF, "Description") {
                        container
                    } else {
                        child
                    };
                    doc.children(resource, RDF, "value")
                        .next()
                        .and_then(|i| doc.text(i))
                        .map(|s| PhotoProperty::Scalar(s.trim().to_string()))
                }
            } else {
                None
            };
            if let Some(value) = value {
                properties.insert(local.to_string(), value);
            } else if !doc.nodes[child].children.is_empty() {
                // Keep the top-level name for reporting unsupported resources,
                // without flattening nested adjustments into global settings.
                properties.insert(local.to_string(), PhotoProperty::Structured);
            }
        }
    }
    Ok(properties)
}

/// Whether the photo or preset has Lightroom's Lens Blur switched on. Its values are attributes of
/// an otherwise empty element, or children of it.
pub(crate) fn has_lens_blur(content: &str) -> bool {
    Document::parse(content).is_ok_and(|doc| {
        doc.photo_subjects().into_iter().any(|description| {
            doc.children(description, CRS, "LensBlur").any(|blur| {
                let resource = doc
                    .children(blur, RDF, "Description")
                    .next()
                    .unwrap_or(blur);
                doc.field(resource, CRS, "Active")
                    .is_some_and(|v| matches!(v.trim(), "1" | "true" | "True"))
            })
        })
    })
}

/// Profile curves are read in their own resource, never as global photo fields.
pub(crate) struct PhotoLook {
    pub name: Option<String>,
    pub amount: f64,
    pub curve: Option<Vec<String>>,
}

pub(crate) fn photo_looks(content: &str) -> Result<Vec<PhotoLook>, Error> {
    let doc = Document::parse(content)?;
    let mut looks = Vec::new();
    for description in doc.photo_subjects() {
        for look in doc.children(description, CRS, "Look") {
            let resource = doc
                .children(look, RDF, "Description")
                .next()
                .unwrap_or(look);
            let value = |key: &str| doc.field(resource, CRS, key);
            let name = value("Name");
            // Lightroom writes `<crs:Look crs:Name=""/>` for "no look at all".
            if name.as_ref().is_some_and(|name| name.trim().is_empty())
                && doc.children(resource, CRS, "Parameters").next().is_none()
            {
                continue;
            }
            let name = name.filter(|name| !name.trim().is_empty());
            let amount = value("Amount")
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 2.0);
            let parameters = doc
                .children(resource, CRS, "Parameters")
                .next()
                .unwrap_or(resource);
            let parameters = doc
                .children(parameters, RDF, "Description")
                .next()
                .unwrap_or(parameters);
            let curve = doc
                .children(parameters, CRS, "ToneCurvePV2012")
                .next()
                .and_then(|i| doc.list(i));
            looks.push(PhotoLook {
                name,
                amount,
                curve,
            });
        }
    }
    Ok(looks)
}

pub(crate) fn element_text(content: &str, uri: &str, local: &str) -> Result<Option<String>, Error> {
    let doc = Document::parse(content)?;
    let Some(index) = doc.nodes.iter().enumerate().find_map(|(i, node)| {
        let (prefix, actual) = node.name.split_once(':').unwrap_or(("", &node.name));
        (actual == local && doc.namespace(i, prefix) == Some(uri)).then_some(i)
    }) else {
        return Ok(None);
    };
    if let Some(text) = doc.text(index) {
        return Ok(Some(text));
    }
    for (i, node) in doc.nodes.iter().enumerate() {
        let mut parent = node.parent;
        while let Some(p) = parent {
            if p == index {
                if let Some(text) = doc.text(i).filter(|t| !t.trim().is_empty()) {
                    return Ok(Some(text));
                }
                break;
            }
            parent = doc.nodes[p].parent;
        }
    }
    Ok(None)
}

#[derive(Default)]
pub(crate) struct Metadata {
    pub rating: Option<i8>,
    pub label: Option<String>,
    pub tags: Vec<String>,
    pub literal_subjects: bool,
    pub toolkit: Option<String>,
    /// `lr:hierarchicalSubject`, as Lightroom and darktable write it (`a|b|c`).
    pub hierarchy: Vec<String>,
    /// darktable wrote this packet (any `darktable:` property on the photo).
    pub darktable: bool,
    /// `darktable:colorlabels`: 0 red, 1 yellow, 2 green, 3 blue, 4 purple.
    pub color_labels: Option<Vec<u8>>,
}

impl Document<'_> {
    fn bag(&self, uri: &str, local: &str) -> Option<Vec<String>> {
        let mut found = None;
        for description in self.image_descriptions() {
            for property in self.children(description, uri, local) {
                for container in self.nodes[property].children.iter().copied() {
                    let name = &self.nodes[container].name;
                    if self.matches(container, name, RDF, "Bag")
                        || self.matches(container, name, RDF, "Seq")
                    {
                        let items: &mut Vec<String> = found.get_or_insert_with(Vec::new);
                        items.extend(
                            self.children(container, RDF, "li")
                                .filter_map(|li| self.text(li).map(|s| s.trim().to_string())),
                        );
                    }
                }
            }
        }
        found
    }

    fn in_namespace(&self, index: usize, name: &str, uri: &str) -> bool {
        name.split_once(':')
            .is_some_and(|(prefix, _)| self.namespace(index, prefix) == Some(uri))
    }
}

pub(crate) fn metadata(content: &str) -> Metadata {
    let Ok(doc) = Document::parse(content) else {
        return Metadata::default();
    };
    let mut tags = Vec::new();
    for description in doc.image_descriptions() {
        for subject in doc.children(description, DC, "subject") {
            for bag in doc.children(subject, RDF, "Bag") {
                for li in doc.children(bag, RDF, "li") {
                    if let Some(value) = doc.text(li) {
                        tags.push(value);
                    }
                }
            }
        }
    }
    let literal_subjects = doc.image_descriptions().any(|index| {
        doc.nodes[index].attributes.iter().any(|attribute| {
            doc.matches(index, &attribute.name, RAPIDROOM, SUBJECT_ENCODING)
                && attribute.value == LITERAL_SUBJECTS
        })
    });
    let toolkit = doc.nodes.iter().enumerate().find_map(|(index, node)| {
        doc.matches(index, &node.name, XMP_META, "xmpmeta")
            .then(|| {
                node.attributes
                    .iter()
                    .find(|attribute| doc.matches(index, &attribute.name, XMP_META, "xmptk"))
                    .map(|attribute| attribute.value.clone())
            })
            .flatten()
    });
    let darktable = doc.image_descriptions().any(|index| {
        let node = &doc.nodes[index];
        node.attributes
            .iter()
            .any(|a| !a.name.starts_with("xmlns") && doc.in_namespace(index, &a.name, DARKTABLE))
            || node
                .children
                .iter()
                .any(|&child| doc.in_namespace(child, &doc.nodes[child].name, DARKTABLE))
    });
    let color_labels = doc.bag(DARKTABLE, "colorlabels").map(|items| {
        items
            .iter()
            .filter_map(|item| item.parse::<u8>().ok())
            .collect()
    });
    Metadata {
        rating: doc.scalar("Rating").and_then(|s| s.trim().parse().ok()),
        label: doc.scalar("Label"),
        tags,
        literal_subjects,
        toolkit,
        hierarchy: doc
            .bag(LIGHTROOM, "hierarchicalSubject")
            .unwrap_or_default(),
        darktable,
        color_labels,
    }
}

pub(crate) const SKELETON: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\"/></rdf:RDF></x:xmpmeta>";

/// An XMP packet as Lightroom writes it (it carries `x:xmptk`), holding the
/// single keyword `user:beach` that a 2.4.0 sync stored verbatim.
#[cfg(test)]
pub(crate) const ADOBE_USER_BEACH_PACKET: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0-c000 1.000000">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="0">
   <dc:subject>
    <rdf:Bag>
     <rdf:li>user:beach</rdf:li>
    </rdf:Bag>
   </dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

#[cfg(test)]
pub(crate) fn update(
    content: &str,
    rating: i16,
    label: Option<&str>,
    tags: &[String],
) -> Result<String, Error> {
    update_values(
        content,
        &Changes {
            rating: Some(Some(rating)),
            label: Some(label),
            subjects: Some(tags),
            ..Changes::default()
        },
    )
}

/// Every top-level description counts, also one that leaves `rdf:about` out.
pub(crate) fn without_properties(
    content: &str,
    dropped: impl Fn(Option<&str>, &str, &str) -> bool,
) -> Result<String, Error> {
    let doc = Document::parse(content)?;
    let subjects: Vec<_> = doc.descriptions().collect();
    Ok(doc.without(|index| subjects.contains(&index), dropped))
}

/// Also inside other properties, such as the ingredients that a composite lists.
pub(crate) fn without_properties_anywhere(
    content: &str,
    dropped: impl Fn(Option<&str>, &str, &str) -> bool,
) -> Result<String, Error> {
    Ok(Document::parse(content)?.without(|_| true, dropped))
}

/// Merge rendered-image metadata by namespace, retaining unspecified source
/// ratings/labels while removing edits and dimensions that describe the source.
pub(crate) fn update_export(
    content: &str,
    rating: Option<i16>,
    label: Option<&str>,
    tags: &[String],
    hierarchy: &[String],
) -> Result<String, Error> {
    let doc = Document::parse(content)?;
    let subjects: Vec<_> = doc.image_descriptions().collect();
    let clean = doc.without(
        |index| subjects.contains(&index),
        |uri, prefix, local| {
            uri == Some("http://ns.adobe.com/camera-raw-settings/1.0/")
                || (uri.is_none() && prefix == "crs")
                || crate::metadata::export_metadata::is_keyword_copy(local)
                || [
                    ("http://ns.adobe.com/tiff/1.0/", "tiff", "Orientation"),
                    ("http://ns.adobe.com/tiff/1.0/", "tiff", "ImageWidth"),
                    ("http://ns.adobe.com/tiff/1.0/", "tiff", "ImageLength"),
                    ("http://ns.adobe.com/exif/1.0/", "exif", "PixelXDimension"),
                    ("http://ns.adobe.com/exif/1.0/", "exif", "PixelYDimension"),
                    ("http://ns.adobe.com/xmp/note/", "xmpNote", "HasExtendedXMP"),
                ]
                .iter()
                .any(|(expected, canonical, field)| {
                    local == *field && uri.map_or(prefix == *canonical, |uri| uri == *expected)
                })
        },
    );
    let old = metadata(&clean);
    update_values(
        &clean,
        &Changes {
            rating: Some(rating.or(old.rating.map(i16::from))),
            label: Some(label.or(old.label.as_deref())),
            subjects: Some(tags),
            hierarchy: Some(hierarchy),
            ..Changes::default()
        },
    )
}

pub(crate) fn update_rating_label(
    content: &str,
    rating: Option<i16>,
    label: Option<&str>,
) -> Result<String, Error> {
    update_values(
        content,
        &Changes {
            rating: Some(rating),
            label: Some(label),
            ..Changes::default()
        },
    )
}

/// Replacements for one photo's packet. `None` leaves a property as it is;
/// an empty list removes it.
#[derive(Default)]
pub(crate) struct Changes<'a> {
    pub rating: Option<Option<i16>>,
    pub label: Option<Option<&'a str>>,
    pub subjects: Option<&'a [String]>,
    pub hierarchy: Option<&'a [String]>,
    pub color_labels: Option<&'a [u8]>,
    pub mark_subjects: bool,
}

fn update_values(content: &str, c: &Changes) -> Result<String, Error> {
    let lists = [c.subjects, c.hierarchy];
    if c.label
        .flatten()
        .into_iter()
        .chain(
            lists
                .iter()
                .flatten()
                .flat_map(|list| list.iter().map(String::as_str)),
        )
        .any(|s| s.chars().any(|c| !xml_char(c)))
    {
        return Err(malformed("metadata contains invalid XML characters"));
    }
    let doc = Document::parse(content)?;
    let index = doc
        .descriptions()
        .next()
        .ok_or_else(|| malformed("no outer RDF description"))?;
    let n = &doc.nodes[index];
    let (xmp, xmp_ns) = doc.prefix(index, "xmp", XMP);
    let (dc, dc_ns) = doc.prefix(index, "dc", DC);
    let (rdf, rdf_ns) = doc.prefix(index, "rdf", RDF);
    let (lr, lr_ns) = doc.prefix(index, "lr", LIGHTROOM);
    let (dt, dt_ns) = doc.prefix(index, "darktable", DARKTABLE);
    let (rr, rr_ns) = doc.prefix(index, "rr", RAPIDROOM);
    let removed_attributes = [
        (XMP, "Rating", c.rating.is_some()),
        (XMP, "Label", c.label.is_some()),
        (RAPIDROOM, SUBJECT_ENCODING, c.mark_subjects),
    ];
    let removed_elements = [
        (XMP, "Rating", c.rating.is_some()),
        (XMP, "Label", c.label.is_some()),
        (DC, "subject", c.subjects.is_some()),
        (LIGHTROOM, "hierarchicalSubject", c.hierarchy.is_some()),
        (DARKTABLE, "colorlabels", c.color_labels.is_some()),
    ];
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for description in doc.image_descriptions() {
        for a in &doc.nodes[description].attributes {
            if a.name.contains(':')
                && removed_attributes.iter().any(|&(uri, local, remove)| {
                    remove && doc.matches(description, &a.name, uri, local)
                })
            {
                edits.push((a.range.clone(), String::new()));
            }
        }
        for &(uri, local, remove) in &removed_elements {
            if !remove {
                continue;
            }
            for i in doc.children(description, uri, local) {
                let node = &doc.nodes[i];
                edits.push((node.start.start..node.end.end, String::new()));
            }
        }
    }
    let rating = c.rating.flatten();
    let label = c.label.flatten();
    let mut declared = Vec::new();
    let mut declare = |ns: &str| {
        if !ns.is_empty() && !declared.iter().any(|d: &String| d == ns) {
            declared.push(ns.to_string());
        }
    };
    if rating.is_some() || label.is_some() {
        declare(&xmp_ns);
    }
    let mut attributes = String::new();
    if c.mark_subjects {
        declare(&rr_ns);
    }
    if c.mark_subjects {
        attributes.push_str(&format!(" {rr}:{SUBJECT_ENCODING}=\"{LITERAL_SUBJECTS}\""));
    }
    let mut children = String::new();
    let mut list = |property: String, container: &str, items: &[String]| {
        if items.is_empty() {
            return false;
        }
        children.push_str(&format!("<{property}><{rdf}:{container}>"));
        for item in items {
            children.push_str(&format!(
                "<{rdf}:li>{}</{rdf}:li>",
                quick_xml::escape::escape(item)
            ));
        }
        children.push_str(&format!("</{rdf}:{container}></{property}>"));
        true
    };
    let mut namespaces = Vec::new();
    if let Some(tags) = c.subjects
        && list(format!("{dc}:subject"), "Bag", tags)
    {
        namespaces.extend([dc_ns.clone(), rdf_ns.clone()]);
    }
    if let Some(paths) = c.hierarchy
        && list(format!("{lr}:hierarchicalSubject"), "Bag", paths)
    {
        namespaces.extend([lr_ns.clone(), rdf_ns.clone()]);
    }
    let labels: Option<Vec<String>> = c
        .color_labels
        .map(|labels| labels.iter().map(u8::to_string).collect());
    if let Some(labels) = &labels
        && list(format!("{dt}:colorlabels"), "Seq", labels)
    {
        namespaces.extend([dt_ns.clone(), rdf_ns.clone()]);
    }
    for ns in &namespaces {
        declare(ns);
    }
    if let Some(rating) = rating {
        attributes.push_str(&format!(" {xmp}:Rating=\"{rating}\""));
    }
    if let Some(label) = label {
        attributes.push_str(&format!(
            " {xmp}:Label=\"{}\"",
            quick_xml::escape::escape(label)
        ));
    }
    let attributes = declared.concat() + &attributes;
    let insert = n.start.end - if n.empty { 2 } else { 1 };
    if n.empty && !children.is_empty() {
        edits.push((
            insert..n.start.end,
            format!("{attributes}>{children}</{}>", n.name),
        ));
    } else {
        edits.push((insert..insert, attributes));
        if !children.is_empty() {
            edits.push((n.end.start..n.end.start, children));
        }
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut result = content.to_string();
    for (range, replacement) in edits {
        result.replace_range(range, &replacement);
    }
    validate(&result)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_special_keywords_labels_and_numeric_entities() {
        let tags = vec![
            "R&D <family> \"東京\" '♥' $1".into(),
            "amp &amp; literal".into(),
        ];
        let result = update(SKELETON, 4, Some("Red & <gold>"), &tags).unwrap();
        let actual = metadata(&result);
        assert_eq!(actual.rating, Some(4));
        assert_eq!(actual.label.as_deref(), Some("Red & <gold>"));
        assert_eq!(actual.tags, tags);
        let escaped = result.replace("$1", "&#36;&#x31;");
        assert_eq!(metadata(&escaped).tags, tags);
        assert_eq!(
            update(&result, 4, Some("Red & <gold>"), &tags).unwrap(),
            result
        );
    }

    #[test]
    fn replaces_and_removes_metadata_across_same_subject_descriptions() {
        let nested = "<f:item><rdf:Description rdf:about='' xmp:Label='nested'/></f:item>";
        let foreign = "<rdf:Description rdf:about='other' xmp:Rating='1' xmp:Label='foreign'><dc:subject><rdf:Bag><rdf:li>foreign tag</rdf:li></rdf:Bag></dc:subject></rdf:Description>";
        let source = format!(
            "<rdf:RDF xmlns:rdf='{RDF}' xmlns:xmp='{XMP}' xmlns:dc='{DC}' xmlns:f='urn:foreign'><rdf:Description rdf:about='' xmp:Rating='2'/><rdf:Description rdf:about='' xmp:Label='Red' f:keep='yes'><dc:subject><rdf:Bag><rdf:li>old</rdf:li></rdf:Bag></dc:subject>{nested}</rdf:Description><rdf:Description rdf:about=''><xmp:Rating>3</xmp:Rating><xmp:Label>Blue</xmp:Label><dc:subject><rdf:Bag><rdf:li>second</rdf:li></rdf:Bag></dc:subject></rdf:Description>{foreign}</rdf:RDF>"
        );
        assert_eq!(metadata(&source).tags, ["old", "second"]);
        for label in [Some("Gold & green"), None] {
            for tags in [vec!["new & tag".into()], Vec::new()] {
                let updated = update(&source, 5, label, &tags).unwrap();
                let actual = metadata(&updated);
                assert_eq!(actual.rating, Some(5));
                assert_eq!(actual.label.as_deref(), label);
                assert_eq!(actual.tags, tags);
                assert!(updated.contains(nested));
                assert!(updated.contains(foreign));
                assert!(updated.contains("f:keep='yes'"));
                assert_eq!(update(&updated, 5, label, &tags).unwrap(), updated);
            }
        }
    }

    #[test]
    fn scopes_image_metadata_by_decoded_rdf_subject() {
        let source = format!(
            "<r:RDF xmlns:r='{RDF}' xmlns:a='{XMP}' xmlns:d='{DC}'><r:Description r:about='photo&amp;one'/><r:Description r:about='photo&#38;one' a:Label='Red'><d:subject><r:Bag><r:li>old</r:li></r:Bag></d:subject></r:Description><r:Description r:about='other' a:Label='other'/></r:RDF>"
        );
        assert_eq!(metadata(&source).label.as_deref(), Some("Red"));
        let result = update(&source, 4, None, &[]).unwrap();
        assert_eq!(metadata(&result).rating, Some(4));
        assert_eq!(metadata(&result).label, None);
        assert!(metadata(&result).tags.is_empty());
        assert!(result.contains("r:about='other' a:Label='other'"));

        let anonymous = format!(
            "<r:RDF xmlns:r='{RDF}' xmlns:a='{XMP}'><r:Description a:Label='first'/><r:Description a:Label='second'/></r:RDF>"
        );
        let result = update(&anonymous, 3, None, &[]).unwrap();
        assert_eq!(metadata(&result).label, None);
        assert!(result.contains("a:Label='second'"));
    }

    #[test]
    fn preserves_foreign_and_nested_bytes_with_namespace_collisions() {
        let foreign = "<f:item id='opaque&amp;id'><![CDATA[<&>]]><rdf:Description xmlns:xmp='urn:foreign' xmp:Rating='99'><xmp:Label>keep</xmp:Label></rdf:Description></f:item>";
        let source = format!(
            "<r:RDF xmlns:r='{RDF}' xmlns:rdf='{RDF}' xmlns:xmp='urn:foreign' xmlns:f='urn:foreign'><r:Description f:attr='a&amp;b' xmp:Rating='88'>{foreign}<a:Rating xmlns:a='{XMP}'>2</a:Rating><d:subject xmlns:d='{DC}'><r:Bag><r:li>old &amp; tag</r:li></r:Bag></d:subject></r:Description></r:RDF>"
        );
        assert_eq!(metadata(&source).rating, Some(2));
        assert_eq!(metadata(&source).tags, ["old & tag"]);
        let result = update(&source, 5, None, &["new & tag".into()]).unwrap();
        assert!(result.contains(foreign));
        assert!(result.contains("f:attr='a&amp;b' xmp:Rating='88'"));
        assert_eq!(metadata(&result).rating, Some(5));
        assert_eq!(metadata(&result).tags, ["new & tag"]);
        assert!(!result.contains("<a:Rating"));
    }

    #[test]
    fn updates_self_closing_descriptions_with_and_without_children() {
        let source = format!("<rdf:RDF xmlns:rdf='{RDF}'><rdf:Description keep='yes'/></rdf:RDF>");
        for tags in [Vec::new(), vec!["one".into()]] {
            let updated = update(&source, -1, Some("Blue"), &tags).unwrap();
            assert!(updated.contains("keep='yes'"));
            assert!(updated.contains(&format!("xmlns:xmp=\"{XMP}\"")));
            assert_eq!(metadata(&updated).rating, Some(-1));
            assert_eq!(metadata(&updated).tags, tags);
        }
    }

    #[test]
    fn refuses_unsafe_or_malformed_documents() {
        for content in [
            "<!DOCTYPE root [<!ENTITY x SYSTEM 'file:///secret'>]><root>&x;</root>",
            "<!DOCTYPE",
        ] {
            assert!(matches!(validate(content), Err(Error::Unsafe(_))));
        }
        for content in [
            "<a>",
            "<a></b>",
            "<a/><b/>",
            "<a>&custom;</a>",
            "<a x='&custom;'/>",
            "<a>&#0;</a>",
            "<a x='&#0;'/>",
            "<a x='<bad>'/>",
            "<a><!--a--b--></a>",
            "<a>]]></a>",
        ] {
            assert!(
                matches!(validate(content), Err(Error::Malformed(_))),
                "{content}"
            );
        }
        assert!(validate(&format!("{}{}", "<a>".repeat(64), "</a>".repeat(64))).is_ok());
        assert!(matches!(
            validate(&format!("{}{}", "<a>".repeat(65), "</a>".repeat(65))),
            Err(Error::Unsafe(_))
        ));
        assert!(matches!(
            validate(&format!("<a>{}</a>", "<b/>".repeat(200_000))),
            Err(Error::Unsafe(_))
        ));
        assert!(matches!(
            validate(&" ".repeat(MAX_BYTES + 1)),
            Err(Error::Unsafe(_))
        ));
    }

    #[test]
    fn bounded_regular_file_reads_reject_sparse_oversize_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_bytes(dir.path()).is_err());
        let path = dir.path().join("large.xmp");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_BYTES as u64 + 1)
            .unwrap();
        assert!(read_bytes(&path).is_err());
        std::fs::write(&path, SKELETON).unwrap();
        assert_eq!(read(&path).unwrap(), SKELETON);
    }
}
