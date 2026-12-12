//! Opening URLs and local files in the desktop's default app, and printing PDFs through the OS.
//!
//! Every function returns a [`DesktopError`] whose variants a caller can tell apart, so an app
//! can show or copy a URL when the session is headless, or open a PDF in a viewer when no print
//! handler is registered. Nothing here falls back to a different action on its own.
//!
//! ```no_run
//! use bitefoundry_runtime::desktop::{open_external_url, DesktopError};
//!
//! match open_external_url("https://example.com/docs") {
//!     Ok(()) => {}
//!     Err(DesktopError::Headless { reason }) => eprintln!("cannot open a browser: {reason}"),
//!     Err(err) => eprintln!("{err}"),
//! }
//! ```

use std::{
    error::Error,
    ffi::OsString,
    fmt, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::{safe_text::is_openable_url, util::strip_verbatim_prefix};

/// Why a desktop open or print request did not happen.
#[derive(Debug)]
pub enum DesktopError {
    /// The URL is not an `http`, `https` or `mailto` URL that is safe to hand to the OS.
    InvalidUrl,
    /// No desktop session to launch into; `reason` names the environment signal.
    Headless {
        /// Short fixed description, such as `"SSH_CONNECTION set"`.
        reason: &'static str,
    },
    /// The path does not point to an existing regular file.
    NotAFile(PathBuf),
    /// The file does not have a `.pdf` extension.
    NotPdf(PathBuf),
    /// The default PDF app registers no print command (the Windows 11 default, Microsoft Edge).
    NoPrintAssociation(PathBuf),
    /// The launcher or print command could not be started, or the opener reported failure.
    LaunchFailed(io::Error),
    /// The print command ran and exited with a failure status.
    CommandFailed {
        /// Exit code, or `-1` when the process was ended by a signal.
        status: i32,
        /// Trimmed standard error output of the command.
        stderr: String,
    },
}

impl fmt::Display for DesktopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("Not an http, https or mailto URL that can be opened"),
            Self::Headless { reason } => write!(f, "No desktop session available ({reason})"),
            Self::NotAFile(path) => write!(f, "Not a file: {}", path.display()),
            Self::NotPdf(path) => write!(f, "Not a PDF file: {}", path.display()),
            Self::NoPrintAssociation(path) => write!(
                f,
                "No print handler is registered for PDF files; open {} in a viewer to print",
                path.display()
            ),
            Self::LaunchFailed(err) => write!(f, "Could not launch the desktop command: {err}"),
            Self::CommandFailed { status, stderr } => {
                write!(f, "Desktop command failed (exit {status}): {stderr}")
            }
        }
    }
}

impl Error for DesktopError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::LaunchFailed(err) => Some(err),
            _ => None,
        }
    }
}

/// Pure, testable form of [`can_launch_desktop`]; same order of checks as
/// `bitefoundry_auth::pkce::should_open_browser_with_env`.
pub fn can_launch_desktop_with_env(
    is_unix_non_macos: bool,
    no_browser_val: Option<&str>,
    ssh_connection: Option<&str>,
    display: Option<&str>,
    wayland_display: Option<&str>,
    wsl_distro_name: Option<&str>,
) -> Result<(), DesktopError> {
    let has_non_empty = |v: Option<&str>| v.is_some_and(|s| !s.trim().is_empty());
    let opted_out = no_browser_val.is_some_and(|v| {
        ["1", "true", "yes"]
            .iter()
            .any(|truthy| v.trim().eq_ignore_ascii_case(truthy))
    });
    let reason = if opted_out {
        "opt-out env set"
    } else if has_non_empty(ssh_connection) {
        "SSH_CONNECTION set"
    } else if is_unix_non_macos
        && !(has_non_empty(display)
            || has_non_empty(wayland_display)
            || has_non_empty(wsl_distro_name))
    {
        "no DISPLAY/WAYLAND_DISPLAY"
    } else {
        return Ok(());
    };
    Err(DesktopError::Headless { reason })
}

/// Checks that launching a desktop app is likely to work in the current environment.
///
/// Respects `no_browser_env` (the name of an app-specific `*_NO_BROWSER` variable, when given),
/// `SSH_CONNECTION`, and on non-macOS Unix `DISPLAY`, `WAYLAND_DISPLAY` and `WSL_DISTRO_NAME`.
pub fn can_launch_desktop(no_browser_env: Option<&str>) -> Result<(), DesktopError> {
    let var = |key: &str| std::env::var(key).ok();
    can_launch_desktop_with_env(
        cfg!(all(unix, not(target_os = "macos"))),
        no_browser_env.and_then(var).as_deref(),
        var("SSH_CONNECTION").as_deref(),
        var("DISPLAY").as_deref(),
        var("WAYLAND_DISPLAY").as_deref(),
        var("WSL_DISTRO_NAME").as_deref(),
    )
}

