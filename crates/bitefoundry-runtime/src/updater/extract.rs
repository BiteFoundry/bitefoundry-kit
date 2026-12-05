//! Archive extraction and safe cross-platform executable replacement helpers.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use rand::RngCore;

use crate::util::hex_encode;

/// Resolves a symlinked executable path to its real target so self-updates and `.old` cleanup
/// operate on the underlying binary without severing the symlink (e.g. Homebrew Cellar links).
pub fn resolve_target_executable(path: &Path) -> PathBuf {
    if path
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        if let Ok(canonical) = std::fs::canonicalize(path) {
            return canonical;
        }
    }
    path.to_path_buf()
}

/// Silently cleans up any `<current_exe>.old` left behind by a previous Windows self-update.
/// No-op elsewhere: Unix updates unlink `.old` right after the swap.
pub fn cleanup_stale_old_binary() {
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        let exe = resolve_target_executable(&exe);
        let old_path = append_ext_suffix(&exe, ".old");
        if old_path.symlink_metadata().is_ok() {
            let _ = std::fs::remove_file(&old_path);
        }
    }
}

/// Appends a literal string suffix (such as `".new"` or `".old"`) to `path` without replacing
/// an existing extension.
pub fn append_ext_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Atomically replaces `target_exe` with `new_bytes`, preserving symlinks, rejecting symlink
/// staging attacks, and using Windows NTFS `.old` swap semantics so a running executable can be
/// replaced safely. On Unix, the `.old` backup is unlinked immediately after the swap.
pub fn replace_executable_at(target_exe: &Path, new_bytes: &[u8]) -> Result<()> {
    let target_exe = resolve_target_executable(target_exe);
    let new_path = append_ext_suffix(&target_exe, ".new");
    let old_path = append_ext_suffix(&target_exe, ".old");

    if let Ok(meta) = new_path.symlink_metadata() {
        if meta.file_type().is_symlink() {
            bail!(
                "Refusing to write update binary through symlink: {}",
                new_path.display()
            );
        }
        std::fs::remove_file(&new_path).with_context(|| {
            format!(
                "Failed to remove stale temporary binary: {}",
                new_path.display()
            )
        })?;
    }

    std::fs::write(&new_path, new_bytes).with_context(|| {
        format!(
            "Failed to write temporary new binary: {}",
            new_path.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&new_path, perms).with_context(|| {
            format!(
                "Failed to set executable permissions: {}",
                new_path.display()
            )
        })?;
    }

    if old_path.symlink_metadata().is_ok() {
        let _ = std::fs::remove_file(&old_path);
    }

    let had_existing = target_exe.symlink_metadata().is_ok();
    if had_existing {
        if let Err(err) = std::fs::rename(&target_exe, &old_path) {
            let _ = std::fs::remove_file(&new_path);
            return Err(err).with_context(|| {
                format!(
                    "Failed to move existing executable to backup: {} -> {}",
                    target_exe.display(),
                    old_path.display()
                )
            });
        }
    }

    if let Err(err) = std::fs::rename(&new_path, &target_exe) {
        if had_existing && old_path.symlink_metadata().is_ok() {
            let _ = std::fs::rename(&old_path, &target_exe);
        }
        let _ = std::fs::remove_file(&new_path);
        return Err(err).with_context(|| {
            format!(
                "Failed to replace with new executable: {} -> {}",
                new_path.display(),
                target_exe.display()
            )
        });
    }

    // On Unix, unlinking the old binary immediately is safe because running
    // processes keep their open inode valid, keeping the install dir clean.
    #[cfg(unix)]
    if had_existing {
        let _ = std::fs::remove_file(&old_path);
    }

    Ok(())
}

/// Extracts the target executable bytes from a downloaded release asset (raw binary, `.tar.gz`,
/// `.tgz`, or `.zip`). Searches `primary_binary` and `fallback_binaries` (without `.exe` suffix)
/// inside archives and rejects any symlinks contained in the extracted tree.
pub fn extract_binary_from_asset(
    primary_binary: &str,
    fallback_binaries: &[String],
    asset_name: &str,
    asset_bytes: &[u8],
) -> Result<Vec<u8>> {
    let lower = asset_name.to_ascii_lowercase();
    if !lower.ends_with(".tar.gz") && !lower.ends_with(".tgz") && !lower.ends_with(".zip") {
        return Ok(asset_bytes.to_vec());
    }

    let tmp = TempExtractDir::new(primary_binary)?;
    let archive_name = Path::new(asset_name)
        .file_name()
        .and_then(OsStr::to_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("update-archive");
    let archive_path = tmp.path().join(archive_name);
    std::fs::write(&archive_path, asset_bytes).with_context(|| {
        format!(
            "Failed to save temporary archive: {}",
            archive_path.display()
        )
    })?;

    let extract_dir = tmp.path().join("extracted");
    std::fs::create_dir_all(&extract_dir)?;

    let mut command = if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        tar_extract_command("tar", "-xzf", &archive_path, &extract_dir)
    } else {
        zip_extract_command(&archive_path, &extract_dir)
    };

    let output = command.output().with_context(|| {
        format!(
            "Failed to run `{}`",
            command.get_program().to_string_lossy()
        )
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = match stderr.trim() {
            "" => String::new(),
            trimmed => format!(": {trimmed}"),
        };
        bail!(
            "Failed to extract archive ({asset_name}): exit status {}{detail}",
            output.status
        );
    }

    let mut candidate_names = Vec::with_capacity(1 + fallback_binaries.len());
    candidate_names.push(platform_binary_filename(primary_binary));
    for fb in fallback_binaries {
        candidate_names.push(platform_binary_filename(fb));
    }

    for target_bin in &candidate_names {
        if let Some(found) = find_file_recursive(&extract_dir, target_bin)? {
            return std::fs::read(&found)
                .with_context(|| format!("Failed to read extracted binary: {}", found.display()));
        }
    }

    let primary_file = platform_binary_filename(primary_binary);
    bail!("Executable '{primary_file}' not found in extracted archive ({asset_name})")
}

fn platform_binary_filename(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

struct TempExtractDir {
    path: PathBuf,
}

impl TempExtractDir {
    fn new(prefix: &str) -> Result<Self> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let mut nonce = [0u8; 16];

        for _ in 0..32 {
            rand::rngs::OsRng.fill_bytes(&mut nonce);
            let candidate = base.join(format!("{prefix}-update-{pid}-{}", hex_encode(nonce)));

            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().mode(0o700).create(&candidate)
            };

            #[cfg(not(unix))]
            let created = std::fs::create_dir(&candidate);

            match created {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!(
                            "Failed to create temporary directory for update extraction: {}",
                            candidate.display()
                        )
                    });
                }
            }
        }

        bail!("Failed to allocate a unique temporary directory for update extraction after retries")
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempExtractDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn tar_extract_command(
    program: impl AsRef<OsStr>,
    flags: &str,
    archive: &Path,
    dir: &Path,
) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.arg(flags).arg(archive).arg("-C").arg(dir);
    #[cfg(unix)]
    {
        command.arg("--no-same-owner").arg("--no-same-permissions");
    }
    command
}

