//! Shared native interactive HTML & Markdown renderer, semantic rich AST ingress parser,
//! Pure-Rust layout & graphics engine, on-demand QuickJS sandbox, content sniffer,
//! and lazy localhost Axum server for BiteFoundry terminal apps.
//!
//! # Quick Example
//!
//! ```rust
//! use bitefoundry_html::{
//!     render_dom, render_markdown_document, sniff_content_kind, ContentKind, DomDocument,
//!     HtmlTheme,
//! };
//!
//! assert_eq!(
//!     sniff_content_kind(Some("image/png"), Some("shot.png"), Some(b"<!doctype html><p>404</p>")),
//!     ContentKind::Html
//! );
//!
//! let theme = HtmlTheme::dark();
//! let doc = DomDocument::parse("<h1>Release</h1><p><a href=\"https://bitefoundry.dev\">Docs</a></p>");
//! let rendered = render_dom(&doc, 60, &theme, None, None, false);
//! assert!(!rendered.lines.is_empty());
//! assert_eq!(rendered.controls.len(), 1);
//!
//! let md = render_markdown_document("## Notes\n\n- [x] Ready\n", 60, &theme, false);
//! assert!(!md.lines.is_empty());
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

#[cfg(feature = "graphics")]
pub mod canvas;
pub mod dom;
#[cfg(feature = "graphics")]
pub mod graphics;
#[cfg(feature = "js")]
pub mod js;
pub mod layout;
pub mod markdown;
pub mod render;
pub mod rich_ast;
#[cfg(feature = "serve")]
pub mod serve;
pub mod session;
pub mod sniff;

pub use pulldown_cmark;
pub use scraper;

#[cfg(feature = "graphics")]
pub use canvas::CanvasSurface;
pub use dom::{
    render_html_plain_text, render_markdown_plain_text, DomDocument, DomNode, DomNodeId,
    DomNodeKind, ElementData,
};
#[cfg(feature = "graphics")]
pub use graphics::{decode_data_image_uri, rasterize_svg_to_png, DecodedDataUri, RasterizedImage};
#[cfg(feature = "js")]
pub use js::JsSession;
pub use layout::{
    pad_display_width, render_wrapped_table, windowed_single_line_input, wrap_styled_spans,
    TableAlign, TableBorder, TableSpec, WindowedInput, WrapPrefix,
};
pub use markdown::{
    markdown_to_html_document, render_markdown, render_markdown_document, render_raw_markdown,
};
pub use render::{
    render_dom, render_raw_html, ControlKind, GraphicKind, HtmlTheme, InteractiveControl,
    RenderedGraphic, RenderedHtml,
};
#[cfg(feature = "serve")]
pub use serve::NativeHtmlServer;
pub use session::{DomSharedState, HtmlEffect, HtmlViewSession, JsKeyModifiers, SourceKind};
pub use sniff::{
    is_safe_raster_image, looks_like_html_bytes, looks_like_svg_bytes, sniff_content_kind,
    ContentKind,
};
