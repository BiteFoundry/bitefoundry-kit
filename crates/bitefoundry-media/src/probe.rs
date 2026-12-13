//! Terminal graphics capability detection, environment resolution, and active CSI/DA1/Kitty probing.

use std::collections::HashMap;
use std::io::IsTerminal;
use std::time::Duration;

use crate::protocol::{
    compute_rounded_cell_px, ImageProtocolPreference, TerminalGraphicsCaps,
    TerminalGraphicsProtocol, TerminalImageProtocol, DEFAULT_FALLBACK_CELL_PX, ENV_CELL_PX_KEYS,
    ENV_PROTOCOL_KEYS, PROBE_TIMEOUT,
};

/// Resolves terminal graphics protocol and cell pixel dimensions without writing queries to stdin/stdout.
pub fn detect_graphics_caps(pref: ImageProtocolPreference) -> TerminalGraphicsCaps {
    let protocol = resolve_protocol_with(pref, |k| std::env::var(k).ok());
    let (cell_px, cell_px_exact) = detect_cell_pixel_size();
    TerminalGraphicsCaps {
        protocol,
        cell_px,
        cell_px_exact,
    }
}

/// Resolves terminal graphics capabilities using [`ImageProtocolPreference::Auto`].
pub fn detect_graphics_caps_auto() -> TerminalGraphicsCaps {
    detect_graphics_caps(ImageProtocolPreference::Auto)
}

/// Detects the stdout graphics protocol using environment heuristics (no active TTY probing).
pub fn detect_stdout_protocol() -> TerminalGraphicsProtocol {
    detect_graphics_caps_auto().protocol.into()
}

/// Timeout-bounded (~150ms) active terminal graphics & cell-pixel probing.
///
/// Must be called once on TUI startup while raw mode is active (before `EventStream` starts reading stdin).
/// Queries:
/// - `CSI 16 t` (`\x1b[6;<h>;<w>t`) for exact cell pixel dimensions
/// - `CSI 14 t` (`\x1b[4;<h>;<w>t`) window pixel dimensions fallback
/// - Kitty Graphics query (`a=q`) and DA1 (`\x1b[c`) for Sixel (`;4`) when `pref == Auto` and env detection
///   did not already identify a pixel protocol.
pub fn probe_terminal_graphics_caps(pref: ImageProtocolPreference) -> TerminalGraphicsCaps {
    let mut caps = detect_graphics_caps(pref);

    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return caps;
    }

    let get_env = |k: &str| std::env::var(k).ok();
    let is_mux =
        non_empty_env(&get_env, "TMUX").is_some() || non_empty_env(&get_env, "STY").is_some();
    let has_env_override = ENV_PROTOCOL_KEYS
        .iter()
        .find_map(|k| non_empty_env(&get_env, k))
        .and_then(|raw| ImageProtocolPreference::parse_str(&raw))
        .is_some_and(|p| p != ImageProtocolPreference::Auto);

    let need_proto = pref == ImageProtocolPreference::Auto
        && !has_env_override
        && !is_mux
        && caps.protocol == TerminalImageProtocol::Halfblock;

    if caps.cell_px_exact && !need_proto {
        return caps;
    }

    // When already probing the protocol, prefer a direct 16t measurement over the window grid.
    let need_cell_px = !caps.cell_px_exact || resolve_cell_pixel_size_with(get_env).is_none();
    let mut query = String::with_capacity(96);
    if need_cell_px {
        query.push_str("\x1b[16t\x1b[14t");
    }
    if need_proto {
        query.push_str("\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
    }
    // Always end with DA1 sentinel so responsive terminals let us exit the probe loop immediately.
    query.push_str("\x1b[c");

    let reply = write_and_read_terminal_probe(&query, PROBE_TIMEOUT);
    let term_size = crossterm::terminal::size().ok();
    apply_terminal_probe_reply(&mut caps, &reply, need_cell_px, need_proto, term_size);
    caps
}

