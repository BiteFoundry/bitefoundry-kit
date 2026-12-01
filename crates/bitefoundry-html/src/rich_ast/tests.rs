//! Comprehensive unit tests for `bitefoundry_html::rich_ast`.

use std::sync::Arc;

use scraper::{ElementRef, Html};

use super::*;

#[test]
fn html_parses_headings_lists_code_links_quotes_and_styles() {
    let html = r#"
        <h2>Release <b>Notes</b></h2>
        <p>Check <a href="https://example.com/docs"><em>the</em> <code>API</code></a> &amp; <s>old</s> <u>new</u>.</p>
        <blockquote><p>First quoted line</p><p>Second quoted line</p></blockquote>
        <pre><code class="language-rust">fn main() { println!("hi"); }</code></pre>
        <ul>
            <li>Alpha
                <ul><li>Nested bullet</li></ul>
            </li>
            <li>Beta</li>
        </ul>
        <ol start="3">
            <li>Third</li>
            <li>Fourth</li>
        </ol>
        <hr>
        <img src="cid:<diagram@example.com>">
    "#;

    let blocks = parse_html_to_blocks(html);
    assert!(matches!(blocks[0], RichBlock::Heading { level: 2, .. }));
    assert_eq!(blocks_to_plain(&blocks[..1]), "Release Notes");

    match &blocks[1] {
        RichBlock::Paragraph(spans) => {
            assert!(spans.iter().any(|s| {
                s.text.contains("the")
                    && s.style.is_italic()
                    && s.style.is_link()
                    && s.href.as_deref() == Some("https://example.com/docs")
            }));
            assert!(spans.iter().any(|s| s.text == "API" && s.style.is_code()));
            assert!(spans.iter().any(|s| s.text == "old" && s.style.is_strike()));
            assert!(spans
                .iter()
                .any(|s| s.text == "new" && s.style.is_underline()));
        }
        other => panic!("expected paragraph, got {other:?}"),
    }

    assert_eq!(
        blocks[2],
        RichBlock::Quote(vec![RichSpan::plain(
            "First quoted line\nSecond quoted line"
        )])
    );
    assert_eq!(
        blocks[3],
        RichBlock::CodeBlock {
            lang: Some("rust".to_string()),
            code: r#"fn main() { println!("hi"); }"#.to_string(),
        }
    );

    match &blocks[4] {
        RichBlock::BulletList(items) => {
            assert_eq!(items.len(), 3);
            assert_eq!(items[0].depth, 0);
            assert_eq!(spans_to_plain(&items[0].spans), "Alpha");
            assert_eq!(items[1].depth, 1);
            assert_eq!(spans_to_plain(&items[1].spans), "Nested bullet");
            assert_eq!(items[2].depth, 0);
            assert_eq!(spans_to_plain(&items[2].spans), "Beta");
        }
        other => panic!("expected bullet list, got {other:?}"),
    }

    match &blocks[5] {
        RichBlock::OrderedList { start, items } => {
            assert_eq!(*start, 3);
            assert_eq!(items.len(), 2);
            assert_eq!(spans_to_plain(&items[0].spans), "Third");
            assert_eq!(spans_to_plain(&items[1].spans), "Fourth");
        }
        other => panic!("expected ordered list, got {other:?}"),
    }

    assert!(matches!(blocks[6], RichBlock::Divider));
    assert_eq!(
        blocks[7],
        RichBlock::InlineImageChip {
            src: "cid:<diagram@example.com>".to_string(),
            content_id: Some("diagram@example.com".to_string()),
            index: 0,
        }
    );
}

#[test]
fn html_strips_noise_tags_and_display_none_variants() {
    let html = r#"
        <head><title>Hidden Title</title><meta charset="utf-8"><style>.a { color: red; }</style></head>
        <script>alert("xss")</script>
        <noscript>enable js</noscript>
        <template>tpl-secret</template>
        <xml><o:p>office-meta</o:p></xml>
        <svg><desc>svg-desc</desc><rect width="10" height="10"/></svg>
        <canvas>canvas-fallback</canvas>
        <div style="color: blue; display: none !important;">hidden-important</div>
        <span style="DISPLAY:NONE">hidden-upper</span>
        <p>Visible content<o:p>ignored-office</o:p></p>
    "#;
    let blocks = parse_html_to_blocks(html);
    let plain = blocks_to_plain(&blocks);
    assert_eq!(plain, "Visible content");
    assert!(is_ignored_noise_tag("SCRIPT"));
    assert!(is_ignored_noise_tag("o:p"));
    assert!(!is_ignored_noise_tag("p"));
}

