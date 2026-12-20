use std::{
    collections::HashSet,
    fs,
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) const MARKER: &str = "libraries/.zerqon-bundle";
const FILE_LIMIT: u64 = 64 * 1024 * 1024;
const TOTAL_LIMIT: u64 = 256 * 1024 * 1024;

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn checked_path(directory: &Path, name: &str) -> io::Result<PathBuf> {
    let mut path = directory.to_owned();
    for part in name.split('/') {
        if part.is_empty() || part.ends_with(['.', ' ']) || part.contains(['\\', ':', '\0']) {
            return Err(invalid("invalid bundled path"));
        }
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                #[cfg(windows)]
                let linked = {
                    use std::os::windows::fs::MetadataExt;
                    metadata.file_attributes() & 0x400 != 0
                };
                #[cfg(not(windows))]
                let linked = metadata.is_symlink();
                if linked || !(metadata.is_dir() || metadata.is_file()) {
                    return Err(invalid(format!(
                        "unsupported bundle destination {}",
                        path.display()
                    )));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(path)
}

fn has_java_plugin(directory: &Path) -> io::Result<bool> {
    let plugins = directory.join("plugins/java-plugins");
    if plugins.try_exists()? {
        for entry in fs::read_dir(plugins)? {
            if entry?.path().extension().is_some_and(|ext| ext == "jar") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn install(path: &Path, bytes: &[u8]) -> io::Result<usize> {
    if path.try_exists()? {
        let metadata = fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(invalid(format!("expected a file at {}", path.display())));
        }
        if metadata.len() == bytes.len() as u64 && fs::read(path)? == bytes {
            return Ok(0);
        }
    }
    let parent = path
        .parent()
        .ok_or_else(|| invalid("missing bundle parent"))?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(1)
}

fn unpack(directory: &Path, bytes: &[u8], deferred: bool) -> io::Result<usize> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(invalid)?;
    if archive.is_empty() || archive.len() > 512 {
        return Err(invalid("invalid bundle file count"));
    }
    let mut total = 0;
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(invalid)?;
        let name = entry.name().map_err(invalid)?;
        let allowed = matches!(
            name.as_ref(),
            "README.md" | "LICENSE" | "PAPER-LICENSES.txt" | "THIRD-PARTY-NOTICES.txt"
        ) || (!name.contains('/') && name.ends_with(".md"))
            || name.starts_with("docs/")
            || name.starts_with("scripts/")
            || name.starts_with("tools/registry-data/")
            || name.starts_with("tools/paper-bridge/")
            || name == "crates/zerqon-profiler/NOTICE.md"
            || (name.starts_with("libraries/") && name.ends_with(".jar"));
        if !allowed
            || entry.enclosed_name().is_none()
            || entry.is_dir()
            || entry
                .unix_mode()
                .is_some_and(|mode| mode & 0o170000 == 0o120000)
            || !seen.insert(name.to_ascii_lowercase())
            || !(1..=FILE_LIMIT).contains(&entry.size())
        {
            return Err(invalid(format!("invalid bundle entry {name}")));
        }
        total += entry.size();
        if total > TOTAL_LIMIT {
            return Err(invalid("bundle exceeds size limit"));
        }
        let path = checked_path(directory, &name)?;
        if !deferred || !name.starts_with("libraries/") {
            selected.push((index, path));
        }
    }
    let mut written = 0;
    let mut buffer = Vec::new();
    for (index, path) in selected {
        let entry = archive.by_index(index).map_err(invalid)?;
        let size = entry.size();
        buffer.clear();
        entry.take(size + 1).read_to_end(&mut buffer)?;
        if buffer.len() as u64 != size {
            return Err(invalid("incorrect bundled file size"));
        }
        written += install(&path, &buffer)?;
    }
    Ok(written)
}

pub(crate) fn extract(
    directory: &Path,
    files: &[(&str, &[u8])],
    fingerprint: &str,
) -> io::Result<usize> {
    if files.is_empty() {
        return Ok(0);
    }
    let marker = checked_path(directory, MARKER)?;
    let mut deferred = false;
    let written = match files {
        [("zerqon-full.zip", payload)] => unpack(directory, payload, false)?,
        [("zerqon-lazy.zip", payload)] => {
            deferred = !has_java_plugin(directory)?;
            unpack(directory, payload, deferred)?
        }
        _ => {
            // Legacy ZERQON_BUNDLE_DIR builds embed individual files.
            let mut written = 0;
            for &(name, bytes) in files {
                written += install(&checked_path(directory, name)?, bytes)?;
            }
            written
        }
    };
    // The marker is a receipt, never proof that every file still exists.
    // Publish it only after all selected entries passed verification.
    let mode = if deferred { " deferred" } else { "" };
    install(
        &marker,
        format!("{} {fingerprint}{mode}\n", env!("CARGO_PKG_VERSION")).as_bytes(),
    )?;
    Ok(written)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn payload(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for &(name, data) in members {
            writer
                .start_file(
                    name,
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn deferred_install_restores_the_runtime_when_a_plugin_appears() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let bytes = payload(&[
            ("README.md", b"v1"),
            ("libraries/java-host.jar", b"host"),
            ("libraries/paper/test.jar", b"paper"),
        ]);
        let files = [("zerqon-lazy.zip", bytes.as_slice())];
        assert_eq!(extract(dir, &files, "a").unwrap(), 1);
        assert_eq!(fs::read(dir.join("README.md")).unwrap(), b"v1");
        assert!(!dir.join("libraries/java-host.jar").exists());
        assert_eq!(extract(dir, &files, "a").unwrap(), 0);
        fs::create_dir_all(dir.join("plugins/java-plugins")).unwrap();
        fs::write(dir.join("plugins/java-plugins/custom.jar"), b"mine").unwrap();
        assert_eq!(extract(dir, &files, "a").unwrap(), 2);
        assert_eq!(
            fs::read(dir.join("libraries/paper/test.jar")).unwrap(),
            b"paper"
        );
        assert_eq!(extract(dir, &files, "a").unwrap(), 0);
        fs::write(dir.join("libraries/java-host.jar"), b"oops").unwrap();
        assert_eq!(extract(dir, &files, "a").unwrap(), 1);
        assert_eq!(
            fs::read(dir.join("libraries/java-host.jar")).unwrap(),
            b"host"
        );
        assert_eq!(
            fs::read(dir.join("plugins/java-plugins/custom.jar")).unwrap(),
            b"mine"
        );
    }

    #[test]
    fn full_install_upgrades_legacy_bundle_and_repairs_missing_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        extract(dir, &[("README.md", b"old")], "legacy").unwrap();
        fs::write(dir.join("server.properties"), b"original").unwrap();
        fs::write(dir.join("libraries/custom.jar"), b"local").unwrap();
        let bytes = payload(&[("README.md", b"new"), ("libraries/host.jar", b"host")]);
        let files = [("zerqon-full.zip", bytes.as_slice())];
        assert_eq!(extract(dir, &files, "b").unwrap(), 2);
        assert_eq!(fs::read(dir.join("README.md")).unwrap(), b"new");
        fs::remove_file(dir.join("libraries/host.jar")).unwrap();
        assert_eq!(extract(dir, &files, "b").unwrap(), 1);
        assert_eq!(
            fs::read(dir.join("server.properties")).unwrap(),
            b"original"
        );
        assert_eq!(
            fs::read(dir.join("libraries/custom.jar")).unwrap(),
            b"local"
        );
    }

    #[test]
    fn invalid_bundle_does_not_replace_the_marker_or_write_outside_its_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("server");
        fs::create_dir_all(dir.join("libraries")).unwrap();
        fs::write(dir.join(MARKER), b"previous").unwrap();
        for bytes in [
            b"invalid".to_vec(),
            payload(&[("../outside", b"bad")]),
            payload(&[("server.properties", b"bad")]),
        ] {
            assert!(extract(&dir, &[("zerqon-full.zip", &bytes)], "broken").is_err());
            assert_eq!(fs::read(dir.join(MARKER)).unwrap(), b"previous");
            assert!(!root.path().join("outside").exists());
            assert!(!dir.join("server.properties").exists());
        }
    }
}
