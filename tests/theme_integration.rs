use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use bitefoundry_theme::{
    ansi16, ansi256, builtin_entries, builtin_theme, classify_luminance, clear_cjk_safe_area,
    default_theme_dirs, detect_terminal_tier_from, discover_app_themes, discover_themes,
    display_label_for, draw_theme_picker, draw_theme_picker_layout, editorial_dark,
    editorial_light, midnight_dark, no_color, parse_color, parse_theme_toml,
    probe_terminal_brightness, quantize_color, resolve_auto_theme, resolve_auto_theme_id,
    resolve_from_catalog, resolve_named_theme_with_no_color, resolve_theme_by_name,
    terminal_default, tokyo_night, BrandAccent, NamedThemeResolution, SemanticStyles, StatusTone,
    TerminalBrightness, TerminalColorTier, ThemePickerLayout, ThemePickerOutcome, ThemePickerState,
    ThemeSource, ThemeTokens, DEFAULT_OSC11_TIMEOUT,
};
use ratatui_core::backend::TestBackend;
use ratatui_core::buffer::Buffer;
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Modifier, Style};
use ratatui_core::terminal::Terminal;

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn scratch_dir(tag: &str) -> PathBuf {
    let n = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "bitefoundry-theme-it-{}-{}-{tag}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let area = buf.area;
    let mut s = String::new();
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            s.push_str(buf[(x, y)].symbol());
        }
        s.push('\n');
    }
    s
}

#[test]
fn all_16_curated_themes_and_fallbacks_have_valid_swatches() {
    let entries = builtin_entries();
    assert_eq!(entries.len(), 16);
    for entry in &entries {
        let resolved = builtin_theme(&entry.id).expect("built-in should resolve by id");
        assert_eq!(resolved, entry.tokens);
        let swatches = entry.tokens.swatches();
        assert_eq!(swatches.len(), 5);
    }

    let term = terminal_default();
    assert_eq!(term.bg_canvas, Color::Reset);
    assert_eq!(term.bg_sidebar, Color::Reset);
    assert_eq!(term.bg_header, Color::Reset);
    assert_eq!(term.bg_composer, Color::Reset);
    assert_eq!(term.bg_card, Color::Reset);
    assert_eq!(term.bg_code, Color::Reset);
    assert_eq!(term.fg_primary, Color::Reset);

    assert!(!ansi256().ansi16_only);
    assert!(ansi16().ansi16_only);
    assert!(no_color().no_color);
}

#[test]
fn color_parser_handles_all_supported_syntaxes() {
    assert_eq!(parse_color("#0f172a").unwrap(), Color::Rgb(15, 23, 42));
    assert_eq!(parse_color("#abc").unwrap(), Color::Rgb(170, 187, 204));
    assert_eq!(
        parse_color("rgb(10, 20, 30)").unwrap(),
        Color::Rgb(10, 20, 30)
    );
    assert_eq!(parse_color("indexed(240)").unwrap(), Color::Indexed(240));
    assert_eq!(parse_color("bright_blue").unwrap(), Color::LightBlue);
    assert_eq!(parse_color("darkgray").unwrap(), Color::DarkGray);
    assert_eq!(parse_color("reset").unwrap(), Color::Reset);
    assert!(parse_color("not-a-color").is_err());
}