/// Opens an `http`, `https` or `mailto` URL in the default desktop app.
pub fn open_external_url(url: &str) -> Result<(), DesktopError> {
    let url = validated_url(url)?;
    can_launch_desktop(None)?;
    open::that(url).map_err(DesktopError::LaunchFailed)
}

/// Opens an existing local file in its default desktop app.
pub fn open_local_file(path: &Path) -> Result<(), DesktopError> {
    let clean = clean_file_path(path)?;
    can_launch_desktop(None)?;
    open::that(&clean).map_err(DesktopError::LaunchFailed)
}

/// Sends an existing `.pdf` file to the OS print handler.
///
/// Windows asks the default PDF app to print and returns
/// [`DesktopError::NoPrintAssociation`] when that app has no print command; it never opens a
/// viewer instead. macOS runs `lpr`; other Unix systems run `lp`, or `lpr` when `lp` is not
/// installed. Both need a default CUPS printer and work without a display.
pub fn print_pdf(path: &Path) -> Result<(), DesktopError> {
    let clean = clean_pdf_path(path)?;
    let os = PrintOs::current();
    if os == PrintOs::Windows {
        can_launch_desktop(None)?;
    }
    run_print_plan(os, &clean)
}

fn validated_url(url: &str) -> Result<&str, DesktopError> {
    let trimmed = url.trim();
    if is_openable_url(trimmed) {
        Ok(trimmed)
    } else {
        Err(DesktopError::InvalidUrl)
    }
}

fn clean_file_path(path: &Path) -> Result<PathBuf, DesktopError> {
    if !path.is_file() {
        return Err(DesktopError::NotAFile(path.to_path_buf()));
    }
    let canonical = fs::canonicalize(path).map_err(DesktopError::LaunchFailed)?;
    Ok(match canonical.to_str() {
        Some(text) => PathBuf::from(strip_verbatim_prefix(text).as_ref()),
        None => canonical,
    })
}

