//! Answers read as Markdown: what each block and span says, hostile text, and text that is still
//! arriving.

use std::time::{Duration, Instant};

use super::{Block, Formatted, MAX_BLOCKS, MAX_CITE_CHARS, MAX_CITES, MAX_PARSED, MAX_SPANS, Span, UsedChip, citations, format, opens};

fn words(f: &Formatted) -> String {
    let span = |s: &[Span]| s.iter().map(|s| s.text.as_str()).collect::<String>();
    let mut out: Vec<String> = f
        .blocks
        .iter()
        .map(|b| match b {
            Block::Para(s) | Block::Quote(s) | Block::Heading { spans: s, .. } | Block::Item { spans: s, .. } => span(s),
            Block::Code(t) => t.clone(),
            Block::Rule => String::new(),
        })
        .collect();
    out.push(f.rest.clone());
    out.join("\n")
}

#[test]
fn headings_lists_emphasis_code_and_quotes_read_as_themselves() {
    let f = format(
        "# Title\n\nSome **bold**, *italic*, `code` and ~~gone~~.\n\n- one\n  - deep\n- two\n\n3. three\n4. four\n\n> said\n\n```\nlet a;\nlet b;\n```\n\n---\n",
        false,
    );
    let [title, para, one, deep, two, three, four, quote, code, rule] = f.blocks.as_slice() else { panic!("{:#?}", f.blocks) };
    assert!(matches!(title, Block::Heading { level: 1, spans } if spans[0].text == "Title"), "{title:?}");
    let Block::Para(spans) = para else { panic!("{para:?}") };
    assert!(spans.iter().any(|s| s.bold && s.text == "bold"), "{spans:?}");
    assert!(spans.iter().any(|s| s.italic && s.text == "italic"), "{spans:?}");
    assert!(spans.iter().any(|s| s.code && s.text == "code"), "{spans:?}");
    assert!(spans.iter().any(|s| s.strike && s.text == "gone"), "{spans:?}");
    assert!(matches!(one, Block::Item { marker, level: 0, .. } if marker == "•"), "{one:?}");
    assert!(matches!(deep, Block::Item { level: 1, .. }), "{deep:?}");
    assert!(matches!(two, Block::Item { level: 0, .. }), "{two:?}");
    assert!(matches!(three, Block::Item { marker, .. } if marker == "3."), "{three:?}");
    assert!(matches!(four, Block::Item { marker, .. } if marker == "4."), "{four:?}");
    assert!(matches!(quote, Block::Quote(s) if s[0].text == "said"), "{quote:?}");
    assert_eq!(code, &Block::Code("let a;\nlet b;".into()));
    assert_eq!(rule, &Block::Rule);
}

#[test]
fn a_link_keeps_its_address_and_only_web_addresses_open() {
    let f = format("[here](https://example.com/a) and [run](file:///bin/sh)", false);
    let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
    let linked: Vec<_> = spans.iter().filter_map(|s| s.link.as_deref().map(|l| (s.text.as_str(), l))).collect();
    assert_eq!(linked, [("here", "https://example.com/a"), ("run", "file:///bin/sh")]);
    assert!(opens("https://example.com/a") && opens("HTTP://example.com") && opens("http://é.com"));
    for address in ["file:///bin/sh", "javascript:alert(1)", "mailto:a@b.c", "wordcraft://x", "", "http:"] {
        assert!(!opens(address), "{address}");
    }
}

#[test]
fn a_picture_shows_its_description_and_nothing_is_loaded() {
    // A 1×1 PNG in the text: the parser makes it a picture, which an answer doesn't draw.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    let f = format(&format!("![a chart](data:image/png;base64,{png}) ![far](https://example.com/x.png)"), false);
    let shown = words(&f);
    assert!(shown.contains("a chart"), "{shown}");
    assert!(!shown.contains("iVBOR"), "{shown}");
}

#[test]
fn entities_cant_bring_back_what_hides_or_reorders_text() {
    let f = format("wollA&#x202E; &#xE0041;x", false);
    let shown = words(&f);
    assert!(!shown.contains('\u{202E}') && !shown.contains('\u{E0041}'), "{shown:?}");
    let f = format("[a](https://x.example/&#x202E;moc)", false);
    let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
    assert!(!spans[0].link.as_deref().unwrap_or_default().contains('\u{202E}'), "{spans:?}");
}