#[test]
fn end_to_end_user_toml_discovery_override_and_picker_render() {
    let shared = scratch_dir("shared");
    let app = scratch_dir("app");

    // Shared custom theme using top-level role + `[palette]` + `[roles]` + kebab/snake mix.
    std::fs::write(
        shared.join("cyberpunk_neon.toml"),
        r##"
name = "Cyberpunk Neon"
base = "tokyo-night"
bg-canvas = "void"

[palette]
void = "#090a14"
neon-pink = "#ff2a85"
acid = "bright_green"

[roles]
accent = "neon-pink"
success = "acid"
heading = "#00f0ff"
"##,
    )
    .unwrap();

    // Shared overrides built-in `dracula`, then app dir overrides `dracula` again.
    std::fs::write(
        shared.join("dracula.toml"),
        "name = \"Dracula Shared\"\nbase = \"dracula\"\naccent = \"#111111\"\n",
    )
    .unwrap();
    std::fs::write(
        app.join("dracula.toml"),
        "name = \"Dracula App\"\nbase = \"dracula\"\naccent = \"#ff79c6\"\n",
    )
    .unwrap();

    let dirs = [shared.as_path(), app.as_path()];
    let catalog = discover_themes(&dirs);
    assert_eq!(catalog.len(), 17);

    // Directory override precedence: app overrides shared on `dracula`.
    let dracula_entry = catalog.get("dracula").unwrap();
    assert_eq!(dracula_entry.label, "Dracula App");
    assert_eq!(dracula_entry.tokens.accent, Color::Rgb(255, 121, 198));
    assert!(matches!(dracula_entry.source, ThemeSource::User(_)));

    // Custom theme resolves by kebab or underscore name.
    let cyber = resolve_theme_by_name("cyberpunk_neon", &dirs).unwrap();
    assert_eq!(cyber.bg_canvas, Color::Rgb(9, 10, 20));
    assert_eq!(cyber.accent, Color::Rgb(255, 42, 133));
    assert_eq!(cyber.accent_soft, Color::Rgb(0, 240, 255));
    assert_eq!(cyber.success, Color::LightGreen);

    // Built-in aliases still pick up user overrides and terminal fallbacks.
    assert_eq!(
        resolve_from_catalog(&catalog, "clean_dark").unwrap(),
        builtin_theme("midnight-dark").unwrap()
    );

    // Picker live preview, filtering, and deterministic TestBackend rendering.
    let mut picker = ThemePickerState::new(catalog, "cyberpunk-neon");
    assert_eq!(picker.original_id(), Some("cyberpunk-neon"));
    assert_eq!(picker.selected_entry().unwrap().id, "cyberpunk-neon");

    // Live filter for "cyber"
    for ch in "cyber".chars() {
        picker.push_filter_char(ch);
    }
    assert_eq!(picker.filtered.len(), 1);
    assert_eq!(picker.selected_entry().unwrap().label, "Cyberpunk Neon");

    for (w, h) in [(120u16, 36u16), (80u16, 24u16)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        let preview_tokens = picker.selected_entry().unwrap().tokens.clone();
        terminal
            .draw(|frame| draw_theme_picker(frame, frame.area(), &picker, &preview_tokens))
            .unwrap();
        let out = buffer_text(&terminal);
        assert!(out.contains("Theme Picker (1)"));
        assert!(out.contains("/ cyber▏"));
        assert!(out.contains("▶ Cyberpunk Neon"));
        assert!(out.contains("[User]"));
    }

    // Clear filter and verify original revert ID is preserved.
    picker.clear_filter();
    assert_eq!(picker.filtered.len(), 17);
    assert_eq!(picker.original_id(), Some("cyberpunk-neon"));

    let _ = std::fs::remove_dir_all(&shared);
    let _ = std::fs::remove_dir_all(&app);
}

#[test]
fn partial_toml_with_unknown_base_returns_error() {
    let err = parse_theme_toml("bad", "base = \"does-not-exist\"\n").unwrap_err();
    assert!(err.to_string().contains("unknown base theme"));
}

#[test]
fn default_dirs_always_ends_with_app_themes_dir() {
    let app_cfg = PathBuf::from("/example/config/teams");
    let dirs = default_theme_dirs(&app_cfg);
    assert_eq!(dirs.last().unwrap(), &app_cfg.join("themes"));
}