#[test]
fn table_linearizer_flattens_layout_tables_and_keeps_data_tables() {
    let html = r#"
        <table role="presentation">
            <tr><td><h1>Newsletter</h1></td></tr>
            <tr><td>
                <table>
                    <tr><td>
                        <p>Summary paragraph</p>
                        <table>
                            <caption>Service Health</caption>
                            <thead><tr><th>Service</th><th>Status</th></tr></thead>
                            <tbody>
                                <tr><td>Mail</td><td>Healthy</td></tr>
                                <tr><td>Chat</td><td>Degraded</td></tr>
                            </tbody>
                        </table>
                    </td></tr>
                </table>
            </td></tr>
        </table>
    "#;
    let blocks = parse_html_to_blocks(html);
    assert!(matches!(blocks[0], RichBlock::Heading { level: 1, .. }));
    assert_eq!(blocks_to_plain(&blocks[1..2]), "Summary paragraph");
    assert_eq!(blocks_to_plain(&blocks[2..3]), "Service Health");
    match &blocks[3] {
        RichBlock::Table(table) => {
            assert_eq!(table.headers.len(), 2);
            assert_eq!(spans_to_plain(&table.headers[0]), "Service");
            assert_eq!(spans_to_plain(&table.headers[1]), "Status");
            assert_eq!(table.rows.len(), 2);
            assert_eq!(spans_to_plain(&table.rows[0][0]), "Mail");
            assert_eq!(spans_to_plain(&table.rows[1][1]), "Degraded");
        }
        other => panic!("expected data table, got {other:?}"),
    }

    // Verify helper predicates directly
    let nested_doc =
        Html::parse_fragment("<table><tr><td><table><tr><td>x</td></tr></table></td></tr></table>");
    let outer = nested_doc
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .find(|el| el.value().name() == "table")
        .unwrap();
    assert!(has_nested_table(outer));
    assert!(should_linearize_table(outer));

    let data_doc = Html::parse_fragment(
        "<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>",
    );
    let data_tbl = data_doc
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .find(|el| el.value().name() == "table")
        .unwrap();
    assert!(!has_nested_table(data_tbl));
    assert!(!should_linearize_table(data_tbl));
}

#[test]
fn detect_code_lang_supports_attr_and_class_hints() {
    assert_eq!(
        lang_from_class(Some("hljs language-typescript")),
        Some("typescript".to_string())
    );
    assert_eq!(lang_from_class(Some("lang-py")), Some("py".to_string()));
    assert_eq!(lang_from_class(Some("plain")), None);

    let html = r#"<pre data-lang="sql">SELECT 1;</pre>"#;
    let blocks = parse_html_to_blocks(html);
    assert_eq!(
        blocks,
        vec![RichBlock::CodeBlock {
            lang: Some("sql".to_string()),
            code: "SELECT 1;".to_string(),
        }]
    );
}