/// Refreshes `caps.cell_px` after a terminal resize (e.g. DPI monitor move or font zoom).
///
/// - On Unix: uses synchronous `TIOCGWINSZ` (`crossterm::terminal::window_size`) without touching stdin.
/// - On Windows: runs a single `CSI 16t/14t + DA1` probe (caller must drop any active `EventStream`
///   first and re-apply mouse capture afterward).
///
/// Returns `true` when `caps.cell_px` or `caps.cell_px_exact` changed.
pub fn refresh_cell_pixel_size(caps: &mut TerminalGraphicsCaps) -> bool {
    if let (px, true) = detect_cell_pixel_size() {
        let changed = caps.cell_px != px || !caps.cell_px_exact;
        caps.cell_px = px;
        caps.cell_px_exact = true;
        return changed;
    }

    #[cfg(windows)]
    {
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            return false;
        }
        let get_env = |k: &str| std::env::var(k).ok();
        let is_mux =
            non_empty_env(&get_env, "TMUX").is_some() || non_empty_env(&get_env, "STY").is_some();
        if is_mux {
            return false;
        }
        let prev = (caps.cell_px, caps.cell_px_exact);
        let reply = write_and_read_terminal_probe("\x1b[16t\x1b[14t\x1b[c", PROBE_TIMEOUT);
        let term_size = crossterm::terminal::size().ok();
        apply_terminal_probe_reply(caps, &reply, true, false, term_size);
        (caps.cell_px, caps.cell_px_exact) != prev
    }

    #[cfg(not(windows))]
    {
        false
    }
}

pub(crate) fn apply_terminal_probe_reply(
    caps: &mut TerminalGraphicsCaps,
    reply: &str,
    need_cell_px: bool,
    need_proto: bool,
    term_size: Option<(u16, u16)>,
) {
    if reply.is_empty() {
        return;
    }
    let bytes = reply.as_bytes();

    if need_cell_px {
        let measured = parse_csi_cell_size_reply(bytes).or_else(|| {
            let (cols, rows) = term_size?;
            let (w, h) = parse_window_pixels(bytes)?;
            grid_cell_px(w, h, cols, rows)
        });
        if let Some(px) = measured {
            caps.cell_px = px;
            caps.cell_px_exact = true;
        }
    }

    if need_proto {
        if parse_kitty_query_ok(bytes) {
            caps.protocol = TerminalImageProtocol::Kitty;
        } else if parse_da1_has_sixel(bytes) {
            caps.protocol = TerminalImageProtocol::Sixel;
        }
    }
}

