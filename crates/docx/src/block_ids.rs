//! WordCraft block identity metadata around the shared DOCX codec. The shared model
//! has no block IDs, and existing files use Word paragraph IDs and an ignorable extension.

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Read, Write};

use craft_opc::Rels;
use craft_xml::Local;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use wordcraft_doc::para::NoteKind;
use wordcraft_doc::{Block, BlockId, Document, InlineObject, PartKind, StoryRef};

use crate::DocxError;

const BODY: &str = "word/document.xml";
const COMMENTS: &str = "word/comments.xml";
const WC: &str = "urn:wordcraft:docx:2026";
const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const W: &[u8] = b"http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const STRICT_W: &[u8] = b"http://purl.oclc.org/ooxml/wordprocessingml/main";
const MAX_PART: u64 = 128 << 20;
const MAX_BLOCKS: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Story {
    Body,
    Comment(u32),
    Part(u32),
}

enum Scope {
    Single(Story),
    Comments,
    Notes { tag: &'static [u8], parts: Vec<u32> },
}

struct Tag {
    first: usize,
    last: usize,
    paragraph: bool,
    full: BlockId,
    short: Option<u32>,
}

type StoryTags = BTreeMap<Story, Vec<Tag>>;

/// Only apply IDs when the codec produced the same sequence of block kinds for a story.
fn matching(tags: &[Tag], blocks: &[(usize, bool, BlockId)]) -> bool {
    tags.len() == blocks.len() && tags.iter().zip(blocks).all(|(tag, (_, paragraph, _))| tag.paragraph == *paragraph)
}

fn stories(doc: &Document) -> BTreeMap<Story, Vec<(usize, bool, BlockId)>> {
    let comments: BTreeMap<_, _> = doc.comments.iter().map(|(&id, c)| (c.part, id)).collect();
    let mut out = BTreeMap::<_, Vec<_>>::new();
    let mut index = 0;
    doc.each_block(&mut |which, _, block| {
        let which = match which {
            StoryRef::Body => Some(Story::Body),
            StoryRef::Part(part) => Some(comments.get(&part).copied().map_or(Story::Part(part), Story::Comment)),
        };
        if let Some(which) = which {
            out.entry(which).or_default().push((index, matches!(block.as_ref(), Block::Para(_)), block.id()));
        }
        index += 1;
    });
    out
}

fn hex(value: &[u8], max: usize) -> Option<u64> {
    if value.is_empty() || value.len() > max || !value.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(value).ok()?, 16).ok().filter(|&n| n != 0)
}

