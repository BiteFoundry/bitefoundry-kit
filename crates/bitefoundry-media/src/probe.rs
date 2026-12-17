//! Terminal graphics capability detection, environment resolution, and active CSI/DA1/Kitty probing.

use std::collections::HashMap;
use std::io::IsTerminal;
use std::time::Duration;

use crate::protocol::{
    compute_rounded_cell_px, write_tmux_passthrough, ImageProtocolPreference, TerminalGraphicsCaps,
    TerminalGraphicsProtocol, TerminalImageProtocol, DEFAULT_FALLBACK_CELL_PX, ENV_CELL_PX_KEYS,
    ENV_PROTOCOL_KEYS, PROBE_TIMEOUT, PROBE_TIMEOUT_SSH,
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

const CELL_QUERY: &str = "\x1b[16t";
const NATIVE_QUERY: &str = "\x1b[16t\x1b[c";
const PROTOCOL_QUERY: &str = "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[>0q\x1b[c";

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

fn is_ssh_env(get_env: &impl Fn(&str) -> Option<String>) -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|key| non_empty_env(get_env, key).is_some())
}

fn probe_timeout(ssh: bool) -> Duration {
    if ssh {
        PROBE_TIMEOUT_SSH
    } else {
        PROBE_TIMEOUT
    }
}

fn can_probe() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Probes while the caller owns raw terminal input. Only native Sixel is used inside tmux.
pub fn probe_terminal_graphics_caps(pref: ImageProtocolPreference) -> TerminalGraphicsCaps {
    probe(pref, false).0
}

/// Returns the capabilities and whether graphics commands must use tmux passthrough.
/// Call with exclusive access to raw input before starting or resuming the event reader.
pub fn probe_terminal_graphics_caps_with_passthrough(
    pref: ImageProtocolPreference,
) -> (TerminalGraphicsCaps, bool) {
    probe(pref, true)
}

/// Returns an explicit (non-`Auto`) command-line `pref` as is; for `Auto`, the first
/// protocol environment override ([`ENV_PROTOCOL_KEYS`]), or `Auto` without one.
pub fn effective_cli_protocol_preference(pref: ImageProtocolPreference) -> ImageProtocolPreference {
    cli_protocol_preference_with(pref, &env)
}

fn cli_protocol_preference_with(
    pref: ImageProtocolPreference,
    get_env: &impl Fn(&str) -> Option<String>,
) -> ImageProtocolPreference {
    match pref {
        ImageProtocolPreference::Auto => protocol_override(get_env).unwrap_or(pref),
        _ => pref,
    }
}

/// Like [`probe_terminal_graphics_caps_with_passthrough`], but an explicit command-line
/// `pref` wins over the protocol environment overrides, both for the chosen protocol and
/// while probing. See [`effective_cli_protocol_preference`].
pub fn probe_terminal_graphics_caps_cli_with_passthrough(
    pref: ImageProtocolPreference,
) -> (TerminalGraphicsCaps, bool) {
    probe_resolved(effective_cli_protocol_preference(pref), true)
}

fn probe(pref: ImageProtocolPreference, allow_passthrough: bool) -> (TerminalGraphicsCaps, bool) {
    probe_resolved(protocol_override(&env).unwrap_or(pref), allow_passthrough)
}