/// Every piece of Markdown that has to be read at once to be hard. The budget is a debug build's
/// on a busy machine: a release build reads each in a small part of it (a frame is about 16 ms).
#[test]
fn junk_reads_within_a_frame_budget_and_holds_to_the_limits() {
    const SIZE: usize = 256 << 10;
    let repeat = |s: &str| s.repeat(SIZE / s.len());
    let cases = [
        repeat("*"),
        repeat("* "),
        repeat("**a"),
        repeat("_a "),
        repeat("`"),
        repeat("`a"),
        repeat("["),
        repeat("[a]("),
        repeat("!["),
        repeat(">"),
        repeat("> "),
        repeat("- "),
        repeat("  - a\n"),
        repeat("- a\n"),
        repeat("1. a\n"),
        repeat("# a\n"),
        repeat("|a"),
        repeat("|a|\n|-|\n"),
        repeat("```\n"),
        format!("```\n{}", repeat("a\n")),
        repeat("&#x202E;"),
        repeat("\\"),
        repeat("é"),
        repeat("data:"),
        format!("[p]: data:image/png;base64,{}\n\n{}", "A".repeat(30 << 10), "![x][p] ".repeat(4 << 10)),
    ];
    for case in &cases {
        for streaming in [false, true] {
            let at = Instant::now();
            let f = format(case, streaming);
            let took = at.elapsed();
            let name: String = case.chars().take(12).collect();
            assert!(took < Duration::from_millis(1500), "{name:?} (streaming: {streaming}) took {took:?}");
            assert!(f.blocks.len() <= MAX_BLOCKS, "{name:?}: {} blocks", f.blocks.len());
        }
    }
}

#[test]
fn an_answer_past_the_limits_is_all_still_there_as_text() {
    let many: String = (0..2000).map(|n| format!("- item {n}\n")).collect();
    let f = format(&many, false);
    assert_eq!(f.blocks.len(), MAX_BLOCKS);
    assert!(f.rest.contains("item 1999"), "{}", f.rest.len());
    let long = format!("{}end of it", "word ".repeat(30_000));
    let f = format(&long, false);
    assert!(f.rest.ends_with("end of it"), "{}", f.rest.len());
}

#[test]
fn text_still_arriving_shows_no_marker_and_only_ever_grows() {
    let answer = "Some **bold words**, *italic ones*, `some code`, ~~gone~~ and [a link](https://example.com/page) end.";
    let mut before = String::new();
    for n in 0..=answer.len() {
        let shown = words(&format(&answer[..n], true));
        let shown = shown.trim_end();
        for marker in ['*', '`', '~', '[', ']'] {
            assert!(!shown.contains(marker), "{marker} in {shown:?} at {:?}", &answer[..n]);
        }
        assert!(shown.starts_with(before.trim_end()), "{shown:?} after {before:?}");
        before = shown.to_string();
    }
    assert_eq!(before, "Some bold words, italic ones, some code, gone and a link end.");
}

#[test]
fn a_finished_answer_is_read_as_it_is() {
    // Nothing is closed or held back once the turn has moved on.
    let f = format("a **b [c", false);
    assert_eq!(words(&f).trim_end(), "a **b [c");
}

#[test]
fn an_open_code_fence_stays_code_as_it_arrives() {
    let f = format("```\nlet **a", true);
    assert_eq!(f.blocks, [Block::Code("let **a".into())]);
}

#[test]
fn one_paragraph_holds_to_the_span_limit_too() {
    let f = format(&"*a* ".repeat(16_000), false);
    let spans: usize = f.blocks.iter().map(|b| if let Block::Para(s) = b { s.len() } else { 1 }).sum();
    assert!(spans <= MAX_SPANS, "{spans} spans");
    assert!(f.rest.contains('a'), "the words are still there");
}

#[test]
fn past_the_limit_nothing_comes_before_what_it_followed() {
    let items = "- item\n".repeat(MAX_BLOCKS - 1);
    let f = format(&format!("{items}\n```\nfirst\n```\n\nmiddle\n\n```\nlast\n```\n"), false);
    let at = |word: &str| words(&f).find(word).unwrap_or_else(|| panic!("{word} is gone"));
    assert!(at("first") < at("middle") && at("middle") < at("last"), "{:?}", f.rest);
    // A small block after one too big to draw goes after it too.
    let f = format(&format!("{}\n\nafter", "*a* ".repeat(16_000)), false);
    assert!(f.blocks.is_empty(), "{:?}", f.blocks.first());
    assert!(f.rest.trim_end().ends_with("after"));
}

