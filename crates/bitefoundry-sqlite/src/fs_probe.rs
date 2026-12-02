use std::path::Path;

/// Returns whether `path` is on a supported Linux network filesystem.
#[cfg(target_os = "linux")]
pub fn is_network_filesystem(path: &Path) -> bool {
    use std::fs;

    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    let Some(canonical) = fs::canonicalize(&path).ok().or_else(|| {
        path.ancestors()
            .skip(1)
            .filter_map(|ancestor| fs::canonicalize(ancestor).ok())
            .find(|ancestor| ancestor.is_dir())
    }) else {
        return false;
    };
    fs::read("/proc/self/mountinfo").is_ok_and(|mountinfo| {
        is_network_fs_in_mountinfo(
            &canonical.to_string_lossy(),
            &String::from_utf8_lossy(&mountinfo),
        )
    })
}

/// Returns `false` on platforms other than Linux.
#[cfg(not(target_os = "linux"))]
pub fn is_network_filesystem(_: &Path) -> bool {
    false
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn is_network_fs_in_mountinfo(canonical_path: &str, mountinfo: &str) -> bool {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            // Decode backslashes last so escaped text is only decoded once.
            let mount_point = before
                .split(' ')
                .nth(4)?
                .replace(r"\040", " ")
                .replace(r"\011", "\t")
                .replace(r"\012", "\n")
                .replace(r"\134", "\\");
            let fstype = after.split(' ').next()?;
            (canonical_path == mount_point
                || mount_point == "/"
                || canonical_path
                    .strip_prefix(mount_point.as_str())
                    .is_some_and(|suffix| suffix.starts_with('/')))
            .then_some((mount_point.len(), fstype))
        })
        .max_by_key(|(len, _)| *len)
        .is_some_and(|(_, fstype)| {
            matches!(
                fstype,
                "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "fuse.sshfs"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::is_network_fs_in_mountinfo;

    #[test]
    fn detects_network_filesystems_by_longest_mount_prefix() {
        let mountinfo = r"1 0 8:1 / / rw - ext4 /dev/sda rw
2 1 8:2 / /local rw - xfs /dev/sdb rw
3 1 0:1 / /remote/us01home50 rw - nfs4 server:/home rw
4 3 0:2 / /remote/us01home50/shinick/tmp rw - tmpfs tmpfs rw
5 1 0:3 / /with\040space rw - nfs server:/share rw
6 1 0:4 / /cifs rw - cifs //server/share rw
7 1 0:5 / /smb3 rw - smb3 //server/share rw
8 1 0:6 / /ssh rw - fuse.sshfs user@server:/share rw
9 1 0:7 / /smbfs rw - smbfs //server/share rw
10 1 0:8 / /escapes\011\012\134040 rw - nfs server:/share rw";

        for (path, expected) in [
            ("/home/app.db", false),
            ("/local/app.db", false),
            ("/remote/us01home50/shinick/app.db", true),
            ("/remote/us01home50/shinick/tmp/app.db", false),
            ("/remote/us01home50-other/app.db", false),
            ("/with space", true),
            ("/cifs/app.db", true),
            ("/smb3/app.db", true),
            ("/ssh/app.db", true),
            ("/smbfs/app.db", true),
            ("/escapes\t\n\\040/app.db", true),
        ] {
            assert_eq!(
                is_network_fs_in_mountinfo(path, mountinfo),
                expected,
                "{path:?}"
            );
        }
    }
}