/// Builds the command that unpacks a `.zip` archive into `dir`.
///
/// On Windows, the first `tar` on `PATH` may be GNU tar from Git or MSYS2, which cannot read
/// `.zip` files. Prefer `System32\tar.exe` (bsdtar) by absolute path, falling back to
/// PowerShell's `Expand-Archive`.
fn zip_extract_command(archive: &Path, dir: &Path) -> std::process::Command {
    #[cfg(windows)]
    {
        match system32_tar().filter(|tar| tar.is_file()) {
            Some(tar) => tar_extract_command(tar, "-xf", archive, dir),
            None => powershell_expand_archive_command(archive, dir),
        }
    }
    #[cfg(not(windows))]
    {
        tar_extract_command("tar", "-xf", archive, dir)
    }
}

#[cfg(windows)]
fn system32_tar() -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir"))?;
    Some(PathBuf::from(root).join("System32").join("tar.exe"))
}

#[cfg(windows)]
fn powershell_expand_archive_command(archive: &Path, dir: &Path) -> std::process::Command {
    let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "''"));
    let mut command = std::process::Command::new("powershell");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            "$ProgressPreference = 'SilentlyContinue'; Expand-Archive -LiteralPath {} -DestinationPath {} -Force -ErrorAction Stop",
            quote(archive),
            quote(dir)
        ));
    command
}