#[test]
fn semantic_styles_embedding_via_deref_exposes_tokens_and_all_style_helpers() {
    #[derive(Debug, Clone)]
    struct SampleAppTheme {
        styles: SemanticStyles,
        bg_reaction_me: Color,
    }

    impl Deref for SampleAppTheme {
        type Target = SemanticStyles;
        fn deref(&self) -> &Self::Target {
            &self.styles
        }
    }

    impl SampleAppTheme {
        fn from_tokens(t: &ThemeTokens) -> Self {
            Self {
                styles: SemanticStyles::from_tokens(t),
                bg_reaction_me: t.tag_bg,
            }
        }

        fn to_tokens(&self) -> ThemeTokens {
            self.styles.tokens().clone()
        }
    }

    for entry in builtin_entries() {
        let app_theme = SampleAppTheme::from_tokens(&entry.tokens);
        // Field access through Theme -> SemanticStyles -> ThemeTokens Deref chain
        assert_eq!(app_theme.accent, entry.tokens.accent);
        assert_eq!(app_theme.bg_sidebar, entry.tokens.bg_sidebar);
        assert_eq!(app_theme.fg_primary, entry.tokens.fg_primary);
        assert_eq!(app_theme.to_tokens(), entry.tokens);

        // Shared style methods work directly on AppTheme
        assert_eq!(
            app_theme.border_style(true),
            Style::default().fg(entry.tokens.border_focus)
        );
        assert_eq!(
            app_theme.title(true),
            Style::default()
                .fg(entry.tokens.accent)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            app_theme.selection(),
            Style::default().bg(entry.tokens.bg_selected)
        );
        assert_eq!(
            app_theme.row_selection_style(),
            Style::default().bg(entry.tokens.bg_selected)
        );
        assert_eq!(
            app_theme.reaction_pill_style(true, app_theme.bg_reaction_me),
            Style::default()
                .fg(entry.tokens.accent)
                .bg(entry.tokens.tag_bg)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            app_theme.status_style(StatusTone::Success),
            Style::default().fg(entry.tokens.success)
        );
        assert_eq!(
            app_theme.diff_added_style(),
            Style::default().fg(entry.tokens.success)
        );
        assert_eq!(
            app_theme.diff_removed_style(),
            Style::default().fg(entry.tokens.error)
        );
        assert_eq!(
            app_theme.table_header_style(),
            Style::default()
                .fg(entry.tokens.accent_soft)
                .bg(entry.tokens.bg_header)
                .add_modifier(Modifier::BOLD)
        );
        let _ = app_theme.heading_style(1);
        let _ = app_theme.link_style(true);
        let _ = app_theme.prop_pill_style();
        let _ = app_theme.tag_pill_style();
        let _ = app_theme.mention_style();
    }

    // Transparent canvas helper preserves exact legacy dark baseline.
    let legacy_dark = midnight_dark().with_transparent_canvas();
    assert_eq!(legacy_dark.bg_canvas, Color::Reset);
    assert_eq!(legacy_dark.bg_sidebar, Color::Rgb(27, 30, 43));
}

#[test]
fn app_theme_resolution_capability_tier_and_display_labels_work_end_to_end() {
    let app_cfg = scratch_dir("app-resolve");
    let themes_dir = app_cfg.join("themes");
    std::fs::create_dir_all(&themes_dir).unwrap();
    std::fs::write(
        themes_dir.join("ocean-breeze.toml"),
        "name = \"Ocean Breeze\"\nbase = \"nord\"\naccent = \"#00bcd4\"\n",
    )
    .unwrap();

    let catalog = discover_app_themes(&app_cfg);
    assert!(catalog.get("ocean-breeze").is_some());

    let resolved = resolve_named_theme_with_no_color(None, Some("ocean-breeze"), &app_cfg, false);
    match resolved {
        NamedThemeResolution::Resolved(tokens) => {
            assert_eq!(tokens.accent, Color::Rgb(0, 188, 212));
        }
        other => panic!("expected Resolved, got {other:?}"),
    }

    assert_eq!(
        resolve_named_theme_with_no_color(Some("dracula"), Some("ocean-breeze"), &app_cfg, true),
        NamedThemeResolution::NoColor
    );
    assert_eq!(
        resolve_named_theme_with_no_color(Some("auto"), None, &app_cfg, false),
        NamedThemeResolution::Auto
    );
    assert_eq!(
        resolve_named_theme_with_no_color(None, None, &app_cfg, false),
        NamedThemeResolution::Unresolved
    );

    assert_eq!(
        detect_terminal_tier_from(false, "truecolor", "xterm", false),
        TerminalColorTier::TrueColor
    );
    assert_eq!(
        detect_terminal_tier_from(true, "truecolor", "xterm-256color", true),
        TerminalColorTier::NoColor
    );
    assert_eq!(display_label_for("catppuccin-mocha"), "Catppuccin Mocha");
    assert_eq!(display_label_for("ocean-breeze"), "ocean-breeze");

    let _ = std::fs::remove_dir_all(&app_cfg);
}