#[test]
fn html_parse_cache_hits_promotes_lru_and_evicts() {
    let mut cache: HtmlParseCache = HtmlParseCache::default();
    assert_eq!(cache.capacity(), DEFAULT_CACHE_CAPACITY);

    for i in 0..DEFAULT_CACHE_CAPACITY {
        let key = (i as u64, 1);
        cache.insert(
            key,
            Arc::from(vec![RichBlock::Paragraph(vec![RichSpan::plain(format!(
                "m{i}"
            ))])]),
        );
    }
    assert_eq!(cache.len(), DEFAULT_CACHE_CAPACITY);

    // Promote key 0 to MRU so key 1 is evicted next.
    assert!(cache.get(&(0, 1)).is_some());
    cache.insert((999_999, 1), Arc::from(Vec::new()));
    assert_eq!(cache.len(), DEFAULT_CACHE_CAPACITY);
    assert!(cache.get(&(0, 1)).is_some());
    assert!(cache.get(&(1, 1)).is_none());

    // Distinct options fingerprint produces a distinct cache key for identical HTML.
    let k_a = compute_cache_key("<p>hello</p>", 1);
    let k_b = compute_cache_key("<p>hello</p>", 2);
    assert_ne!(k_a, k_b);

    // Oversized HTML bypasses cache storage.
    let mut small = HtmlParseCache::<()>::new(4);
    let mut parses = 0usize;
    let big = "<p>".to_string() + &"a".repeat(128) + "</p>";
    let _ = small.get_or_parse(&big, 0, 64, || {
        parses += 1;
        parse_html_to_blocks(&big)
    });
    let _ = small.get_or_parse(&big, 0, 64, || {
        parses += 1;
        parse_html_to_blocks(&big)
    });
    assert_eq!(parses, 2);
    assert!(small.is_empty());
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TestExt {
    Card { title: String },
    QuotedHistory(Vec<RichBlock<TestExt>>),
}

struct TestAppHooks {
    in_history: bool,
    history_blocks: Vec<RichBlock<TestExt>>,
}

impl HtmlIngressHooks<TestExt> for TestAppHooks {
    fn on_element(
        &mut self,
        el_ref: ElementRef<'_>,
        style: TextStyleFlags,
        href: Option<&str>,
        sink: &mut HtmlEmitSink<TestExt>,
    ) -> HookDecision {
        let el = el_ref.value();
        if !self.in_history && el.attr("id") == Some("divRplyFwdMsg") {
            if let Some(p) = sink.take_paragraph() {
                sink.push_block(p);
            }
            self.in_history = true;
            return HookDecision::Continue;
        }
        match el.name() {
            "at" => {
                let raw = collect_raw_text(el_ref);
                let name = raw.trim();
                if !name.is_empty() {
                    sink.push_raw_span(&format!("@{name}"), style | TextStyleFlags::MENTION, href);
                }
                HookDecision::Handled
            }
            "attachment" => {
                if let Some(p) = sink.take_paragraph() {
                    if let Some(b) = self.on_block(p) {
                        sink.push_block(b);
                    }
                }
                let title = el.attr("title").unwrap_or("Card").to_string();
                if let Some(b) = self.on_block(RichBlock::Custom(TestExt::Card { title })) {
                    sink.push_block(b);
                }
                HookDecision::Handled
            }
            "img" if el.attr("width") == Some("1") && el.attr("height") == Some("1") => {
                HookDecision::Handled
            }
            _ => HookDecision::Continue,
        }
    }

    fn should_skip_quote_element(&mut self, el_ref: ElementRef<'_>) -> bool {
        el_ref.value().attr("itemprop") == Some("time")
    }

    fn on_block(&mut self, block: RichBlock<TestExt>) -> Option<RichBlock<TestExt>> {
        if self.in_history {
            self.history_blocks.push(block);
            None
        } else {
            Some(block)
        }
    }

    fn on_finish(&mut self, blocks: &mut Vec<RichBlock<TestExt>>) {
        if !self.history_blocks.is_empty() {
            blocks.push(RichBlock::Custom(TestExt::QuotedHistory(std::mem::take(
                &mut self.history_blocks,
            ))));
        }
    }
}

struct TestExtFormatter;

impl CustomBlockFormatter<TestExt> for TestExtFormatter {
    fn format_plain(&self, ext: &TestExt) -> Option<String> {
        match ext {
            TestExt::Card { title } => Some(format!("[Card: {title}]")),
            TestExt::QuotedHistory(inner) => Some(blocks_to_plain_formatted(inner, self)),
        }
    }

    fn format_markdown(&self, ext: &TestExt) -> Option<String> {
        match ext {
            TestExt::Card { title } => Some(format!("> **{title}**")),
            TestExt::QuotedHistory(inner) => Some(format!(
                "> {}",
                blocks_to_markdown_formatted(inner, self).replace('\n', "\n> ")
            )),
        }
    }
}

#[test]
fn custom_html_ingress_hooks_handle_mentions_cards_pixels_and_history() {
    let html = r#"
        <p>Hi <at>Alice</at>!</p>
        <blockquote><strong>Bob</strong><span itemprop="time">10:00 AM</span><p>Ready?</p></blockquote>
        <attachment title="Deploy Approval"></attachment>
        <img src="https://track.example.com/px.gif" width="1" height="1">
        <div id="divRplyFwdMsg"><p>Previous thread message</p></div>
    "#;
    let mut hooks = TestAppHooks {
        in_history: false,
        history_blocks: Vec::new(),
    };
    let blocks = parse_html_to_blocks_with_hooks(html, &mut hooks);

    assert_eq!(blocks.len(), 4);
    assert!(blocks
        .iter()
        .all(|b| !matches!(b, RichBlock::InlineImageChip { .. })));

    let plain = blocks_to_plain_formatted(&blocks, &TestExtFormatter);
    assert!(plain.contains("Hi @Alice!"), "{plain}");
    assert!(plain.contains("> Bob\n> Ready?"), "{plain}");
    assert!(!plain.contains("10:00 AM"), "{plain}");
    assert!(plain.contains("[Card: Deploy Approval]"), "{plain}");
    assert!(plain.contains("Previous thread message"), "{plain}");

    let md = blocks_to_markdown_formatted(&blocks, &TestExtFormatter);
    assert!(md.contains("> **Deploy Approval**"), "{md}");
    assert!(md.contains("> Previous thread message"), "{md}");
}

#[test]
fn parse_markdown_to_blocks_and_serialize_with_cjk() {
    let md = "\
# 배포 요약 (リリース)

안녕하세요 **팀원** 여러분!
다음 줄도 유지됩니다. `cargo test` 확인: [문서](https://example.com/ko)

> 인용문 테스트

```rust
let msg = \"中文テスト\";
```

- [x] 빌드 완료
- [ ] 배포 대기

1. 첫 번째 단계
2. 두 번째 단계

| 서비스 | 상태 |
| --- | --- |
| 메일 | 정상 |
| 채팅 | 점검 |

---
";

    let blocks = parse_markdown_to_blocks(md);
    assert!(matches!(blocks[0], RichBlock::Heading { level: 1, .. }));
    assert!(matches!(blocks[1], RichBlock::Paragraph(_)));
    assert!(matches!(blocks[2], RichBlock::Quote(_)));
    assert!(matches!(blocks[3], RichBlock::CodeBlock { .. }));
    assert!(matches!(blocks[4], RichBlock::BulletList(_)));
    assert!(matches!(blocks[5], RichBlock::OrderedList { start: 1, .. }));
    assert!(matches!(blocks[6], RichBlock::Table(_)));
    assert!(matches!(blocks[7], RichBlock::Divider));

    let plain = blocks_to_plain(&blocks);
    assert!(plain.contains("배포 요약 (リリース)"), "{plain}");
    assert!(
        plain.contains("안녕하세요 팀원 여러분!\n다음 줄도 유지됩니다."),
        "{plain}"
    );
    assert!(plain.contains("> 인용문 테스트"), "{plain}");
    assert!(plain.contains("let msg = \"中文テスト\";"), "{plain}");
    assert!(plain.contains("- [x] 빌드 완료"), "{plain}");
    assert!(plain.contains("- [ ] 배포 대기"), "{plain}");
    assert!(
        plain.contains("1. 첫 번째 단계\n2. 두 번째 단계"),
        "{plain}"
    );
    assert!(
        plain.contains("서비스 | 상태\n메일 | 정상\n채팅 | 점검"),
        "{plain}"
    );

    let out_md = blocks_to_markdown(&blocks);
    assert!(out_md.contains("# 배포 요약 (リリース)"), "{out_md}");
    assert!(out_md.contains("**팀원**"), "{out_md}");
    assert!(
        out_md.contains("[문서](https://example.com/ko)"),
        "{out_md}"
    );
    assert!(
        out_md.contains("```rust\nlet msg = \"中文テスト\";\n```"),
        "{out_md}"
    );
    assert!(out_md.contains("| 서비스 | 상태 |"), "{out_md}");
    assert!(out_md.contains("---"), "{out_md}");
}
