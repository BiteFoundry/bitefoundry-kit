// Pass 2: instanced glyph quads sampling the dual atlas (R8 mask + RGBA8 color) from one bind
// group. Output is premultiplied alpha for PREMULTIPLIED_ALPHA_BLENDING.

struct Globals {
    viewport: vec2<f32>,
}
@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var mask_atlas: texture_2d<f32>;
@group(1) @binding(1) var color_atlas: texture_2d<f32>;

struct Instance {
    @location(0) pos: vec2<f32>,       // physical px, snapped to whole pixels
    @location(1) size: vec2<f32>,
    @location(2) uv_rect: vec4<f32>,   // atlas texels: x, y, w, h
    @location(3) fg_rgba: vec4<f32>,
    @location(4) clip_rect: vec4<f32>, // x0, y0, x1, y1
    @location(5) is_color: u32,
}

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) fg_rgba: vec4<f32>,
    @location(2) @interpolate(flat) clip_rect: vec4<f32>,
    @location(3) @interpolate(flat) is_color: u32,
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, inst: Instance) -> VsOut {
    let corner = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u));
    let pos = inst.pos + corner * inst.size;
    var out: VsOut;
    out.position = vec4<f32>(
        pos.x / globals.viewport.x * 2.0 - 1.0,
        1.0 - pos.y / globals.viewport.y * 2.0,
        0.0,
        1.0,
    );
    out.uv = inst.uv_rect.xy + corner * inst.uv_rect.zw;
    out.fg_rgba = inst.fg_rgba;
    out.clip_rect = inst.clip_rect;
    out.is_color = inst.is_color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let frag = in.position.xy;
    if frag.x < in.clip_rect.x || frag.y < in.clip_rect.y || frag.x >= in.clip_rect.z || frag.y >= in.clip_rect.w {
        discard;
    }
    let texel = vec2<i32>(in.uv);
    if in.is_color != 0u {
        // Color texels were normalized to premultiplied RGBA at upload; alpha is applied once.
        return textureLoad(color_atlas, texel, 0) * in.fg_rgba.a;
    }
    let a = textureLoad(mask_atlas, texel, 0).r * in.fg_rgba.a;
    return vec4<f32>(in.fg_rgba.rgb * a, a);
}