#[test]
fn picker_layout_and_mouse_selection_flow_end_to_end() {
    let catalog = discover_themes(&[]);
    let mut picker = ThemePickerState::new(catalog, "midnight-dark");
    let tokens = picker.selected_entry().unwrap().tokens.clone();

    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    let mut layout = ThemePickerLayout::default();
    terminal
        .draw(|frame| {
            layout = draw_theme_picker_layout(frame, frame.area(), &mut picker, &tokens, Some(5));
        })
        .unwrap();

    assert!(layout.is_in_modal(layout.modal_area.x, layout.modal_area.y));
    assert!(layout.is_in_filter(layout.filter_area.x, layout.filter_area.y));
    let (_, row5) = layout.row_rects[5];
    let hit = layout.row_at(row5.x + 3, row5.y).unwrap();
    assert_eq!(hit, 5);
    let preview = picker.select_filtered(hit).unwrap();
    assert_eq!(preview.id, "catppuccin-mocha");
}

#[test]
fn osc11_auto_detection_and_editorial_presets_work_end_to_end() {
    assert_eq!(classify_luminance(0, 0, 0), TerminalBrightness::Dark);
    assert_eq!(
        classify_luminance(u16::MAX, u16::MAX, u16::MAX),
        TerminalBrightness::Light
    );
    assert_eq!(
        resolve_auto_theme_id(
            Some(TerminalBrightness::Light),
            "editorial-dark",
            "editorial-light"
        ),
        "editorial-light"
    );
    assert_eq!(
        resolve_auto_theme_id(
            Some(TerminalBrightness::Dark),
            "editorial-dark",
            "editorial-light"
        ),
        "editorial-dark"
    );
    assert_eq!(
        resolve_auto_theme_id(None, "editorial-dark", "editorial-light"),
        "editorial-dark"
    );

    let probed = probe_terminal_brightness(DEFAULT_OSC11_TIMEOUT);
    let non_tty = !std::io::IsTerminal::is_terminal(&std::io::stdin())
        || !std::io::IsTerminal::is_terminal(&std::io::stdout());
    if non_tty {
        assert_eq!(probed, None);
    }

    let dark = editorial_dark();
    let light = editorial_light();
    assert_eq!(dark.bg_canvas, Color::Reset);
    assert_eq!(light.bg_canvas, Color::Reset);
    assert_ne!(dark.bg_selected, Color::Reset);
    assert_ne!(light.bg_selected, Color::Reset);

    let auto_tokens = resolve_auto_theme("editorial-dark", "editorial-light");
    if non_tty {
        assert_eq!(auto_tokens, dark);
    } else {
        assert!(auto_tokens == dark || auto_tokens == light);
    }

    let catalog = discover_themes(&[]);
    let resolved_auto = resolve_from_catalog(&catalog, "editorial-auto").unwrap();
    if non_tty {
        assert_eq!(resolved_auto, dark);
    } else {
        assert!(resolved_auto == dark || resolved_auto == light);
    }

    let app_cfg = scratch_dir("editorial-auto");
    let named = resolve_named_theme_with_no_color(Some("editorial-auto"), None, &app_cfg, false);
    match named {
        NamedThemeResolution::Resolved(tokens) => {
            if non_tty {
                assert_eq!(tokens, dark);
            } else {
                assert!(tokens == dark || tokens == light);
            }
        }
        other => panic!("expected Resolved for editorial-auto, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&app_cfg);
}

#[test]
fn v0_4_quantizer_brand_accent_editorial_helpers_and_cjk_clear_work_end_to_end() {
    let brand = BrandAccent {
        primary_light: Color::Rgb(26, 115, 232),
        primary_dark: Color::Rgb(102, 157, 246),
        secondary_light: Color::Rgb(0, 123, 131),
        secondary_dark: Color::Rgb(79, 209, 197),
        tertiary_light: Color::Rgb(94, 53, 177),
        tertiary_dark: Color::Rgb(179, 157, 219),
        pill_fg_light: Color::Rgb(26, 115, 232),
        pill_bg_light: Color::Rgb(232, 240, 254),
        pill_fg_dark: Color::Rgb(138, 180, 248),
        pill_bg_dark: Color::Rgb(30, 44, 68),
        pill_hover_fg_light: Color::Rgb(255, 255, 255),
        pill_hover_bg_light: Color::Rgb(26, 115, 232),
        pill_hover_fg_dark: Color::Rgb(18, 24, 38),
        pill_hover_bg_dark: Color::Rgb(102, 157, 246),
        selected_fg_light: Color::Rgb(23, 78, 166),
        selected_bg_light: Color::Rgb(232, 240, 254),
        selected_fg_dark: Color::Rgb(232, 240, 254),
        selected_bg_dark: Color::Rgb(34, 51, 82),
    };

    // Quantizer downshifts RGB -> 256 -> 16 -> Reset
    assert_eq!(
        quantize_color(brand.primary_light, TerminalColorTier::TrueColor),
        brand.primary_light
    );
    assert!(matches!(
        quantize_color(brand.primary_light, TerminalColorTier::Ansi256),
        Color::Indexed(16..=231)
    ));
    assert_eq!(
        quantize_color(brand.primary_light, TerminalColorTier::Ansi16),
        Color::LightBlue
    );
    assert_eq!(
        quantize_color(brand.primary_light, TerminalColorTier::NoColor),
        Color::Reset
    );

    // BrandAccent applies to neutral editorial/default presets and preserves colored presets
    let ed_light = SemanticStyles::with_brand_accent(editorial_light(), brand);
    assert!(ed_light.tokens().is_light());
    assert_eq!(ed_light.accent, brand.primary_light);
    assert_eq!(
        ed_light.brand_pill_style(true),
        Style::default()
            .fg(brand.pill_hover_fg_light)
            .bg(brand.pill_hover_bg_light)
            .add_modifier(Modifier::BOLD)
    );
    assert_eq!(
        ed_light.editorial_selected_style(),
        Style::default()
            .fg(brand.selected_fg_light)
            .bg(brand.selected_bg_light)
            .add_modifier(Modifier::BOLD)
    );

    let tokyo = SemanticStyles::with_brand_accent(tokyo_night(), brand);
    assert_eq!(tokyo.accent, tokyo_night().accent);
    assert!(!tokyo.tokens().is_light());

    // Dynamic tier quantization on SemanticStyles produces collision-free 256/16 palettes
    let ed_16 = ed_light.adapt_to_tier(TerminalColorTier::Ansi16);
    assert!(ed_16.ansi16_only);
    assert!(!ed_16.rule_style(false).add_modifier.contains(Modifier::DIM));

    // Public clear_cjk_safe_area helper scrubs wide glyphs straddling rect edges
    let mut buf = Buffer::empty(Rect::new(0, 0, 12, 1));
    buf.set_string(0, 0, "가나다라마바", Style::default());
    clear_cjk_safe_area(&mut buf, Rect::new(3, 0, 6, 1));
    assert_eq!(buf[(0, 0)].symbol(), "가");
    assert_eq!(buf[(2, 0)].symbol(), " ");
    assert_eq!(buf[(9, 0)].symbol(), " ");
    assert_eq!(buf[(10, 0)].symbol(), "바");
}

#[test]
fn v0_5_picker_handle_key_and_outcome_end_to_end() {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    let catalog = discover_themes(&[]);
    let mut picker = ThemePickerState::new(catalog, "midnight-dark");
    assert_eq!(picker.original_theme_id(), "midnight-dark");

    // Release events are ignored
    let release = KeyEvent::new_with_kind(KeyCode::Down, KeyModifiers::NONE, KeyEventKind::Release);
    assert_eq!(picker.handle_key(release), ThemePickerOutcome::None);

    // Move down live-previews obsidian-dark
    assert_eq!(
        picker.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
        ThemePickerOutcome::PreviewChanged("obsidian-dark".to_string())
    );

    // Filter to dracula and confirm with Enter
    for ch in "dracula".chars() {
        let _ = picker.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(
        picker.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        ThemePickerOutcome::Confirmed("dracula".to_string())
    );
    assert_eq!(picker.entry_by_id("dracula").unwrap().label, "Dracula");

    // Fresh picker cancels and reverts to original_theme_id on Esc
    let mut revert_picker =
        ThemePickerState::new(discover_themes(&[]), "tokyo-night").with_original("auto");
    assert_eq!(
        revert_picker.handle_key(KeyEvent::new(KeyCode::Char('ㅓ'), KeyModifiers::NONE)),
        ThemePickerOutcome::PreviewChanged("gruvbox-dark".to_string())
    );
    assert_eq!(
        revert_picker.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        ThemePickerOutcome::Cancelled {
            revert_to: "auto".to_string(),
        }
    );
}
