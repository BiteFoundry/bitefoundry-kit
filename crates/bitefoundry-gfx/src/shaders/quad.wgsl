// Pass 1: instanced SDF rounded rect with border, soft shadow and clip rect.
// All geometry is in physical pixels; colors are straight RGBA and leave premultiplied.

struct Globals {
    viewport: vec2<f32>,
}
@group(0) @binding(0) var<uniform> globals: Globals;

struct Instance {
    @location(0) bounds: vec4<f32>,        // x, y, w, h
    @location(1) corner_radii: vec4<f32>,  // tl, tr, br, bl
    @location(2) bg_rgba: vec4<f32>,
    @location(3) border_widths: vec4<f32>, // left, top, right, bottom
    @location(4) border_rgba: vec4<f32>,
    @location(5) clip_rect: vec4<f32>,     // x0, y0, x1, y1
    @location(6) shadow_blur: f32,
}

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>, // px from the quad center
    @location(1) @interpolate(flat) half_size: vec2<f32>,
    @location(2) @interpolate(flat) corner_radii: vec4<f32>,
    @location(3) @interpolate(flat) bg_rgba: vec4<f32>,
    @location(4) @interpolate(flat) border_widths: vec4<f32>,
    @location(5) @interpolate(flat) border_rgba: vec4<f32>,
    @location(6) @interpolate(flat) clip_rect: vec4<f32>,
    @location(7) @interpolate(flat) shadow_blur: f32,
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, inst: Instance) -> VsOut {
    let corner = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u));
    // A shadow quad is grown by its blur radius so the falloff has room.
    let pos = inst.bounds.xy - inst.shadow_blur + corner * (inst.bounds.zw + 2.0 * inst.shadow_blur);
    var out: VsOut;
    out.position = vec4<f32>(
        pos.x / globals.viewport.x * 2.0 - 1.0,
        1.0 - pos.y / globals.viewport.y * 2.0,
        0.0,
        1.0,
    );
    out.local = pos - (inst.bounds.xy + inst.bounds.zw * 0.5);
    out.half_size = inst.bounds.zw * 0.5;
    out.corner_radii = inst.corner_radii;
    out.bg_rgba = inst.bg_rgba;
    out.border_widths = inst.border_widths;
    out.border_rgba = inst.border_rgba;
    out.clip_rect = inst.clip_rect;
    out.shadow_blur = inst.shadow_blur;
    return out;
}

fn rounded_rect_sdf(p: vec2<f32>, half_size: vec2<f32>, radii: vec4<f32>) -> f32 {
    let top = select(radii.x, radii.y, p.x > 0.0);
    let bottom = select(radii.w, radii.z, p.x > 0.0);
    let r = select(top, bottom, p.y > 0.0);
    let q = abs(p) - half_size + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - r;
}

fn premultiplied(c: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(c.rgb * c.a, c.a);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let frag = in.position.xy;
    if frag.x < in.clip_rect.x || frag.y < in.clip_rect.y || frag.x >= in.clip_rect.z || frag.y >= in.clip_rect.w {
        discard;
    }
    let outer = rounded_rect_sdf(in.local, in.half_size, in.corner_radii);
    if in.shadow_blur > 0.0 {
        let falloff = 1.0 - smoothstep(-in.shadow_blur, in.shadow_blur, outer);
        return premultiplied(in.bg_rgba) * falloff;
    }
    // The fill is the same shape shrunk by the per-side border widths.
    let w = in.border_widths;
    let inner_center = vec2<f32>(w.x - w.z, w.y - w.w) * 0.5;
    let inner_half = in.half_size - vec2<f32>(w.x + w.z, w.y + w.w) * 0.5;
    let inner_radii = max(in.corner_radii - max(max(w.x, w.y), max(w.z, w.w)), vec4<f32>(0.0));
    let inner = rounded_rect_sdf(in.local - inner_center, inner_half, inner_radii);
    // Without a border the two shapes are one, and its edge coverage must apply only once.
    let fill = select(clamp(0.5 - inner, 0.0, 1.0), 1.0, all(w == vec4<f32>(0.0)));
    let color = mix(premultiplied(in.border_rgba), premultiplied(in.bg_rgba), fill);
    return color * clamp(0.5 - outer, 0.0, 1.0);
}