fn find_file_recursive(dir: &Path, target_name: &str) -> Result<Option<PathBuf>> {
    for entry in std::fs::read_dir(dir)
        .with_context(|| format!("Failed to read extracted directory: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            bail!("Refusing symlink inside update archive: {}", path.display());
        }
        if ft.is_dir() {
            if let Some(found) = find_file_recursive(&path, target_name)? {
                return Ok(Some(found));
            }
        } else if ft.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(target_name))
                .unwrap_or(false)
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_extract_dir_creates_and_cleans_up_on_drop() {
        let dir_path = {
            let tmp = TempExtractDir::new("bf-test").unwrap();
            let path = tmp.path().to_path_buf();
            assert!(path.is_dir());
            let nested = path.join("nested");
            std::fs::create_dir(&nested).unwrap();
            std::fs::write(nested.join("payload.bin"), b"test").unwrap();
            path
        };
        assert!(!dir_path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn zip_extraction_uses_system32_tar_on_windows() {
        let root = std::env::var_os("SystemRoot").expect("SystemRoot is set on Windows");
        let system_tar = PathBuf::from(root).join("System32").join("tar.exe");

        let command = zip_extract_command(Path::new("update.zip"), Path::new("out"));
        if system_tar.is_file() {
            assert_eq!(Path::new(command.get_program()), system_tar);
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["-xf", "update.zip", "-C", "out"]
            );
        } else {
            assert_eq!(command.get_program(), "powershell");
        }
    }

    #[test]
    fn resolve_target_executable_preserves_symlink_and_refuses_new_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let real_dir = tmp.path().join("cellar");
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();

        let bin_name = platform_binary_filename("demo");
        let real_exe = real_dir.join(&bin_name);
        std::fs::write(&real_exe, b"OLD-BIN").unwrap();
        assert_eq!(resolve_target_executable(&real_exe), real_exe);

        let link_exe = bin_dir.join(&bin_name);
        let symlink_created = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&real_exe, &link_exe).unwrap();
                true
            }
            #[cfg(windows)]
            {
                match std::os::windows::fs::symlink_file(&real_exe, &link_exe) {
                    Ok(()) => true,
                    Err(err)
                        if err.kind() == std::io::ErrorKind::PermissionDenied
                            || err.raw_os_error() == Some(1314) =>
                    {
                        false
                    }
                    Err(err) => panic!("unexpected symlink_file error: {err}"),
                }
            }
        };
        if !symlink_created {
            return;
        }

        let resolved = resolve_target_executable(&link_exe);
        assert_eq!(resolved, std::fs::canonicalize(&real_exe).unwrap());

        replace_executable_at(&link_exe, b"NEW-BIN").unwrap();
        assert!(link_exe
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&real_exe).unwrap(), b"NEW-BIN");
        assert_eq!(std::fs::read(&link_exe).unwrap(), b"NEW-BIN");

        let decoy = tmp.path().join("decoy");
        std::fs::write(&decoy, b"DECOY").unwrap();
        let new_path = append_ext_suffix(&resolved, ".new");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&decoy, &new_path).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&decoy, &new_path).unwrap();

        let err = replace_executable_at(&resolved, b"TAMPER").unwrap_err();
        assert!(
            err.to_string()
                .contains("Refusing to write update binary through symlink"),
            "{err}"
        );
        assert_eq!(std::fs::read(&decoy).unwrap(), b"DECOY");
    }

    #[test]
    fn raw_asset_returns_bytes_directly() {
        let out = extract_binary_from_asset("demo", &[], "demo", b"raw-bin").unwrap();
        assert_eq!(out, b"raw-bin");
    }
}