/// Parses a `CSI 16 t` terminal reply (`\x1b[6;<height>;<width>t`) into `(cell_width_px, cell_height_px)`.
pub fn parse_csi_cell_size_reply(buf: &[u8]) -> Option<(u16, u16)> {
    let mut i = 0;
    while i + 4 < buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b'[' && buf[i + 2] == b'6' && buf[i + 3] == b';' {
            let start = i + 4;
            if let Some(rel_end) = buf[start..].iter().position(|&b| b == b't') {
                if let Ok(body) = std::str::from_utf8(&buf[start..start + rel_end]) {
                    if let Some((h_str, w_str)) = body.split_once(';') {
                        if let (Ok(h), Ok(w)) =
                            (h_str.trim().parse::<u32>(), w_str.trim().parse::<u32>())
                        {
                            if w > 0 && h > 0 {
                                return Some((w.clamp(4, 64) as u16, h.clamp(8, 128) as u16));
                            }
                        }
                    }
                }
                i = start + rel_end + 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

/// Parses a `CSI 14 t` terminal reply (`\x1b[4;<win_h>;<win_w>t`) and divides by `(cols, rows)`
/// using rounded division into `(cell_width_px, cell_height_px)`.
pub fn parse_csi_win_size_reply(buf: &[u8], cols: u16, rows: u16) -> Option<(u16, u16)> {
    let (w, h) = parse_window_pixels(buf)?;
    compute_rounded_cell_px(w, h, cols, rows)
}

fn parse_window_pixels(buf: &[u8]) -> Option<(u32, u32)> {
    let mut i = 0;
    while i + 4 < buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b'[' && buf[i + 2] == b'4' && buf[i + 3] == b';' {
            let start = i + 4;
            if let Some(rel_end) = buf[start..].iter().position(|&b| b == b't') {
                if let Ok(body) = std::str::from_utf8(&buf[start..start + rel_end]) {
                    if let Some((h_str, w_str)) = body.split_once(';') {
                        if let (Ok(win_h), Ok(win_w)) =
                            (h_str.trim().parse::<u32>(), w_str.trim().parse::<u32>())
                        {
                            if win_w > 0 && win_h > 0 {
                                return Some((win_w, win_h));
                            }
                        }
                    }
                }
                i = start + rel_end + 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

/// Returns `true` if `buf` contains a positive Kitty Graphics query response (`\x1b_Gi=31...;OK\x1b\\`).
pub fn parse_kitty_query_ok(buf: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b'_' && buf[i + 2] == b'G' {
            let start = i + 3;
            let mut end = start;
            let mut found_term = false;
            while end < buf.len() {
                if buf[end] == 0x07 {
                    found_term = true;
                    break;
                }
                if buf[end] == 0x1b && end + 1 < buf.len() && buf[end + 1] == b'\\' {
                    found_term = true;
                    break;
                }
                end += 1;
            }
            if found_term {
                if let Ok(body) = std::str::from_utf8(&buf[start..end]) {
                    if let Some((ctrl, payload)) = body.split_once(';') {
                        let has_id = ctrl.split(',').any(|tok| tok.trim() == "i=31");
                        if has_id && payload.trim() == "OK" {
                            return true;
                        }
                    }
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Returns `true` if `buf` contains a Primary Device Attributes (DA1) reply advertising Sixel (`;4`).
pub fn parse_da1_has_sixel(buf: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b'[' && buf[i + 2] == b'?' {
            let start = i + 3;
            let mut end = start;
            while end < buf.len() && (buf[end].is_ascii_digit() || buf[end] == b';') {
                end += 1;
            }
            if end < buf.len() && buf[end] == b'c' {
                if let Ok(params) = std::str::from_utf8(&buf[start..end]) {
                    if params.split(';').skip(1).any(|p| p == "4") {
                        return true;
                    }
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    false
}

pub(crate) fn da1_reply_complete(buf: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b'[' && buf[i + 2] == b'?' {
            let mut end = i + 3;
            while end < buf.len() && (buf[end].is_ascii_digit() || buf[end] == b';') {
                end += 1;
            }
            if end < buf.len() && buf[end] == b'c' {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[cfg(unix)]
fn write_and_read_terminal_probe(query: &str, timeout: Duration) -> String {
    use std::io::Write as _;
    use std::os::fd::AsRawFd;
    use std::time::Instant;

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    const POLLIN: i16 = 0x0001;

    extern "C" {
        fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
        fn read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
    }

    let mut stdout = std::io::stdout();
    if stdout.write_all(query.as_bytes()).is_err() || stdout.flush().is_err() {
        return String::new();
    }

    let fd = std::io::stdin().as_raw_fd();
    let deadline = Instant::now() + timeout;
    let mut out = Vec::with_capacity(256);
    let mut chunk = [0u8; 256];

    while out.len() < 4096 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let wait_ms = remaining.as_millis().min(i32::MAX as u128) as i32;
        if wait_ms <= 0 {
            break;
        }
        let mut pfd = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        let rc = unsafe { poll(&mut pfd, 1, wait_ms) };
        if rc <= 0 || (pfd.revents & POLLIN) == 0 {
            break;
        }
        let n = unsafe { read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n <= 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n as usize]);
        if da1_reply_complete(&out) {
            break;
        }
    }

    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(windows)]
fn write_and_read_terminal_probe(query: &str, timeout: Duration) -> String {
    crate::win_console::write_and_read_windows_probe(query, timeout, da1_reply_complete)
}

#[cfg(not(any(unix, windows)))]
fn write_and_read_terminal_probe(_query: &str, _timeout: Duration) -> String {
    String::new()
}

/// Returns `true` when running inside a StackBite PTY seat where parent `WT_SESSION` or terminal
/// environment variables may be inherited and must not bypass live terminal capability probing.
pub fn is_stackbite_env() -> bool {
    is_stackbite_env_with(&|k| std::env::var(k).ok())
}

/// Testable StackBite environment predicate using a caller-supplied env lookup closure.
pub fn is_stackbite_env_with<F>(get_env: &F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    non_empty_env(get_env, "STACKBITE_ROOM_ID").is_some()
        || non_empty_env(get_env, "STACKBITE_HOME").is_some()
        || non_empty_env(get_env, "STACKBITE_PTY_BACKEND").is_some()
}

/// Pure protocol resolver taking an environment variable map (for deterministic testing and diagnostics).
pub fn resolve_protocol_from_env_map(
    pref: ImageProtocolPreference,
    env: &HashMap<&str, &str>,
) -> TerminalImageProtocol {
    resolve_protocol_with(pref, |k| env.get(k).map(|v| (*v).to_string()))
}

fn resolve_protocol_with<F>(pref: ImageProtocolPreference, get_env: F) -> TerminalImageProtocol
where
    F: Fn(&str) -> Option<String>,
{
    for key in ENV_PROTOCOL_KEYS {
        if let Some(raw) = non_empty_env(&get_env, key) {
            if let Some(parsed) = ImageProtocolPreference::parse_str(&raw) {
                if parsed != ImageProtocolPreference::Auto {
                    return protocol_from_pref(parsed);
                }
            }
        }
    }

    if pref != ImageProtocolPreference::Auto {
        return protocol_from_pref(pref);
    }

    // Multiplexer guard: avoid raw pixel escape sequences inside tmux/screen without DCS passthrough.
    if non_empty_env(&get_env, "TMUX").is_some() || non_empty_env(&get_env, "STY").is_some() {
        return TerminalImageProtocol::Halfblock;
    }

    // StackBite PTY guard: never trust inherited terminal env vars in static detection;
    // TUI startup relies strictly on live Kitty `a=q` + DA1 `;4` probing.
    if is_stackbite_env_with(&get_env) {
        return TerminalImageProtocol::Halfblock;
    }

    let term_program = lower_env(&get_env, "TERM_PROGRAM");
    let term = lower_env(&get_env, "TERM");

    // Kitty Graphics Protocol (Kitty, Ghostty, and WezTerm all support Kitty graphics).
    if non_empty_env(&get_env, "KITTY_WINDOW_ID").is_some()
        || non_empty_env(&get_env, "GHOSTTY_RESOURCES_DIR").is_some()
        || non_empty_env(&get_env, "WEZTERM_EXECUTABLE").is_some()
        || non_empty_env(&get_env, "WEZTERM_PANE").is_some()
        || matches!(term_program.as_str(), "kitty" | "ghostty" | "wezterm")
        || term.contains("xterm-kitty")
        || term.contains("ghostty")
    {
        return TerminalImageProtocol::Kitty;
    }

    // iTerm2 Inline Images (`OSC 1337`)
    if matches!(
        term_program.as_str(),
        "iterm.app" | "rio" | "mintty" | "hyper"
    ) {
        return TerminalImageProtocol::ITerm2;
    }

    // Known Linux Sixel terminals (`DCS q`)
    if matches!(
        term.as_str(),
        "foot" | "foot-extra" | "mlterm" | "yaft-256color"
    ) || matches!(term_program.as_str(), "foot" | "contour")
    {
        return TerminalImageProtocol::Sixel;
    }

    // Note: `WT_SESSION` intentionally falls through to `Halfblock` here so `Auto` mode
    // always verifies actual terminal capability via live Kitty `a=q` + DA1 `;4` probing.
    TerminalImageProtocol::Halfblock
}

fn protocol_from_pref(pref: ImageProtocolPreference) -> TerminalImageProtocol {
    match pref {
        ImageProtocolPreference::Auto | ImageProtocolPreference::Halfblock => {
            TerminalImageProtocol::Halfblock
        }
        ImageProtocolPreference::Kitty => TerminalImageProtocol::Kitty,
        ImageProtocolPreference::Iterm2 => TerminalImageProtocol::ITerm2,
        ImageProtocolPreference::Sixel => TerminalImageProtocol::Sixel,
    }
}

fn non_empty_env<F>(get_env: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    get_env(key).and_then(|v| {
        let trimmed = v.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn lower_env<F>(get_env: &F, key: &str) -> String
where
    F: Fn(&str) -> Option<String>,
{
    get_env(key)
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

fn grid_cell_px(width: u32, height: u32, cols: u16, rows: u16) -> Option<(u16, u16)> {
    let (cw, ch) = compute_rounded_cell_px(width, height, cols, rows)?;
    (u32::from(cw) * u32::from(cols) == width && u32::from(ch) * u32::from(rows) == height)
        .then_some((cw, ch))
}

fn detect_cell_pixel_size() -> ((u16, u16), bool) {
    if let Some(parsed) = resolve_cell_pixel_size_with(|k| std::env::var(k).ok()) {
        return (parsed, true);
    }
    if let Ok(ws) = crossterm::terminal::window_size() {
        if let Some(px) = grid_cell_px(ws.width as u32, ws.height as u32, ws.columns, ws.rows) {
            return (px, true);
        }
    }
    (DEFAULT_FALLBACK_CELL_PX, false)
}

pub(crate) fn resolve_cell_pixel_size_with<F>(get_env: F) -> Option<(u16, u16)>
where
    F: Fn(&str) -> Option<String>,
{
    for key in ENV_CELL_PX_KEYS {
        if let Some(raw) = non_empty_env(&get_env, key) {
            if let Some(parsed) = parse_cell_pixel_size(&raw) {
                return Some(parsed);
            }
        }
    }
    None
}

pub(crate) fn parse_cell_pixel_size(raw: &str) -> Option<(u16, u16)> {
    let (w_str, h_str) = raw.trim().split_once(['x', 'X'])?;
    let w = w_str.trim().parse::<u16>().ok()?;
    let h = h_str.trim().parse::<u16>().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    Some((w.clamp(4, 64), h.clamp(8, 128)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cell_pixel_size_and_env_precedence() {
        assert_eq!(parse_cell_pixel_size("10x20"), Some((10, 20)));
        assert_eq!(parse_cell_pixel_size(" 9X18 "), Some((9, 18)));
        assert_eq!(parse_cell_pixel_size("0x16"), None);
        assert_eq!(parse_cell_pixel_size("bad"), None);

        let mut cell_env = HashMap::new();
        cell_env.insert("TEAMS_CELL_PIXEL_SIZE", "9x18");
        assert_eq!(
            resolve_cell_pixel_size_with(|k| cell_env.get(k).map(|v| (*v).to_string())),
            Some((9, 18))
        );
        cell_env.insert("OBSIDIAN_CELL_PIXEL_SIZE", "12x24");
        assert_eq!(
            resolve_cell_pixel_size_with(|k| cell_env.get(k).map(|v| (*v).to_string())),
            Some((12, 24))
        );
        cell_env.insert("BITEFOUNDRY_CELL_PIXEL_SIZE", "14x28");
        assert_eq!(
            resolve_cell_pixel_size_with(|k| cell_env.get(k).map(|v| (*v).to_string())),
            Some((14, 28))
        );
    }

    #[test]
    fn wt_144dpi_replies() {
        let cell = "\x1b[6;20;10t";
        let window = "\x1b[4;720;1280t";
        let da1 = "\x1b[?61;4;6;7;14;21;22;23;24;28;32;42;52c";
        let grid = Some((128, 36));
        let mut caps = TerminalGraphicsCaps::default();
        apply_terminal_probe_reply(&mut caps, &format!("{cell}{window}{da1}"), true, true, grid);
        assert_eq!(caps.protocol, TerminalImageProtocol::Sixel);
        assert_eq!((caps.cell_px, caps.cell_px_exact), ((10, 20), true));
        for reply in [cell, window] {
            let mut single = TerminalGraphicsCaps::default();
            apply_terminal_probe_reply(&mut single, reply, true, false, grid);
            assert_eq!((single.cell_px, single.cell_px_exact), ((10, 20), true));
        }
        apply_terminal_probe_reply(
            &mut caps,
            &format!("{window}\x1b[6;30;15t"),
            true,
            false,
            grid,
        );
        assert_eq!((caps.cell_px, caps.cell_px_exact), ((15, 30), true));
        // An explicit override disables the cell query, even when probing the protocol.
        apply_terminal_probe_reply(&mut caps, cell, false, true, grid);
        assert_eq!(caps.cell_px, (15, 30));

        let uneven = "\x1b[4;995;1590t";
        assert_eq!(
            parse_csi_win_size_reply(uneven.as_bytes(), 100, 50),
            Some((16, 20))
        );
        assert_eq!(grid_cell_px(1590, 1000, 100, 50), None);
        assert_eq!(grid_cell_px(1600, 995, 100, 50), None);
        let mut initial = TerminalGraphicsCaps::default();
        for target in [&mut initial, &mut caps] {
            apply_terminal_probe_reply(target, uneven, true, false, Some((100, 50)));
        }
        assert!(!initial.cell_px_exact);
        assert_eq!((caps.cell_px, caps.cell_px_exact), ((15, 30), true));
    }

    #[test]
    fn test_apply_terminal_probe_reply_upgrades_protocol_and_cell_px() {
        let mut caps = TerminalGraphicsCaps::default();
        apply_terminal_probe_reply(
            &mut caps,
            "\x1b[6;24;12t\x1b[?61;4c",
            true,
            true,
            Some((120, 40)),
        );
        assert_eq!(caps.cell_px, (12, 24));
        assert!(caps.cell_px_exact);
        assert_eq!(caps.protocol, TerminalImageProtocol::Sixel);

        let mut kitty_caps = TerminalGraphicsCaps::default();
        apply_terminal_probe_reply(
            &mut kitty_caps,
            "\x1b[4;960;1920t\x1b_Gi=31;OK\x1b\\\x1b[?62;4c",
            true,
            true,
            Some((160, 40)),
        );
        assert_eq!(kitty_caps.cell_px, (12, 24));
        assert!(kitty_caps.cell_px_exact);
        assert_eq!(kitty_caps.protocol, TerminalImageProtocol::Kitty);
    }
}