fn scan(xml: &[u8], scope: &Scope) -> Result<((usize, usize), StoryTags), DocxError> {
    let mut reader = quick_xml::reader::NsReader::from_reader(xml);
    let mut out = BTreeMap::<_, Vec<_>>::new();
    let mut root = None;
    let mut active = match scope {
        Scope::Single(story) => Some(*story),
        _ => None,
    };
    let mut next_note = 0;
    let mut text_boxes = 0usize;
    let mut count = 0;
    loop {
        let first = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|e| DocxError::Xml(e.to_string()))?;
        let last = reader.buffer_position() as usize;
        match event {
            Event::Eof => break,
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let start = matches!(event, Event::Start(_));
                root.get_or_insert((first, last));
                let (ns, local) = reader.resolver().resolve_element(tag.name());
                if !matches!(&ns, ResolveResult::Bound(ns) if [W, STRICT_W].contains(&ns.as_ref())) {
                    continue;
                }
                let local = local.as_ref();
                if local == b"txbxContent" && start {
                    text_boxes += 1;
                }
                if text_boxes != 0 {
                    continue;
                }
                let attr = |namespace: &[u8], name: &[u8]| {
                    tag.attributes().filter_map(Result::ok).find_map(|a| {
                        let (ns, local) = reader.resolver().resolve_attribute(a.key);
                        (matches!(ns, ResolveResult::Bound(ns) if ns.as_ref() == namespace) && local.as_ref() == name).then_some(a.value)
                    })
                };
                match scope {
                    Scope::Comments if local == b"comment" && start => {
                        active = attr(W, b"id")
                            .or_else(|| attr(STRICT_W, b"id"))
                            .and_then(|s| std::str::from_utf8(&s).ok()?.parse().ok())
                            .map(Story::Comment);
                    }
                    Scope::Notes { tag, parts } if local == *tag => {
                        let kind = attr(W, b"type").or_else(|| attr(STRICT_W, b"type"));
                        let id = attr(W, b"id").or_else(|| attr(STRICT_W, b"id")).and_then(|s| std::str::from_utf8(&s).ok()?.parse::<i64>().ok());
                        if kind.is_none_or(|kind| kind.as_ref() == b"normal") && id.is_some() {
                            active = start.then(|| parts.get(next_note).copied()).flatten().map(Story::Part);
                            next_note += 1;
                        }
                    }
                    _ => {}
                }
                if matches!(local, b"p" | b"tbl")
                    && let Some(story) = active
                {
                    count += 1;
                    if count > MAX_BLOCKS {
                        return Err(DocxError::Limit("block ID entries".into()));
                    }
                    let paragraph = local == b"p";
                    let full = attr(WC.as_bytes(), b"blockId").and_then(|s| hex(&s, 16)).map_or(BlockId::UNSET, BlockId::from_bits);
                    let short = paragraph.then(|| attr(W14.as_bytes(), b"paraId").and_then(|s| hex(&s, 8)).map(|n| n as u32)).flatten();
                    out.entry(story).or_default().push(Tag { first, last, paragraph, full, short });
                }
            }
            Event::End(tag) => {
                let (ns, local) = reader.resolver().resolve_element(tag.name());
                if matches!(&ns, ResolveResult::Bound(ns) if [W, STRICT_W].contains(&ns.as_ref())) {
                    match local.as_ref() {
                        b"txbxContent" => text_boxes = text_boxes.saturating_sub(1),
                        b"comment" if matches!(scope, Scope::Comments) => active = None,
                        local if matches!(scope, Scope::Notes { tag, .. } if *tag == local) => active = None,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if matches!(scope, Scope::Notes { parts, .. } if next_note != parts.len()) {
        out.clear();
    }
    Ok((root.unwrap_or_default(), out))
}

fn zip_error(e: impl std::fmt::Display) -> DocxError {
    DocxError::Zip(e.to_string())
}

fn xml_part<R: Read>(file: R, len: u64) -> Result<Vec<u8>, DocxError> {
    if len > MAX_PART {
        return Err(DocxError::Limit("block ID XML part".into()));
    }
    let mut xml = Vec::new();
    file.take(MAX_PART + 1).read_to_end(&mut xml).map_err(zip_error)?;
    if xml.len() as u64 > MAX_PART {
        return Err(DocxError::Limit("block ID XML part".into()));
    }
    Ok(xml)
}

type Archive<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn read_part(archive: &mut Archive<'_>, part: &str) -> Result<Option<Vec<u8>>, DocxError> {
    let Ok(file) = archive.by_name(part) else { return Ok(None) };
    let len = file.size();
    xml_part(file, len).map(Some)
}

fn relationships(archive: &mut Archive<'_>, part: &str) -> Rels {
    let name = craft_opc::rels_path(part);
    read_part(archive, &name).ok().flatten().map_or_else(Rels::default, |xml| Rels::parse(&xml, part))
}

fn header_footer_parts(body: &[u8], rels: &Rels, doc: &Document, selected: &mut BTreeMap<String, Scope>) {
    if rels.first("header").is_none() && rels.first("footer").is_none() {
        return;
    }
    let Ok(root) = craft_xml::Options::local().parse(body) else { return };
    let Some(body) = root.child(Local("body")) else { return };
    let xml_sections = body.children(Local("p")).filter_map(|p| p.child(Local("pPr"))?.child(Local("sectPr")));
    let xml_sections: Vec<_> = xml_sections.chain(body.child(Local("sectPr"))).collect();
    let doc_sections = doc.sections();
    if xml_sections.len() != doc_sections.len() {
        return;
    }
    for (xml, (_, section)) in xml_sections.into_iter().zip(doc_sections) {
        for (tag, kind, set) in [("headerReference", "header", &section.headers), ("footerReference", "footer", &section.footers)] {
            for r in xml.children(Local(tag)) {
                let part = match r.attr_local("type") {
                    Some("first") => set.first,
                    Some("even") => set.even,
                    Some("default") => set.default,
                    _ => None,
                };
                if let (Some(part), Some(rel)) = (part, r.attr_local("id").and_then(|id| rels.by_id(id)))
                    && !rel.external
                    && rel.kind() == kind
                {
                    selected.entry(rel.target.clone()).or_insert(Scope::Single(Story::Part(part)));
                }
            }
        }
    }
}

/// The writer numbers the notes by first reference. The reader makes their
/// stories in file order. An unmatched note part is left to the shared codec.
fn note_parts(doc: &Document, part_kind: PartKind, note_kind: NoteKind, writing: bool) -> Vec<u32> {
    let ids: Vec<_> = doc.parts.iter().filter_map(|(&id, p)| (p.kind == part_kind).then_some(id)).collect();
    if !writing || ids.is_empty() {
        return ids;
    }
    let mut seen = HashSet::new();
    let mut references = Vec::new();
    doc.each_block(&mut |story, _, b| {
        if story == StoryRef::Body
            && let Some(p) = b.as_para()
        {
            for obj in &p.objects {
                if let InlineObject::NoteRef { kind, id, .. } = obj
                    && *kind == note_kind
                    && seen.insert(*id)
                {
                    references.push(*id);
                }
            }
        }
    });
    if ids.len() != references.len() || !ids.iter().all(|id| seen.contains(id)) {
        return Vec::new();
    }
    references
}

struct StoryParts {
    main: String,
    body: Option<Vec<u8>>,
    names: BTreeMap<String, Scope>,
}

fn parts(archive: &mut Archive<'_>, doc: &Document, writing: bool) -> Result<StoryParts, DocxError> {
    let root = relationships(archive, "");
    let main = root.first("officeDocument").filter(|r| !r.external).map_or(BODY, |r| r.target.as_str());
    let body = read_part(archive, main)?;
    let rels = relationships(archive, main);
    let mut selected = BTreeMap::new();
    let comments = rels.first("comments").filter(|r| !r.external).map_or(COMMENTS, |r| r.target.as_str());
    if !doc.comments.is_empty() {
        selected.insert(comments.to_owned(), Scope::Comments);
    }
    if let Some(xml) = &body {
        header_footer_parts(xml, &rels, doc, &mut selected);
    }
    for (kind, tag, part, note) in [
        ("footnotes", b"footnote".as_slice(), PartKind::Footnote, NoteKind::Footnote),
        ("endnotes", b"endnote".as_slice(), PartKind::Endnote, NoteKind::Endnote),
    ] {
        if let Some(rel) = rels.first(kind).filter(|rel| !rel.external) {
            let parts = note_parts(doc, part, note, writing);
            if !parts.is_empty() {
                selected.insert(rel.target.clone(), Scope::Notes { tag, parts });
            }
        }
    }
    selected.insert(main.to_owned(), Scope::Single(Story::Body));
    Ok(StoryParts { main: main.to_owned(), body, names: selected })
}

pub(super) fn read(bytes: &[u8], doc: &mut Document) -> Result<(), DocxError> {
    // The shared reader has already opened this package and enforced its archive limits.
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(zip_error)?;
    let blocks = stories(doc);
    let mut ids = doc.block_ids();
    let mut changed = false;
    let Ok(StoryParts { main, mut body, names }) = parts(&mut archive, doc, false) else { return Ok(()) };
    for (name, story) in names {
        let xml = if name == main { body.take() } else { read_part(&mut archive, &name).ok().flatten() };
        let Some(xml) = xml else { continue };
        if !xml.windows(6).any(|w| w == b"paraId") && !xml.windows(7).any(|w| w == b"blockId") {
            continue;
        }
        let Ok((_, tags)) = scan(&xml, &story) else { continue };
        for (story, tags) in tags {
            if let Some(blocks) = blocks.get(&story).filter(|blocks| matching(&tags, blocks)) {
                for (tag, (index, _, _)) in tags.iter().zip(blocks) {
                    let id = if tag.full.is_set() { tag.full } else { BlockId::from_bits(u64::from(tag.short.unwrap_or_default())) };
                    if id.is_set()
                        && let Some(saved) = ids.get_mut(*index)
                    {
                        *saved = id;
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        doc.set_block_ids(&ids).map_err(|e| DocxError::Xml(e.to_string()))?;
    }
    Ok(())
}

fn update_root(root: &[u8]) -> Vec<u8> {
    let mut reader = quick_xml::Reader::from_reader(root);
    let Ok(Event::Start(tag)) = reader.read_event() else { return root.to_vec() };
    let name = tag.name();
    let Ok(name) = std::str::from_utf8(name.as_ref()) else { return root.to_vec() };
    let mut new = BytesStart::new(name);
    for attr in tag.attributes().filter_map(Result::ok) {
        if attr.key.as_ref() != b"mc:Ignorable" {
            new.push_attribute(attr);
        }
    }
    let ignorable =
        tag.try_get_attribute("mc:Ignorable").ok().flatten().and_then(|a| String::from_utf8(a.value.into_owned()).ok()).unwrap_or_default();
    let ignorable = format!("{ignorable} wc").trim().to_owned();
    new.push_attribute(("xmlns:wc", WC));
    new.push_attribute(("mc:Ignorable", ignorable.as_str()));
    let mut out = quick_xml::Writer::new(Vec::new());
    if out.write_event(Event::Start(new)).is_err() {
        return root.to_vec();
    }
    out.into_inner()
}

fn append_attributes(tag: &[u8], attrs: &str, into: &mut Vec<u8>) {
    let suffix = if tag.ends_with(b"/>") { b"/>".as_slice() } else { b">".as_slice() };
    let end = tag.len().saturating_sub(suffix.len());
    into.extend(tag.get(..end).unwrap_or_default());
    into.extend(attrs.as_bytes());
    into.extend(suffix);
}

/// The shared writer assigns paragraph IDs used by comment relationships. Keep
/// those values and allocate IDs only where the writer has left one out.
pub(super) fn write(bytes: Vec<u8>, doc: &Document) -> Result<Vec<u8>, DocxError> {
    let blocks = stories(doc);
    if !blocks.values().flatten().any(|(_, _, id)| id.is_set()) {
        return Ok(bytes);
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).map_err(zip_error)?;
    let mut occupied = HashSet::new();
    let StoryParts { main, mut body, names } = parts(&mut archive, doc, true)?;
    let mut scanned = BTreeMap::new();
    for (name, story) in names {
        let xml = if name == main { body.take() } else { read_part(&mut archive, &name)? };
        let Some(xml) = xml else { continue };
        let (root, tags) = scan(&xml, &story)?;
        occupied.extend(tags.values().flatten().filter_map(|tag| tag.short));
        scanned.insert(name, (xml, root, tags));
    }
    let mut fresh = (1..=0x7fff_ffff).rev();
    let mut changed = BTreeMap::new();
    for (name, (xml, (root_first, root_last), tags)) in scanned {
        let mut attrs = Vec::new();
        for (story, tags) in tags {
            let Some(blocks) = blocks.get(&story).filter(|blocks| matching(&tags, blocks)) else { continue };
            for (tag, (_, _, id)) in tags.iter().zip(blocks) {
                if !id.is_set() {
                    continue;
                }
                let mut extra = String::new();
                let short = if tag.paragraph {
                    if let Some(n) = tag.short {
                        Some(n)
                    } else {
                        let fit = u32::try_from(id.bits()).ok().filter(|n| *n < 0x8000_0000 && occupied.insert(*n));
                        let n = fit.or_else(|| fresh.find(|n| occupied.insert(*n)));
                        if let Some(n) = n {
                            extra.push_str(&format!(r#" w14:paraId="{n:08X}" w14:textId="77777777""#));
                        }
                        n
                    }
                } else {
                    None
                };
                if short.map(u64::from) != Some(id.bits()) {
                    extra.push_str(&format!(r#" wc:blockId="{id}""#));
                }
                if !extra.is_empty() {
                    attrs.push((tag.first, tag.last, extra));
                }
            }
        }
        if attrs.is_empty() {
            continue;
        }
        attrs.sort_by_key(|(first, _, _)| *first);
        let mut edited = Vec::with_capacity(xml.len());
        edited.extend(xml.get(..root_first).unwrap_or_default());
        edited.extend(update_root(xml.get(root_first..root_last).unwrap_or_default()));
        let mut at = root_last;
        for (first, last, extra) in attrs {
            edited.extend(xml.get(at..first).unwrap_or_default());
            append_attributes(xml.get(first..last).unwrap_or_default(), &extra, &mut edited);
            at = last;
        }
        edited.extend(xml.get(at..).unwrap_or_default());
        changed.insert(name, edited);
    }
    if changed.is_empty() {
        return Ok(bytes);
    }
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(zip_error)?;
        if let Some(xml) = changed.get(entry.name()) {
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            writer.start_file(entry.name(), options).map_err(zip_error)?;
            writer.write_all(xml).map_err(zip_error)?;
        } else {
            writer.raw_copy_file(entry).map_err(zip_error)?;
        }
    }
    writer.finish().map(Cursor::into_inner).map_err(zip_error)
}