/// Probes with `pref` final: the protocol environment overrides are not applied again.
fn probe_resolved(
    pref: ImageProtocolPreference,
    allow_passthrough: bool,
) -> (TerminalGraphicsCaps, bool) {
    let mut caps = detect_graphics_caps(pref);
    if pref != ImageProtocolPreference::Auto {
        caps.protocol = protocol_from_pref(pref);
    }
    let tmux = non_empty_env(&env, "TMUX").is_some();
    let screen = non_empty_env(&env, "STY").is_some();
    if screen || tmux {
        caps.protocol = TerminalImageProtocol::Halfblock;
    }
    if screen || !can_probe() {
        return (caps, false);
    }

    let need_cell_px = resolve_cell_pixel_size_with(env).is_none();
    let timeout = probe_timeout(is_ssh_env(&env));
    if tmux {
        let passthrough = probe_tmux(
            &mut caps,
            pref,
            need_cell_px,
            allow_passthrough,
            timeout,
            write_and_read_terminal_probe,
        );
        return (caps, passthrough);
    }

    let need_proto =
        pref == ImageProtocolPreference::Auto && caps.protocol == TerminalImageProtocol::Halfblock;
    if !caps.cell_px_exact || need_proto {
        let mut query = String::new();
        if need_cell_px {
            query.push_str("\x1b[16t\x1b[14t");
        }
        query.push_str(if need_proto { PROTOCOL_QUERY } else { "\x1b[c" });
        let reply = write_and_read_terminal_probe(&query, timeout, da1_reply_complete);
        apply_terminal_probe_reply(
            &mut caps,
            &reply,
            need_cell_px,
            need_proto,
            crossterm::terminal::size().ok(),
        );
    }
    (caps, false)
}

fn probe_tmux(
    caps: &mut TerminalGraphicsCaps,
    pref: ImageProtocolPreference,
    need_cell_px: bool,
    allow_passthrough: bool,
    timeout: Duration,
    mut exchange: impl FnMut(&str, Duration, fn(&[u8]) -> bool) -> String,
) -> bool {
    use ImageProtocolPreference::{Auto, Halfblock, Kitty, Sixel};
    if pref == Halfblock {
        return false;
    }
    let start = std::time::Instant::now();
    // Reserve time for the outer terminal even when tmux ignores the native query.
    let native = exchange(
        NATIVE_QUERY,
        if allow_passthrough {
            timeout / 2
        } else {
            timeout
        },
        da1_reply_complete,
    );
    apply_terminal_probe_reply(caps, &native, need_cell_px, false, None);
    if matches!(pref, Auto | Sixel) && parse_da1_has_sixel(native.as_bytes()) {
        caps.protocol = TerminalImageProtocol::Sixel;
        return false;
    }
    let remaining = timeout.saturating_sub(start.elapsed());
    if !allow_passthrough || remaining.is_zero() {
        return false;
    }

    // Without a completed native DA1 a late response could still belong to tmux.
    let trust_da1 = da1_reply_complete(native.as_bytes());
    // A DA1 can arrive before Kitty. Only the highest-priority reply can finish early, unless
    // the protocol is fixed and any recognised outer reply will do.
    let complete: fn(&[u8]) -> bool = match (pref, trust_da1) {
        (Auto | Kitty, _) => |buf| parse_kitty_query_ok(buf) && da1_reply_complete(buf),
        (_, true) => outer_reply_complete::<true>,
        (_, false) => outer_reply_complete::<false>,
    };
    let query = wrapped_query(&format!("{CELL_QUERY}{PROTOCOL_QUERY}"));
    let outer = exchange(&query, remaining, complete);
    let Some(protocol) = reply_protocol(&outer, trust_da1) else {
        return false;
    };
    caps.protocol = if pref == Auto {
        protocol
    } else {
        protocol_from_pref(pref)
    };
    apply_terminal_probe_reply(caps, &outer, need_cell_px, false, None);
    true
}

fn outer_reply_complete<const TRUST_DA1: bool>(buf: &[u8]) -> bool {
    da1_reply_complete(buf) && reply_protocol(&String::from_utf8_lossy(buf), TRUST_DA1).is_some()
}

fn wrapped_query(query: &str) -> String {
    let mut bytes = Vec::new();
    write_tmux_passthrough(&mut bytes, query.as_bytes(), true).expect("writing to Vec");
    String::from_utf8(bytes).expect("ASCII query")
}

/// Refreshes cell size after resize or zoom. Pause the input reader before active probing.
/// Returns whether the dimensions or their exactness changed.
pub fn refresh_cell_pixel_size(caps: &mut TerminalGraphicsCaps) -> bool {
    refresh_cell_pixel_size_with_passthrough(caps, false)
}