#[test]
fn an_address_too_long_to_show_whole_is_not_a_link() {
    let f = format(&format!("[download](https://example.com/{})", "a".repeat(600)), false);
    let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
    assert_eq!(spans[0].text, "download");
    assert_eq!(spans[0].link, None, "cut, it could go somewhere else");
}

#[test]
fn triple_emphasis_closes_as_it_arrives() {
    assert_eq!(words(&format("***x***", true)).trim_end(), "x");
    assert_eq!(words(&format("___x___", true)).trim_end(), "x");
}

#[test]
fn only_a_real_closing_fence_ends_a_code_block_as_it_arrives() {
    let f = format("```\n```not-a-close\nx *a", true);
    assert_eq!(f.blocks, [Block::Code("```not-a-close\nx *a".into())]);
}

#[test]
fn a_link_with_parentheses_waits_for_its_whole_address() {
    assert_eq!(words(&format("See [x](https://e.test/a(b)", true)).trim_end(), "See");
    let f = format("See [x](https://e.test/a(b)) now", true);
    assert_eq!(words(&f).trim_end(), "See x now");
}

#[test]
fn a_character_across_the_read_limit_leaves_the_rest_formatted() {
    let f = format(&format!("# H\n{}é", "a".repeat(MAX_PARSED - 5)), false);
    assert!(matches!(&f.blocks[0], Block::Heading { .. }), "{:?}", f.blocks.first());
}

#[test]
fn a_list_may_start_at_zero() {
    let f = format("0. zero\n1. one\n2. two", false);
    let markers: Vec<&str> = f.blocks.iter().filter_map(|b| if let Block::Item { marker, .. } = b { Some(marker.as_str()) } else { None }).collect();
    assert_eq!(markers, ["0.", "1.", "2."]);
}

#[test]
fn a_table_past_a_document_s_limits_keeps_all_its_words() {
    let wide = format!("| {} |\n", (0..100).map(|n| format!("c{n}")).collect::<Vec<_>>().join(" | "));
    let f = format(&format!("{wide}|{}\n", "-|".repeat(100)), false);
    assert!(words(&f).contains("c99"), "{:?}", f.blocks);
    // Nor do words past the columns its header has go.
    let f = format("| a | b |\n|---|---|\n| c | d | hidden |\n", false);
    assert!(words(&f).contains("hidden"), "{f:?}");
    // One that fits still reads as a table.
    let f = format("| a | b |\n|---|---|\n| c | d |\n", false);
    assert!(!f.blocks.is_empty() && f.rest.is_empty(), "{f:?}");
}

#[test]
fn nested_and_escaped_tables_keep_their_words() {
    for text in ["> | a | b |\n> |---|---|\n> | c | d | extra |\n", "| a | b |\n|---|---|\n| c \\| d | e | hidden |\n"] {
        let formatted = format(text, false);
        let shown = words(&formatted);
        assert!(shown.contains("extra") || shown.contains("hidden"), "{formatted:?}");
    }
    let f = format("| a | b |\n|---|---|\n| c \\| d | e |\n", false);
    assert!(!f.blocks.is_empty() && f.rest.is_empty(), "{f:?}");
}

#[test]
fn prose_after_a_closed_code_block_is_read_on_its_own_as_it_arrives() {
    let f = format("```\na\n\nb\n```\nNext", true);
    assert_eq!(f.blocks, [Block::Code("a\n\nb".into()), Block::Para(vec![Span { text: "Next".into(), ..Span::default() }])]);
}

#[test]
fn a_bullet_list_ends_the_ordered_list_before_it() {
    let f = format("1. first\n\n- bullet\n\n1. again", false);
    let markers: Vec<&str> = f.blocks.iter().filter_map(|b| if let Block::Item { marker, .. } = b { Some(marker.as_str()) } else { None }).collect();
    assert_eq!(markers, ["1.", "•", "1."]);
}

#[test]
fn a_heading_in_a_list_keeps_its_place_in_the_list() {
    let f = format("1. # First\n2. Second", false);
    let items: Vec<(&str, &str, bool)> = f
        .blocks
        .iter()
        .filter_map(|b| if let Block::Item { marker, spans, .. } = b { Some((marker.as_str(), spans[0].text.as_str(), spans[0].bold)) } else { None })
        .collect();
    assert_eq!(items, [("1.", "First", true), ("2.", "Second", false)], "{:?}", f.blocks);
}

