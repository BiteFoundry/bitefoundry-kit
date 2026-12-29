//! bitefoundry-gfx: flat 2-shader wgpu renderer, dual glyph atlas, cosmic-text glue, text
//! editing under an IME and Windows IME mode handling, shared by native BiteFoundry desktop apps.

pub mod atlas;
pub mod color;
pub mod gpu;
pub mod ime;
pub mod text;
pub mod win_ime;

pub use gpu::Gpu;