fn clean_pdf_path(path: &Path) -> Result<PathBuf, DesktopError> {
    let clean = clean_file_path(path)?;
    let is_pdf = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
    if is_pdf {
        Ok(clean)
    } else {
        Err(DesktopError::NotPdf(path.to_path_buf()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrintOs {
    Windows,
    MacOs,
    OtherUnix,
}

impl PrintOs {
    fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::OtherUnix
        }
    }
}

struct PrintCommand {
    program: &'static str,
    args: Vec<OsString>,
    env: Option<(&'static str, OsString)>,
}

const WINDOWS_PRINT_PATH_ENV: &str = "BITEFOUNDRY_PRINT_PATH";
const WINDOWS_PRINT_NO_ASSOC_MARKER: &str = "BITEFOUNDRY_NO_PRINT_ASSOC";
const WINDOWS_ERROR_NO_ASSOCIATION: i32 = 1155;
// The path travels in an environment variable and reaches `ProcessStartInfo` as a plain string,
// so spaces, `[`, `]` and quotes in it are never parsed by PowerShell. Catch `Win32Exception`
// along the `InnerException` chain so `NativeErrorCode == 1155` (`ERROR_NO_ASSOCIATION`) is
// detected reliably on any Windows UI locale without misclassifying other Win32 failures.
const WINDOWS_PRINT_SCRIPT: &str = "$ErrorActionPreference = 'Stop'; \
    $psi = New-Object System.Diagnostics.ProcessStartInfo $env:BITEFOUNDRY_PRINT_PATH; \
    $psi.Verb = 'Print'; $psi.UseShellExecute = $true; \
    try { [void][System.Diagnostics.Process]::Start($psi) } catch { \
        $ex = $_.Exception; \
        while ($ex) { \
            if ($ex -is [System.ComponentModel.Win32Exception] -and $ex.NativeErrorCode -eq 1155) { \
                [Console]::Error.WriteLine('BITEFOUNDRY_NO_PRINT_ASSOC'); exit 1155 \
            } \
            $ex = $ex.InnerException \
        } \
        throw \
    }";

/// Commands to try in order; the next one runs only when the previous program is not installed.
/// CUPS `lpr` rejects `--` as an unknown option, and `clean` is absolute, so `lpr` gets none.
fn print_command_plan(os: PrintOs, clean: &Path) -> Vec<PrintCommand> {
    let path = clean.as_os_str().to_os_string();
    let lpr = |path: OsString| PrintCommand {
        program: "lpr",
        args: vec![path],
        env: None,
    };
    match os {
        PrintOs::Windows => vec![PrintCommand {
            program: "powershell.exe",
            args: [
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                WINDOWS_PRINT_SCRIPT,
            ]
            .map(OsString::from)
            .to_vec(),
            env: Some((WINDOWS_PRINT_PATH_ENV, path)),
        }],
        PrintOs::MacOs => vec![lpr(path)],
        PrintOs::OtherUnix => vec![
            PrintCommand {
                program: "lp",
                args: vec![OsString::from("--"), path.clone()],
                env: None,
            },
            lpr(path),
        ],
    }
}

fn run_print_plan(os: PrintOs, clean: &Path) -> Result<(), DesktopError> {
    let mut not_found = io::Error::from(io::ErrorKind::NotFound);
    for step in print_command_plan(os, clean) {
        let mut cmd = Command::new(step.program);
        cmd.args(&step.args).stdin(Stdio::null());
        if let Some((key, value)) = &step.env {
            cmd.env(key, value);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let output = match cmd.output() {
            Ok(output) => output,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                not_found = err;
                continue;
            }
            Err(err) => return Err(DesktopError::LaunchFailed(err)),
        };
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let code = output.status.code();
        if os == PrintOs::Windows && is_missing_print_association(code, &stderr) {
            return Err(DesktopError::NoPrintAssociation(clean.to_path_buf()));
        }
        return Err(DesktopError::CommandFailed {
            status: code.unwrap_or(-1),
            stderr,
        });
    }
    Err(DesktopError::LaunchFailed(not_found))
}

/// Detects Windows `ERROR_NO_ASSOCIATION` (Win32 error `1155` / `0x80070483`) independent of UI
/// locale without misclassifying unrelated Win32 errors (such as Access Denied).
fn is_missing_print_association(status_code: Option<i32>, stderr: &str) -> bool {
    status_code == Some(WINDOWS_ERROR_NO_ASSOCIATION)
        || [
            WINDOWS_PRINT_NO_ASSOC_MARKER,
            "No application is associated",
            "0x80070483",
        ]
        .iter()
        .any(|marker| stderr.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PDF: &[u8] = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\n\
trailer<</Root 1 0 R>>\n%%EOF\n";
    const AWKWARD_NAME: &str = "kit print [final] \u{bcf4}\u{ace0}\u{c11c}.pdf";

    fn headless_reason(result: Result<(), DesktopError>) -> Option<&'static str> {
        match result {
            Err(DesktopError::Headless { reason }) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn headless_detection_names_the_reason() {
        let check = can_launch_desktop_with_env;
        assert!(check(false, None, None, None, None, None).is_ok());
        assert!(check(false, Some("0"), Some("  "), None, None, None).is_ok());
        assert!(check(true, None, None, Some(":0"), None, None).is_ok());
        assert!(check(true, None, None, None, Some("wayland-0"), None).is_ok());
        assert!(check(true, None, None, None, None, Some("Ubuntu")).is_ok());

        assert_eq!(
            headless_reason(check(false, Some(" TRUE "), None, None, None, None)),
            Some("opt-out env set")
        );
        assert_eq!(
            headless_reason(check(
                true,
                None,
                Some("10.0.0.1 22"),
                Some(":0"),
                None,
                None
            )),
            Some("SSH_CONNECTION set")
        );
        assert_eq!(
            headless_reason(check(true, None, None, Some(" "), None, None)),
            Some("no DISPLAY/WAYLAND_DISPLAY")
        );
    }

    #[test]
    fn url_is_trimmed_then_validated() {
        assert_eq!(
            validated_url("  https://example.com/a?b=1\n").unwrap(),
            "https://example.com/a?b=1"
        );
        assert_eq!(
            validated_url(" mailto:a@example.com ").unwrap(),
            "mailto:a@example.com"
        );
        for bad in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "example.com",
        ] {
            assert!(
                matches!(validated_url(bad), Err(DesktopError::InvalidUrl)),
                "{bad}"
            );
            assert!(
                matches!(open_external_url(bad), Err(DesktopError::InvalidUrl)),
                "{bad}"
            );
        }
    }

    #[test]
    fn missing_and_non_pdf_paths_are_rejected_before_any_launch() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.pdf");
        assert!(
            matches!(open_local_file(&missing), Err(DesktopError::NotAFile(p)) if p == missing)
        );
        assert!(matches!(
            open_local_file(dir.path()),
            Err(DesktopError::NotAFile(_))
        ));
        assert!(matches!(
            print_pdf(&missing),
            Err(DesktopError::NotAFile(_))
        ));

        let text = dir.path().join("notes.txt");
        fs::write(&text, "x").unwrap();
        assert!(matches!(print_pdf(&text), Err(DesktopError::NotPdf(p)) if p == text));
    }

    #[test]
    fn clean_paths_keep_awkward_names_and_drop_the_verbatim_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let upper = dir.path().join("REPORT.PDF");
        fs::write(&upper, PDF).unwrap();
        assert!(clean_pdf_path(&upper).is_ok());

        let awkward = dir.path().join(AWKWARD_NAME);
        fs::write(&awkward, PDF).unwrap();
        let clean = clean_pdf_path(&awkward).unwrap();
        assert!(clean.is_absolute());
        assert_eq!(
            clean.file_name().and_then(|n| n.to_str()),
            Some(AWKWARD_NAME)
        );
        assert!(!clean.to_string_lossy().starts_with(r"\\?\"));
    }

    #[test]
    fn print_plan_never_passes_double_dash_to_lpr() {
        let path = Path::new("/tmp/a b [1].pdf");
        let dashes = OsString::from("--");

        let mac = print_command_plan(PrintOs::MacOs, path);
        assert_eq!(mac.len(), 1);
        assert_eq!(mac[0].program, "lpr");
        assert_eq!(mac[0].args, [path.as_os_str()]);

        let unix = print_command_plan(PrintOs::OtherUnix, path);
        assert_eq!(unix.len(), 2);
        assert_eq!(unix[0].program, "lp");
        assert_eq!(unix[0].args, [dashes.as_os_str(), path.as_os_str()]);
        assert_eq!(unix[1].program, "lpr");
        assert_eq!(unix[1].args, [path.as_os_str()]);
        assert!(unix.iter().all(|step| step.env.is_none()));
    }

    #[test]
    fn windows_print_plan_passes_the_path_only_through_the_environment() {
        let path = Path::new(r"C:\Temp\a b [1].pdf");
        let plan = print_command_plan(PrintOs::Windows, path);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].program, "powershell.exe");
        assert_eq!(
            plan[0].env,
            Some((WINDOWS_PRINT_PATH_ENV, path.as_os_str().to_os_string()))
        );
        let args: Vec<_> = plan[0].args.iter().map(|a| a.to_string_lossy()).collect();
        assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-Command"]);
        assert!(args[3].contains("$psi.Verb = 'Print'"));
        assert!(args[3].contains("$env:BITEFOUNDRY_PRINT_PATH"));
        assert!(!args[3].contains("Start-Process"));
        assert!(args.iter().all(|arg| !arg.contains("a b [1]")));
    }

    #[test]
    fn missing_print_association_is_recognized_from_status_or_stderr() {
        assert!(is_missing_print_association(Some(1155), ""));
        assert!(is_missing_print_association(
            Some(1),
            "BITEFOUNDRY_NO_PRINT_ASSOC"
        ));
        assert!(is_missing_print_association(
            Some(1),
            "Exception calling \"Start\" with \"1\" argument(s): \"No application is associated \
             with the specified file for this operation\""
        ));
        assert!(is_missing_print_association(Some(1), "hr=0x80070483"));
        assert!(!is_missing_print_association(
            Some(1),
            "+ FullyQualifiedErrorId : Win32Exception"
        ));
        assert!(!is_missing_print_association(
            Some(1),
            "lp: Error - no default destination available."
        ));
    }

    #[test]
    fn errors_display_an_actionable_message() {
        let path = PathBuf::from("a.pdf");
        assert!(DesktopError::NoPrintAssociation(path.clone())
            .to_string()
            .contains("open a.pdf in a viewer to print"));
        assert_eq!(
            DesktopError::NotPdf(path).to_string(),
            "Not a PDF file: a.pdf"
        );
        assert!(DesktopError::Headless {
            reason: "SSH_CONNECTION set"
        }
        .to_string()
        .contains("SSH_CONNECTION set"));
        let failed = DesktopError::CommandFailed {
            status: 1,
            stderr: "boom".into(),
        };
        assert_eq!(failed.to_string(), "Desktop command failed (exit 1): boom");
        let launch = DesktopError::LaunchFailed(io::Error::from(io::ErrorKind::NotFound));
        assert!(launch.source().is_some());
        assert!(DesktopError::InvalidUrl.source().is_none());
    }

    /// Live check; opens the default PDF app. Run by hand:
    /// `cargo test -p bitefoundry-runtime --features desktop live_open_and_print -- --ignored --nocapture`
    #[test]
    #[ignore = "launches the default PDF app and may send a page to the default printer"]
    fn live_open_and_print_with_awkward_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dir with space").join(AWKWARD_NAME);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, PDF).unwrap();

        let opened = open_local_file(&path);
        println!("open_local_file({}) = {opened:?}", path.display());
        let printed = print_pdf(&path);
        println!("print_pdf = {printed:?}");
        std::thread::sleep(std::time::Duration::from_secs(3));

        assert!(opened.is_ok());
        assert!(matches!(
            printed,
            Ok(()) | Err(DesktopError::NoPrintAssociation(_))
        ));
    }
}