#[test]
fn what_can_t_carry_a_marker_keeps_its_place_in_the_list() {
    let markers = |f: &Formatted| -> Vec<String> {
        f.blocks.iter().filter_map(|b| if let Block::Item { marker, .. } = b { Some(marker.clone()) } else { None }).collect()
    };
    let f = format("1. ```\n   echo first\n   echo two\n   ```\n2. Second", false);
    assert_eq!(markers(&f), ["1.", "2."], "{:?}", f.blocks);
    assert!(f.blocks.contains(&Block::Code("echo first\necho two".into())), "{:?}", f.blocks);
    let f = format("1. first\n\n   ```\n   code\n   ```\n\n2. second", false);
    assert_eq!(markers(&f), ["1.", "2."], "{:?}", f.blocks);
    let f = format("1. first\n\n   more of it\n\n2. second", false);
    assert_eq!(markers(&f), ["1.", "2."], "{:?}", f.blocks);
    let f = format("1. ---\n2. second", false);
    assert_eq!(markers(&f), ["1.", "2."], "{:?}", f.blocks);
}

#[test]
fn a_table_ends_the_ordered_list_before_it() {
    let f = format("1. first\n\n| a | b |\n|---|---|\n| c | d |\n\n1. again", false);
    let markers: Vec<&str> = f.blocks.iter().filter_map(|b| if let Block::Item { marker, .. } = b { Some(marker.as_str()) } else { None }).collect();
    assert_eq!(markers, ["1.", "1."]);
}

#[test]
fn two_code_blocks_stay_two() {
    let f = format("```python\nprint(1)\n```\n\n```sh\necho done\n```\n", false);
    assert_eq!(f.blocks, [Block::Code("print(1)".into()), Block::Code("echo done".into())]);
    // With nothing between them, or arriving.
    let f = format("```\na\n```\n```\nb", true);
    assert_eq!(f.blocks, [Block::Code("a".into()), Block::Code("b".into())]);
    // One block's own blank line and lines stay one.
    let f = format("```\na\n\nb\n```\n", false);
    assert_eq!(f.blocks, [Block::Code("a\n\nb".into())]);
}

#[test]
fn no_embedded_picture_is_decoded_and_the_words_still_read() {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    let text = format!("[p]: data:image/png;base64,{png}\n\n![x][p] ![y](DATA:image/png;base64,{png})");
    let (flow, _) = super::parsed(text.into());
    let has_picture = flow.blocks.iter().any(|b| matches!(b, wordcraft_formats::model::FBlock::Para(p) if p.inlines.iter().any(|i| matches!(i, wordcraft_formats::model::Inline::Image(_)))));
    assert!(!has_picture, "{:?}", flow.blocks.len());
    // Words that say it read as they were.
    let f = format("The `data:` scheme, and data: more [a](https://example.com/data:x).", false);
    let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
    assert_eq!(spans.iter().map(|s| s.text.as_str()).collect::<String>(), "The data: scheme, and data: more a.");
    assert_eq!(spans.iter().find_map(|s| s.link.as_deref()), Some("https://example.com/data:x"));
}

#[test]
fn a_fence_four_spaces_in_doesn_t_close_or_open_one() {
    let f = format("```\na\n    ```\n```\nNext", true);
    let next = Block::Para(vec![Span { text: "Next".into(), ..Span::default() }]);
    assert_eq!(f.blocks, [Block::Code("a\n    ```".into()), next]);
}

