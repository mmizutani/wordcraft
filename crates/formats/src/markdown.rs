//! Markdown import and export via `craft-markdown`.

use wordcraft_doc::{Block, Document, SectionProps};

pub use craft_markdown::{Refs, escape, parse, parse_inlines};

use crate::{from_shared, shared_section, to_shared};

/// Parse for a reader that must preserve words when document table limits discard cells.
pub fn parse_reporting_cuts(text: &str) -> (crate::model::Flow, bool) {
    crate::model::begin_import();
    let flow = parse(text);
    let narrowest = flow
        .blocks
        .iter()
        .filter_map(|block| match block {
            crate::model::FBlock::Table(table) => table.rows.first().map(Vec::len),
            _ => None,
        })
        .min();
    // shortcut: mixed-width tables may show as plain text; use precise reporting when the shared parser exposes it.
    let extra_cells = narrowest.is_some_and(|cols| text.lines().filter(|line| line.contains('|')).any(|line| row_width(line) > cols));
    let cut = crate::model::Dropped::TableCells.reported() || extra_cells;
    (flow, cut)
}

fn row_width(line: &str) -> usize {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = match line.strip_suffix('|') {
        Some(before) if before.chars().rev().take_while(|c| *c == '\\').count() % 2 == 0 => before,
        _ => line,
    };
    let mut cells = 1usize;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '|' => cells += 1,
            _ => {}
        }
    }
    cells
}

pub fn import(text: &str) -> Result<Document, String> {
    from_shared(craft_markdown::import(text))
}

pub fn import_on(text: &str, page: &SectionProps) -> Result<Document, String> {
    from_shared(craft_markdown::import_on(text, &shared_section(page)?))
}

/// [`import_on`] returning the document and the 0-based starting line of each top-level block.
pub fn import_on_with_lines(text: &str, page: &SectionProps) -> Result<(Document, Vec<usize>), String> {
    let doc = import_on(text, page)?;
    let src_lines: Vec<&str> = text.strip_prefix('\u{FEFF}').unwrap_or(text).lines().collect();
    let mut out = Vec::with_capacity(doc.body.len());
    let mut cursor = 0usize;
    for block in &doc.body {
        let needle = match block.as_ref() {
            Block::Para(p) => p.text.split_whitespace().next().unwrap_or(""),
            Block::Table(t) => t
                .rows
                .first()
                .and_then(|r| r.cells.first())
                .and_then(|c| c.blocks.first())
                .and_then(|b| match b.as_ref() {
                    Block::Para(p) => p.text.split_whitespace().next(),
                    _ => None,
                })
                .unwrap_or(""),
        };
        let mut found = cursor;
        if !needle.is_empty() {
            if let Some(rel) = src_lines[cursor..].iter().position(|l| l.contains(needle)) {
                found = cursor + rel;
                cursor = found + 1;
                if matches!(block.as_ref(), Block::Table(_)) {
                    while src_lines.get(cursor).is_some_and(|l| l.trim_start().starts_with('|')) {
                        cursor += 1;
                    }
                }
            }
        } else if cursor >= src_lines.len() {
            found = src_lines.len();
        } else if let Some(rel) = src_lines[cursor..].iter().position(|l| !l.trim().is_empty()) {
            found = cursor + rel;
            cursor = found + 1;
        }
        out.push(found.min(src_lines.len()));
    }
    Ok((doc, out))
}

pub fn export(doc: &Document) -> Result<String, String> {
    Ok(craft_markdown::export(&to_shared(doc)?))
}