/// Refreshes cell geometry using the same transport as the initial probe.
/// Never divide an outer window's pixel size by a tmux pane's grid.
pub fn refresh_cell_pixel_size_with_passthrough(
    caps: &mut TerminalGraphicsCaps,
    tmux_passthrough: bool,
) -> bool {
    let prev = (caps.cell_px, caps.cell_px_exact);
    if let (px, true) = detect_cell_pixel_size() {
        caps.cell_px = px;
        caps.cell_px_exact = true;
    } else if can_probe() && non_empty_env(&env, "STY").is_none() {
        let timeout = probe_timeout(is_ssh_env(&env));
        refresh_probe(
            caps,
            tmux_passthrough,
            timeout,
            write_and_read_terminal_probe,
        );
    }
    (caps.cell_px, caps.cell_px_exact) != prev
}

/// Every refresh query ends with DA1, so its reply is the end of the exchange.
fn refresh_probe(
    caps: &mut TerminalGraphicsCaps,
    tmux_passthrough: bool,
    timeout: Duration,
    exchange: impl FnOnce(&str, Duration, fn(&[u8]) -> bool) -> String,
) {
    let (reply, grid) = if tmux_passthrough {
        (
            exchange(&wrapped_query(NATIVE_QUERY), timeout, da1_reply_complete),
            None,
        )
    } else if non_empty_env(&env, "TMUX").is_some() {
        (exchange(NATIVE_QUERY, timeout, da1_reply_complete), None)
    } else {
        (
            exchange("\x1b[16t\x1b[14t\x1b[c", timeout, da1_reply_complete),
            crossterm::terminal::size().ok(),
        )
    };
    apply_terminal_probe_reply(caps, &reply, true, false, grid);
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
        } else if !caps.cell_px_exact {
            if let Some(px) =
                term_size.and_then(|(cols, rows)| parse_csi_win_size_reply(bytes, cols, rows))
            {
                caps.cell_px = px;
            }
        }
    }

    if need_proto {
        if let Some(protocol) = reply_protocol(reply, true) {
            caps.protocol = protocol;
        }
    }
}