#[test]
fn a_citation_becomes_a_chip_of_its_own_and_its_words_leave_the_text() {
    let f = format(r#"It **rained** [[cite: "the rain fell"]] that day [[cite:"all day"]]."#, false);
    assert_eq!(f.citations, ["the rain fell", "all day"]);
    let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
    let chips: Vec<usize> = spans.iter().filter_map(|s| s.cite).collect();
    assert_eq!(chips, [0, 1]);
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(text, "It rained  that day .");
    assert!(spans.iter().any(|s| s.bold && s.text == "rained"), "the words around it keep their format: {spans:?}");
}

#[test]
fn a_marker_not_closed_is_held_back_while_arriving_and_text_afterwards() {
    let open = r#"Said [[cite: "the ra"#;
    assert_eq!(words(&format(open, true)).trim_end(), "Said", "held back");
    assert!(format(open, true).citations.is_empty());
    assert!(words(&format(open, false)).contains("[[cite:"), "{:?}", format(open, false));
    // Though its words run over a line, where a `[` alone isn't held back.
    assert_eq!(words(&format("Said [[cite: \"the\nrain", true)).trim_end(), "Said");
    let whole = r#"Said [[cite: "the rain"]]"#;
    assert_eq!(words(&format(whole, true)).trim_end(), "Said");
    assert_eq!(format(whole, true).citations, ["the rain"]);
}

#[test]
fn a_marker_in_inline_code_is_no_chip() {
    let f = format("Write `[[cite: \"two three\"]]` then [[cite: \"real\"]].", false);
    assert_eq!(f.citations, ["real"], "{:?}", f.blocks);
    let spans: Vec<&Span> = f.blocks.iter().flat_map(|b| if let Block::Para(s) = b { s.as_slice() } else { &[] }).collect();
    assert_eq!(spans.iter().filter_map(|s| s.cite).collect::<Vec<_>>(), [0], "{spans:?}");
}

#[test]
fn markers_in_code_leave_the_limit_to_the_citations_that_show() {
    let code = r#"[[cite: "example"]] "#.repeat(MAX_CITES);
    let text = format!("```\n{code}\n```\n\nIt says [[cite: \"the words\"]].");
    let f = format(&text, false);
    assert_eq!(f.citations, ["the words"], "{:?}", f.blocks);
    assert_eq!(f.citations, citations(&text), "Details lists what the conversation shows");
    let cites: Vec<usize> =
        f.blocks.iter().flat_map(|b| if let Block::Para(spans) = b { spans.clone() } else { Vec::new() }).filter_map(|s| s.cite).collect();
    assert_eq!(cites, [0]);
}

#[test]
fn a_citation_holds_to_its_limits() {
    let long = format!(r#"a [[cite: "{}"]] b"#, "w".repeat(MAX_CITE_CHARS + 1));
    let f = format(&long, false);
    assert!(f.citations.is_empty() && words(&f).contains("[[cite:"), "a marker too long stays as text");
    let at_limit = format!(r#"[[cite: "{}"]]"#, "é".repeat(MAX_CITE_CHARS));
    assert_eq!(citations(&at_limit).len(), 1);

    let many = r#"x [[cite: "w"]] "#.repeat(MAX_CITES + 10);
    let f = format(&many, false);
    assert_eq!(f.citations.len(), MAX_CITES);
    assert!(!words(&f).contains("cite"), "past the limit a marker goes without a chip");
    assert_eq!(citations(r#"[[cite: "  "]]"#), Vec::<String>::new());
}

#[test]
fn what_an_answer_can_t_forge_or_lose() {
    // Its own use of the characters this reads with goes.
    let f = format("a\u{F8FD}0\u{F8FD} b", false);
    assert!(f.citations.is_empty() && !words(&f).contains('\u{F8FD}'), "{f:?}");
    let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
    assert!(spans.iter().all(|s| s.cite.is_none()), "it can't make a chip of its own: {spans:?}");
    // A citation's words can't hide or reorder anything.
    assert_eq!(citations("[[cite: \"x\u{202E}y\"]]"), ["xy"]);
    // In code it shows no chip, and leaves no trace.
    let f = format("```\ncode [[cite: \"w\"]] here\n```", false);
    assert_eq!(f.blocks, [Block::Code("code  here".into())]);
    // Past the limits the markers go too.
    let f = format(&format!("{}\nend [[cite: \"w\"]] of it", "word ".repeat(30_000)), false);
    assert!(f.rest.ends_with("end  of it"), "{}", f.rest.chars().rev().take(20).collect::<String>());
}

#[test]
fn a_placeholder_a_character_entity_makes_can_t_take_a_citation_s_place() {
    for forged in ["&#xF8FD;999&#xF8FD;", "&#xF8FD;0&#xF8FD;", "&#63741;0&#63741;", "&#XF8FD;0&#xf8fd;", "&#x&#xF8FD;F8FD;0&#x&#xF8FD;F8FD;"] {
        let f = format(&format!("{forged} Says [[cite: \"real\"]] that."), false);
        assert_eq!(f.citations, ["real"], "{forged}");
        let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
        let chip = spans.iter().position(|s| s.cite == Some(0));
        let says = spans.iter().position(|s| s.text.contains("Says"));
        assert!(chip.is_some() && says < chip, "{forged}: {spans:?}");
        assert_eq!(spans.iter().filter(|s| s.cite.is_some()).count(), 1, "{forged}: {spans:?}");
    }
    // Any other reference still reads as itself.
    assert_eq!(words(&format("a &#x41; b &amp; c", false)).trim_end(), "a A b & c");
}

#[test]
fn a_placeholder_a_character_entity_makes_can_t_add_a_chip() {
    let forged = format!("[[cite:\"w\"]] {}", "&#xF8FD;0&#xF8FD; ".repeat(70));
    let f = format(&forged, false);
    let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
    assert_eq!(spans.iter().filter(|s| s.cite.is_some()).count(), 1);
    assert!(!words(&f).contains('\u{F8FD}'), "{f:?}");
}

#[test]
fn a_placeholder_doesn_t_reach_an_address() {
    let f = format(r#"[go](https://example.com/[[cite:"w"]]x)"#, false);
    let Block::Para(spans) = &f.blocks[0] else { panic!("{f:?}") };
    assert_eq!(spans.iter().find_map(|s| s.link.as_deref()), Some("https://example.com/x"), "{spans:?}");
}

#[test]
fn a_marker_past_the_read_limit_or_across_it_is_still_a_marker() {
    let f = format(&format!("{} [[cite: \"w\"]]", "x".repeat(MAX_PARSED - 3)), false);
    assert!(!words(&f).contains("cite"), "{}", words(&f).len());
    let open = format!("{}\nend [[cite: \"unfinished", "word ".repeat(30_000));
    assert!(!format(&open, true).rest.contains("cite"), "held back while it arrives");
}

#[test]
fn markers_that_are_none_can_t_cost_more_than_a_frame() {
    // However many there are, the text costs one pass.
    let many = "[[cite:\"".repeat(32 << 10);
    let at = Instant::now();
    let f = format(&many, false);
    assert!(at.elapsed() < Duration::from_millis(1500), "{:?}", at.elapsed());
    assert!(f.citations.is_empty());
    let far = format!("[[cite:\"{}\"]]", "x".repeat(200 << 10));
    assert!(citations(&far).is_empty());
    // Nor as much as a transcript holds, which Details reads each frame.
    let transcript = format!("{}{}\"]]", "[[cite:\" ".repeat(400 << 10), "x".repeat(4 << 10));
    let at = Instant::now();
    assert!(citations(&transcript).is_empty(), "the one close is too far from every marker");
    assert!(at.elapsed() < Duration::from_millis(1500), "{:?}", at.elapsed());
}

#[test]
fn a_marker_in_code_doesn_t_cost_the_chips_after_it() {
    let f = format("```\n[[cite: \"example\"]]\n```\n\nSays [[cite: \"real words\"]] and [[cite: \"more\"]].", false);
    assert_eq!(f.citations, ["real words", "more"]);
    let listed = citations("```\n[[cite: \"example\"]]\n```\n\nSays [[cite: \"real words\"]] and [[cite: \"more\"]].");
    assert_eq!(listed, f.citations, "what Details lists is what shows");
    let chips: Vec<usize> = f.blocks.iter().flat_map(|b| if let Block::Para(s) = b { s.as_slice() } else { &[] }).filter_map(|s| s.cite).collect();
    assert_eq!(chips, [0, 1]);
}

fn chips(f: &Formatted) -> Vec<UsedChip> {
    let spans = f.blocks.iter().flat_map(|b| match b {
        Block::Para(s) | Block::Quote(s) | Block::Heading { spans: s, .. } | Block::Item { spans: s, .. } => s.as_slice(),
        Block::Code(_) | Block::Rule => &[],
    });
    spans.filter_map(|s| s.used.clone()).collect()
}

#[test]
fn a_preference_s_marker_reads_as_its_chip_in_place() {
    let f = format("Lists[[used: 2 m7]] and **bold[[used: 1 m1]]** too", false);
    assert_eq!(chips(&f), [UsedChip { number: 2, id: "m7".into() }, UsedChip { number: 1, id: "m1".into() }]);
    assert_eq!(words(&f).trim(), "Lists and bold too", "no text of their own");
}

#[test]
fn a_preference_s_marker_in_code_or_cut_off_is_no_chip() {
    let f = format("```\n[[used: 1 m1]]\n```\n\nand `[[used: 2 m2]]`", false);
    assert!(chips(&f).is_empty(), "{f:?}");
    assert!(!words(&f).contains("used"), "{f:?}");
    for text in ["[[used: m1]]", "[[used: 1", "[[used: x m1]]"] {
        let f = format(text, false);
        assert!(chips(&f).is_empty(), "{text}: {f:?}");
        assert_eq!(words(&f).trim(), text);
    }
}

#[test]
fn false_markers_read_within_a_frame_budget() {
    let text = "[[used: ".repeat(30_000);
    let start = Instant::now();
    let _ = format(&text, false);
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
}