fn reply_protocol(reply: &str, trust_da1: bool) -> Option<TerminalImageProtocol> {
    if parse_kitty_query_ok(reply.as_bytes()) {
        return Some(TerminalImageProtocol::Kitty);
    }
    for frame in reply.split("\x1bP>|").skip(1) {
        let Some((version, _)) = frame.split_once("\x1b\\") else {
            continue;
        };
        if version.chars().any(char::is_control) {
            continue;
        }
        let name = version
            .trim()
            .split([' ', '('])
            .next()?
            .to_ascii_lowercase();
        match name.as_str() {
            "iterm2" | "rio" | "mintty" | "hyper" => return Some(TerminalImageProtocol::ITerm2),
            "kitty" | "ghostty" | "wezterm" => return Some(TerminalImageProtocol::Kitty),
            _ => {}
        }
    }
    (trust_da1 && parse_da1_has_sixel(reply.as_bytes())).then_some(TerminalImageProtocol::Sixel)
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
fn write_and_read_terminal_probe(
    query: &str,
    timeout: Duration,
    complete: fn(&[u8]) -> bool,
) -> String {
    use std::io::Write as _;
    use std::os::fd::AsRawFd;

    let mut stdout = std::io::stdout();
    if stdout.write_all(query.as_bytes()).is_err() || stdout.flush().is_err() {
        return String::new();
    }

    read_unix_probe(std::io::stdin().as_raw_fd(), timeout, complete)
}

#[cfg(unix)]
fn read_unix_probe(fd: i32, timeout: Duration, complete: fn(&[u8]) -> bool) -> String {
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

    let deadline = Instant::now() + timeout;
    let mut out = Vec::with_capacity(256);
    let mut byte = [0u8; 1];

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
        if rc < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if rc <= 0 || (pfd.revents & POLLIN) == 0 {
            break;
        }
        let n = unsafe { read(fd, byte.as_mut_ptr().cast(), 1) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if n <= 0 {
            break;
        }
        out.push(byte[0]);
        if complete(&out) {
            break;
        }
    }

    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(windows)]
fn write_and_read_terminal_probe(
    query: &str,
    timeout: Duration,
    complete: fn(&[u8]) -> bool,
) -> String {
    crate::win_console::write_and_read_windows_probe(query, timeout, complete)
}

#[cfg(not(any(unix, windows)))]
fn write_and_read_terminal_probe(
    _query: &str,
    _timeout: Duration,
    _complete: fn(&[u8]) -> bool,
) -> String {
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

fn protocol_override(get_env: &impl Fn(&str) -> Option<String>) -> Option<ImageProtocolPreference> {
    ENV_PROTOCOL_KEYS.iter().find_map(|key| {
        ImageProtocolPreference::parse_str(&get_env(key)?)
            .filter(|pref| *pref != ImageProtocolPreference::Auto)
    })
}

fn resolve_protocol_with<F>(pref: ImageProtocolPreference, get_env: F) -> TerminalImageProtocol
where
    F: Fn(&str) -> Option<String>,
{
    let pref = protocol_override(&get_env).unwrap_or(pref);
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
    let px = passive_cell_px(&env, || crossterm::terminal::window_size().ok());
    (px.unwrap_or(DEFAULT_FALLBACK_CELL_PX), px.is_some())
}

fn passive_cell_px(
    get_env: &impl Fn(&str) -> Option<String>,
    window: impl FnOnce() -> Option<crossterm::terminal::WindowSize>,
) -> Option<(u16, u16)> {
    resolve_cell_pixel_size_with(get_env).or_else(|| {
        // OpenSSH can report a synthetic 640x480 grid even when it divides exactly.
        if is_ssh_env(get_env) {
            return None;
        }
        let ws = window()?;
        grid_cell_px(ws.width as u32, ws.height as u32, ws.columns, ws.rows)
    })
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

    #[cfg(unix)]
    #[test]
    fn probe_leaves_trailing_input_in_kernel_queue() {
        use std::io::{Read, Write};
        use std::os::{fd::AsRawFd, unix::net::UnixStream};

        let (mut tx, mut rx) = UnixStream::pair().unwrap();
        let reply = "\x1b[6;20;10t\x1b_Gi=31;OK\x1b\\\x1b[?1;4c";
        let suffix = "1가hello\n";
        tx.write_all(format!("{reply}{suffix}").as_bytes()).unwrap();
        drop(tx);
        assert_eq!(
            read_unix_probe(rx.as_raw_fd(), Duration::from_secs(1), da1_reply_complete),
            reply
        );
        let mut remaining = Vec::new();
        rx.read_to_end(&mut remaining).unwrap();
        assert_eq!(remaining, suffix.as_bytes());
    }

    #[test]
    fn ssh_ignores_synthetic_window_but_honors_explicit_size() {
        let synthetic = || {
            Some(crossterm::terminal::WindowSize {
                width: 640,
                height: 480,
                columns: 80,
                rows: 24,
            })
        };
        for key in ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"] {
            let remote = |k: &str| (k == key).then(|| "session".to_string());
            assert_eq!(
                probe_timeout(is_ssh_env(&remote)),
                Duration::from_millis(800)
            );
            assert_eq!(passive_cell_px(&remote, synthetic), None);
            let explicit = |k: &str| {
                if k == "DOCX_CELL_PIXEL_SIZE" {
                    Some("11x21".into())
                } else {
                    remote(k)
                }
            };
            assert_eq!(passive_cell_px(&explicit, synthetic), Some((11, 21)));
        }
        let local = |_: &str| Some(" ".into());
        assert_eq!(
            probe_timeout(is_ssh_env(&local)),
            Duration::from_millis(150)
        );
        assert_eq!(passive_cell_px(&local, synthetic), Some((8, 20)));
    }

    #[test]
    fn xtversion_requires_complete_known_name_and_yields_to_kitty_ok() {
        use TerminalImageProtocol::{ITerm2, Kitty, Sixel};
        for name in [
            "iTerm2", "Rio", "mintty", "Hyper", "kitty", "ghostty", "WezTerm",
        ] {
            let version = format!("\x1bP>|{name}(1.2.3)\x1b\\\x1b[?62;4c");
            let expected = if matches!(name, "kitty" | "ghostty" | "WezTerm") {
                Kitty
            } else {
                ITerm2
            };
            assert_eq!(reply_protocol(&version, true), Some(expected));
            assert_eq!(
                reply_protocol(&format!("{version}\x1b_Gi=31;OK\x1b\\"), true),
                Some(Kitty)
            );
        }
        for reply in [
            "\x1bP>|kitty",
            "\x1bP>|kitty 1\x1b[?62c\x1b\\",
            "\x1bP>|Hyperion\x1b\\",
            "iTerm2\x1b\\",
        ] {
            assert_eq!(reply_protocol(reply, true), None);
        }
        assert_eq!(
            reply_protocol("\x1bP>|unknown\x1b\\\x1b[?62;4c", true),
            Some(Sixel)
        );
    }

    #[test]
    fn tmux_separates_native_and_wrapped_replies_within_one_budget() {
        use ImageProtocolPreference as Pref;
        use TerminalImageProtocol::{Halfblock, ITerm2, Kitty, Sixel};
        let native = "\x1b[6;18;9t\x1b[?62;4c";
        let plain = "\x1b[?62;14c";
        let kitty = "\x1b[?62;4c\x1b[6;24;12t\x1b_Gi=31;OK\x1b\\";
        let iterm = "\x1bP>|iTerm2 3.5\x1b\\";
        for (pref, allow, first, second, expected) in [
            (Pref::Auto, true, native, None, (Sixel, false)),
            (Pref::Sixel, true, native, None, (Sixel, false)),
            (Pref::Auto, false, native, None, (Sixel, false)),
            (Pref::Kitty, false, plain, None, (Halfblock, false)),
            (Pref::Auto, true, plain, Some(kitty), (Kitty, true)),
            (Pref::Auto, true, plain, Some(iterm), (ITerm2, true)),
            (Pref::Auto, true, plain, Some(native), (Sixel, true)),
            (Pref::Sixel, true, plain, Some(native), (Sixel, true)),
            (Pref::Kitty, true, native, Some(kitty), (Kitty, true)),
            (Pref::Iterm2, true, native, Some(iterm), (ITerm2, true)),
            (Pref::Iterm2, true, "", Some(iterm), (ITerm2, true)),
            (Pref::Sixel, true, "", Some(native), (Halfblock, false)),
            (Pref::Kitty, true, native, Some(""), (Halfblock, false)),
            (Pref::Auto, true, plain, Some(""), (Halfblock, false)),
            (
                Pref::Auto,
                true,
                plain,
                Some("\x1b[6;20;10t"),
                (Halfblock, false),
            ),
            (
                Pref::Auto,
                true,
                "",
                Some("\x1b[?62;4c"),
                (Halfblock, false),
            ),
            (
                Pref::Auto,
                true,
                plain,
                Some("\x1b_Gi=31;OK"),
                (Halfblock, false),
            ),
        ] {
            let mut caps = TerminalGraphicsCaps::default();
            let mut calls = 0;
            let wrapped = probe_tmux(
                &mut caps,
                pref,
                true,
                allow,
                PROBE_TIMEOUT_SSH,
                |query, wait, complete| {
                    calls += 1;
                    assert!(wait <= PROBE_TIMEOUT_SSH);
                    if calls == 1 {
                        assert_eq!(query, "\x1b[16t\x1b[c");
                        assert!(complete(plain.as_bytes()));
                        return first.to_owned();
                    }
                    assert_eq!(query, "\x1bPtmux;\x1b\x1b[16t\x1b\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\x1b\\\x1b\x1b[>0q\x1b\x1b[c\x1b\\");
                    if matches!(pref, Pref::Auto | Pref::Kitty) {
                        for end in 0..kitty.len() {
                            assert!(!complete(&kitty.as_bytes()[..end]));
                        }
                        assert!(complete(kitty.as_bytes()));
                    } else {
                        // A fixed protocol stops at the outer DA1 once a reply names one.
                        let trusted = da1_reply_complete(first.as_bytes());
                        assert_eq!(complete(b"\x1b[?62;4c"), trusted);
                        assert!(!complete(plain.as_bytes()));
                        assert!(!complete(iterm.as_bytes()));
                        assert!(complete(format!("{iterm}{plain}").as_bytes()));
                    }
                    second.unwrap().to_owned()
                },
            );
            assert_eq!(calls, 1 + usize::from(second.is_some()));
            assert_eq!((caps.protocol, wrapped), expected);
            if second == Some(kitty) {
                assert_eq!((caps.cell_px, caps.cell_px_exact), ((12, 24), true));
            } else if first == native {
                assert_eq!((caps.cell_px, caps.cell_px_exact), ((9, 18), true));
            }
        }
    }

    #[test]
    fn explicit_cli_preference_beats_env_override_but_auto_follows_it() {
        use ImageProtocolPreference as Pref;
        let key = "BITEFOUNDRY_IMAGE_PROTOCOL";
        let sixel = |k: &str| (k == key).then(|| "sixel".to_string());
        for pref in [Pref::Kitty, Pref::Iterm2, Pref::Halfblock] {
            assert_eq!(cli_protocol_preference_with(pref, &sixel), pref);
            // The env-first resolver keeps its contract.
            assert_eq!(
                resolve_protocol_with(pref, sixel),
                TerminalImageProtocol::Sixel
            );
        }
        assert_eq!(
            cli_protocol_preference_with(Pref::Auto, &sixel),
            Pref::Sixel
        );
        let auto = |k: &str| (k == key).then(|| "auto".to_string());
        assert_eq!(cli_protocol_preference_with(Pref::Auto, &auto), Pref::Auto);
    }

    #[test]
    fn tmux_refresh_reads_through_the_da1_sentinel() {
        let (cell, da1, typed) = ("\x1b[6;20;10t", "\x1b[?62;4c", "typed");
        // A DA1-only reply keeps the size; a missing DA1 reads until the timeout.
        for (input, read, px) in [
            (format!("{da1}{typed}"), da1.to_owned(), (9, 18)),
            (
                format!("{cell}{da1}{typed}"),
                format!("{cell}{da1}"),
                (10, 20),
            ),
            (cell.to_owned(), cell.to_owned(), (10, 20)),
            (String::new(), String::new(), (9, 18)),
        ] {
            let mut caps = TerminalGraphicsCaps {
                cell_px: (9, 18),
                cell_px_exact: true,
                ..TerminalGraphicsCaps::default()
            };
            refresh_probe(&mut caps, true, PROBE_TIMEOUT, |query, wait, complete| {
                assert_eq!(query, "\x1bPtmux;\x1b\x1b[16t\x1b\x1b[c\x1b\\");
                assert_eq!(wait, PROBE_TIMEOUT);
                // Read byte by byte, as the terminal readers do.
                let mut out = Vec::new();
                for &b in input.as_bytes() {
                    out.push(b);
                    if complete(&out) {
                        break;
                    }
                }
                assert_eq!(out, read.as_bytes());
                read.clone()
            });
            assert_eq!((caps.cell_px, caps.cell_px_exact), (px, true), "{input:?}");
        }
    }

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
        assert_eq!(initial.cell_px, (16, 20));
        let mut pane = TerminalGraphicsCaps::default();
        apply_terminal_probe_reply(&mut pane, window, true, false, None);
        assert_eq!(pane, TerminalGraphicsCaps::default());
        apply_terminal_probe_reply(&mut caps, "", true, false, grid);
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
