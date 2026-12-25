//! Safe unpacking of release archives into an empty package folder.
use anyhow::{Context, Result, bail, ensure};
use std::cell::Cell;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

/// Why a downloaded package was refused. The reason is in the error's context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageRefused {
    /// The file does not match its published checksum.
    Checksum,
    /// The archive is damaged, too large or holds something unsafe.
    Archive,
    /// The AppImage is damaged, unsafe or of an unsupported type.
    AppImage,
}

impl std::fmt::Display for PackageRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Checksum => "release-checksum-mismatch",
            Self::Archive => "release-archive-unsafe",
            Self::AppImage => "recomp-appimage-refused",
        })
    }
}

impl std::error::Error for PackageRefused {}

impl PackageRefused {
    /// `error` as this refusal, on one line. A cancel, a full disk or a denied write stays as
    /// it is: that is not the package's fault.
    pub(crate) fn wrap(self, error: anyhow::Error) -> anyhow::Error {
        let system = error
            .chain()
            .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
            .any(|cause| {
                cause.raw_os_error() == Some(libc::EIO)
                    || matches!(
                        cause.kind(),
                        ErrorKind::StorageFull
                            | ErrorKind::QuotaExceeded
                            | ErrorKind::PermissionDenied
                            | ErrorKind::ReadOnlyFilesystem
                    )
            });
        if system || error.is::<crate::install::Cancelled>() {
            return error;
        }
        // Names from the package may hold line breaks.
        let reason = format!("{error:#}").replace(char::is_control, " ");
        anyhow::Error::new(self).context(reason)
    }
}

pub(crate) const MAX_LINK_TARGET: u64 = 4096;

struct CountingReader<R> {
    inner: R,
    read: Rc<Cell<u64>>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read.set(self.read.get().saturating_add(n as u64));
        Ok(n)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    TarZst,
    TarGz,
    TarXz,
    Zip,
}

impl ArchiveKind {
    /// The archive kind named by a release asset, if MyGS can unpack it.
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".tar.zst") {
            Some(Self::TarZst)
        } else if lower.ends_with(".tar.gz") {
            Some(Self::TarGz)
        } else if lower.ends_with(".tar.xz") {
            Some(Self::TarXz)
        } else if lower.ends_with(".zip") {
            Some(Self::Zip)
        } else {
            None
        }
    }
}

/// Unpack `archive` under `into`. Entries must stay inside `into`; absolute links, hard links
/// and special files are refused; the total unpacked size may not exceed `limit`. Returns that
/// size.
pub fn unpack(archive: &Path, kind: ArchiveKind, into: &Path, limit: u64) -> Result<u64> {
    fs::create_dir_all(into)?;
    ensure!(
        fs::symlink_metadata(into).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()),
        "archive target is not a directory: {}",
        into.display()
    );
    match kind {
        ArchiveKind::Zip => unpack_zip(archive, into, limit),
        _ => unpack_tar(archive, kind, into, limit),
    }
    .map_err(|error| PackageRefused::Archive.wrap(error))
}

fn unpack_tar(archive: &Path, kind: ArchiveKind, into: &Path, limit: u64) -> Result<u64> {
    let file = File::open(archive)?;
    let reader: Box<dyn Read> = match kind {
        ArchiveKind::TarZst => Box::new(zstd::stream::read::Decoder::new(file)?),
        ArchiveKind::TarGz => Box::new(flate2::read::GzDecoder::new(file)),
        ArchiveKind::TarXz => Box::new(xz2::read::XzDecoder::new(file)),
        ArchiveKind::Zip => unreachable!(),
    };
    // tar reads GNU long-name and PAX headers whole before yielding an entry, so bound the
    // decompressed stream itself: the entry cap cannot see those bytes.
    let cap = limit.saturating_add(1 << 20);
    let read = Rc::new(Cell::new(0u64));
    let reader = CountingReader {
        inner: reader,
        read: read.clone(),
    }
    .take(cap);
    let mut archive = tar::Archive::new(reader);
    let result = (|| -> Result<u64> {
        let mut total = 0u64;
        let mut links = Vec::new();
        for item in archive.entries()? {
            let mut entry = item?;
            let path = entry.path()?.into_owned();
            let entry_type = entry.header().entry_type();
            let is_dir = entry_type.is_dir();
            let is_link = entry_type.is_symlink();
            ensure!(
                !entry_type.is_hard_link(),
                "hard-link entry in archive: {}",
                path.display()
            );
            ensure!(
                is_link || entry_type.is_file() || is_dir,
                "special file entry in archive: {}",
                path.display()
            );
            let rel = checked_relative(&path)?;
            let size = entry.size();
            if is_link {
                ensure!(
                    size == 0,
                    "symlink entry in archive has data: {}",
                    path.display()
                );
                ensure!(
                    !rel.as_os_str().is_empty(),
                    "invalid empty path in archive: {}",
                    path.display()
                );
                let target = entry
                    .link_name()?
                    .with_context(|| format!("symlink entry has no target: {}", path.display()))?
                    .into_owned();
                let target = checked_link_target(&path, &target)?;
                links.push((rel, target));
                continue;
            }
            total = total
                .checked_add(size)
                .context("archive unpacked size overflow")?;
            ensure!(total <= limit, "unpacked archive is too large");
            if is_dir {
                ensure!(
                    size == 0,
                    "directory entry in archive has data: {}",
                    path.display()
                );
                if !rel.as_os_str().is_empty() {
                    create_dirs_under(into, &rel)?;
                }
                continue;
            }
            ensure!(
                !rel.as_os_str().is_empty(),
                "invalid empty path in archive: {}",
                path.display()
            );
            let mode = entry.header().mode().unwrap_or(0o644);
            let executable = mode & 0o111 != 0;
            let dest = create_parents_and_check_new(into, &rel)?;
            let mut out = open_new_file(&dest, executable)?;
            let remaining = limit - (total - size);
            let copied = copy_limited(&mut entry, &mut out, remaining)?;
            ensure!(
                copied == size,
                "archive entry size does not match its header: {}",
                path.display()
            );
            drop(out);
            fs::set_permissions(&dest, fs::Permissions::from_mode(file_mode(executable)))?;
        }
        // Links are created only after every regular file and directory, so no entry can be
        // written through a link: such a path would have had to be created later.
        create_links(into, links)?;
        Ok(total)
    })();
    if read.get() >= cap {
        bail!("unpacked archive is too large");
    }
    result
}

fn unpack_zip(archive: &Path, into: &Path, limit: u64) -> Result<u64> {
    let file = File::open(archive)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut total = 0u64;
    let mut links = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let raw = entry.name()?.into_owned();
        ensure!(
            !raw.starts_with('/') && !raw.starts_with('\\'),
            "absolute path in archive: {raw:?}"
        );
        ensure!(
            !raw.split(['/', '\\']).any(|part| part == ".."),
            "path with .. in archive: {raw:?}"
        );
        let mode = entry.unix_mode();
        let kind = mode.map(|m| m & 0o170000);
        let is_link = entry.is_symlink() || kind == Some(0o120000);
        if let Some(kind) = kind {
            ensure!(
                kind == 0 || kind == 0o100000 || kind == 0o040000 || kind == 0o120000,
                "special file entry in archive: {raw:?}"
            );
        }
        let rel = entry
            .enclosed_name()
            .with_context(|| format!("archive path escapes target: {raw:?}"))?;
        let rel = checked_relative(&rel)?;
        if is_link {
            ensure!(
                !rel.as_os_str().is_empty(),
                "invalid empty path in archive: {raw:?}"
            );
            let size = entry.size();
            total = total
                .checked_add(size)
                .context("archive unpacked size overflow")?;
            ensure!(total <= limit, "unpacked archive is too large");
            ensure!(
                size <= MAX_LINK_TARGET,
                "symlink target in archive is too large: {raw:?}"
            );
            let mut bytes = Vec::with_capacity(size as usize);
            (&mut entry)
                .take(MAX_LINK_TARGET + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 == size,
                "archive entry size does not match its header: {raw:?}"
            );
            let target = PathBuf::from(OsString::from_vec(bytes));
            let target = checked_link_target(Path::new(&rel), &target)?;
            links.push((rel, target));
            continue;
        }
        let is_dir = entry.is_dir() || kind == Some(0o040000);
        if is_dir {
            ensure!(
                entry.size() == 0,
                "directory entry in archive has data: {raw:?}"
            );
            if !rel.as_os_str().is_empty() {
                create_dirs_under(into, &rel)?;
            }
            continue;
        }
        ensure!(
            !rel.as_os_str().is_empty(),
            "invalid empty path in archive: {raw:?}"
        );
        let size = entry.size();
        total = total
            .checked_add(size)
            .context("archive unpacked size overflow")?;
        ensure!(total <= limit, "unpacked archive is too large");
        let executable = mode.is_some_and(|m| m & 0o111 != 0);
        let dest = create_parents_and_check_new(into, &rel)?;
        let mut out = open_new_file(&dest, executable)?;
        let remaining = limit - (total - size);
        let copied = copy_limited(&mut entry, &mut out, remaining)?;
        ensure!(
            copied == size,
            "archive entry size does not match its header: {raw:?}"
        );
        drop(out);
        fs::set_permissions(&dest, fs::Permissions::from_mode(file_mode(executable)))?;
    }
    // Links are created only after every regular file and directory, so no entry can be
    // written through a link: such a path would have had to be created later.
    create_links(into, links)?;
    Ok(total)
}

fn checked_link_target(path: &Path, target: &Path) -> Result<PathBuf> {
    ensure!(
        !target.as_os_str().is_empty(),
        "empty link target in archive: {}",
        path.display()
    );
    ensure!(
        target.is_relative(),
        "absolute link target in archive: {} -> {}",
        path.display(),
        target.display()
    );
    Ok(target.to_path_buf())
}

pub(crate) fn create_links(into: &Path, links: Vec<(PathBuf, PathBuf)>) -> Result<()> {
    for (rel, target) in links {
        let dest = create_parents_and_check_new(into, &rel)?;
        std::os::unix::fs::symlink(&target, &dest)
            .with_context(|| format!("cannot create link {}", rel.display()))?;
    }
    Ok(())
}

fn checked_relative(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => bail!("archive path contains ..: {}", path.display()),
            Component::RootDir | Component::Prefix(_) => {
                bail!("absolute path in archive: {}", path.display())
            }
        }
    }
    Ok(out)
}

pub(crate) fn file_mode(executable: bool) -> u32 {
    if executable { 0o755 } else { 0o644 }
}

pub(crate) fn open_new_file(path: &Path, executable: bool) -> Result<File> {
    let mode = file_mode(executable);
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    Ok(file)
}

pub(crate) fn create_parents_and_check_new(into: &Path, rel: &Path) -> Result<PathBuf> {
    if let Some(parent) = rel.parent()
        && !parent.as_os_str().is_empty()
    {
        create_dirs_under(into, parent)?;
    }
    let dest = into.join(rel);
    match fs::symlink_metadata(&dest) {
        Ok(_) => bail!("duplicate or existing archive entry: {}", rel.display()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(dest),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn create_dirs_under(into: &Path, rel: &Path) -> Result<()> {
    let mut cur = into.to_path_buf();
    for component in rel.components() {
        let Component::Normal(part) = component else {
            bail!("invalid path in archive: {}", rel.display());
        };
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => ensure!(
                meta.is_dir(),
                "archive path is not a directory: {}",
                cur.display()
            ),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                match fs::create_dir(&cur) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                        ensure!(
                            fs::symlink_metadata(&cur).is_ok_and(|m| m.is_dir()),
                            "archive path is not a directory: {}",
                            cur.display()
                        );
                    }
                    Err(e) => return Err(e.into()),
                }
                fs::set_permissions(&cur, fs::Permissions::from_mode(0o755))?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub(crate) fn copy_limited(reader: &mut impl Read, out: &mut File, remaining: u64) -> Result<u64> {
    let mut limited = reader.take(remaining.saturating_add(1));
    let copied = std::io::copy(&mut limited, out)?;
    ensure!(copied <= remaining, "unpacked archive is too large");
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    fn tar_tree() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "dir/hello.txt", &b"hello"[..])
            .unwrap();
        header.set_size(10);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, "bin/tool", &b"#!/bin/sh\n"[..])
            .unwrap();
        builder.finish().unwrap();
        builder.into_inner().unwrap()
    }

    fn zip_tree() -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let file = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o644);
        writer.start_file("dir/hello.txt", file).unwrap();
        writer.write_all(b"hello").unwrap();
        let exec = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o755);
        writer.start_file("bin/tool", exec).unwrap();
        writer.write_all(b"#!/bin/sh\n").unwrap();
        writer.finish().unwrap().into_inner()
    }

    fn compressed_tar(kind: ArchiveKind) -> Vec<u8> {
        let tar = tar_tree();
        match kind {
            ArchiveKind::TarZst => zstd::stream::encode_all(&tar[..], 1).unwrap(),
            ArchiveKind::TarGz => {
                let mut e =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(&tar).unwrap();
                e.finish().unwrap()
            }
            ArchiveKind::TarXz => {
                let mut e = xz2::write::XzEncoder::new(Vec::new(), 1);
                e.write_all(&tar).unwrap();
                e.finish().unwrap()
            }
            ArchiveKind::Zip => unreachable!(),
        }
    }

    #[test]
    fn each_archive_kind_unpacks() {
        let t = tempfile::tempdir().unwrap();
        for (kind, bytes) in [
            (ArchiveKind::TarZst, compressed_tar(ArchiveKind::TarZst)),
            (ArchiveKind::TarGz, compressed_tar(ArchiveKind::TarGz)),
            (ArchiveKind::TarXz, compressed_tar(ArchiveKind::TarXz)),
            (ArchiveKind::Zip, zip_tree()),
        ] {
            let archive = t.path().join(format!("package-{kind:?}"));
            std::fs::write(&archive, bytes).unwrap();
            let into = t.path().join(format!("out-{kind:?}"));
            std::fs::create_dir(&into).unwrap();
            unpack(&archive, kind, &into, 4 << 30).unwrap_or_else(|e| panic!("{kind:?}: {e:#}"));
            assert_eq!(
                std::fs::read(into.join("dir/hello.txt")).unwrap(),
                b"hello",
                "{kind:?}"
            );
            let tool = into.join("bin/tool");
            assert_eq!(std::fs::read(&tool).unwrap(), b"#!/bin/sh\n", "{kind:?}");
            assert!(
                std::fs::metadata(&tool).unwrap().permissions().mode() & 0o111 != 0,
                "{kind:?} lost the executable bit"
            );
            assert!(
                std::fs::metadata(into.join("dir/hello.txt"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111
                    == 0,
                "{kind:?} made a plain file executable"
            );
        }
    }

    fn zip_with(
        _name: &str,
        make: impl FnOnce(&mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>),
    ) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        make(&mut writer);
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn zip_slip_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let base = t.path().join("base");
        std::fs::create_dir(&base).unwrap();

        let parent = zip_with("../x", |w| {
            w.start_file(
                "../x",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            w.write_all(b"bad").unwrap();
        });
        let archive = base.join("parent.zip");
        std::fs::write(&archive, parent).unwrap();
        let into = base.join("into-parent");
        std::fs::create_dir(&into).unwrap();
        let e = unpack(&archive, ArchiveKind::Zip, &into, 4 << 30).unwrap_err();
        assert!(format!("{e:#}").contains("path"), "{e:#}");
        assert!(!base.join("x").exists());
        assert!(!into.join("x").exists());

        let escaped = base.join("escaped");
        let absolute_name = escaped.to_string_lossy().to_string();
        let absolute = zip_with(&absolute_name, |w| {
            w.start_file(
                absolute_name.clone(),
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            w.write_all(b"bad").unwrap();
        });
        let archive = base.join("absolute.zip");
        std::fs::write(&archive, absolute).unwrap();
        let into = base.join("into-absolute");
        std::fs::create_dir(&into).unwrap();
        let e = unpack(&archive, ArchiveKind::Zip, &into, 4 << 30).unwrap_err();
        assert!(format!("{e:#}").contains("absolute"), "{e:#}");
        assert!(!escaped.exists());
    }

    fn tar_with(make: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        make(&mut builder);
        builder.finish().unwrap();
        builder.into_inner().unwrap()
    }

    fn add_tar_file(builder: &mut tar::Builder<Vec<u8>>, path: &str, data: &[u8]) {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, path, data).unwrap();
    }

    fn add_tar_link(builder: &mut tar::Builder<Vec<u8>>, path: &str, target: &str) {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        builder.append_link(&mut header, path, target).unwrap();
    }

    #[test]
    fn relative_links_install_inside_the_package() {
        let t = tempfile::tempdir().unwrap();
        let tar = tar_with(|b| {
            add_tar_file(b, "libfoo.so.1", b"lib");
            add_tar_link(b, "libfoo.so", "libfoo.so.1");
        });
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&tar).unwrap();
        let archive = t.path().join("links.tar.gz");
        std::fs::write(&archive, gz.finish().unwrap()).unwrap();
        let into = t.path().join("out");
        unpack(&archive, ArchiveKind::TarGz, &into, 4 << 30).unwrap();
        assert_eq!(std::fs::read(into.join("libfoo.so")).unwrap(), b"lib");
        assert_eq!(
            std::fs::read_link(into.join("libfoo.so")).unwrap(),
            Path::new("libfoo.so.1")
        );

        let zip = zip_with("links", |w| {
            let file = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .unix_permissions(0o644);
            w.start_file("libfoo.so.1", file).unwrap();
            w.write_all(b"lib").unwrap();
            w.add_symlink(
                "libfoo.so",
                "libfoo.so.1",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        });
        let archive = t.path().join("links.zip");
        std::fs::write(&archive, zip).unwrap();
        let into = t.path().join("out-zip");
        unpack(&archive, ArchiveKind::Zip, &into, 4 << 30).unwrap();
        assert_eq!(std::fs::read(into.join("libfoo.so")).unwrap(), b"lib");
        assert_eq!(
            std::fs::read_link(into.join("libfoo.so")).unwrap(),
            Path::new("libfoo.so.1")
        );
    }

    #[test]
    fn an_absolute_link_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let tar = tar_with(|b| add_tar_link(b, "escape", "/etc"));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&tar).unwrap();
        let archive = t.path().join("absolute.tar.gz");
        std::fs::write(&archive, gz.finish().unwrap()).unwrap();
        let into = t.path().join("out-tar");
        let e = unpack(&archive, ArchiveKind::TarGz, &into, 4 << 30).unwrap_err();
        assert!(format!("{e:#}").contains("absolute"), "{e:#}");
        assert!(std::fs::symlink_metadata(into.join("escape")).is_err());

        let zip = zip_with("absolute", |w| {
            w.add_symlink("escape", "/etc", zip::write::SimpleFileOptions::default())
                .unwrap();
        });
        let archive = t.path().join("absolute.zip");
        std::fs::write(&archive, zip).unwrap();
        let into = t.path().join("out-zip");
        let e = unpack(&archive, ArchiveKind::Zip, &into, 4 << 30).unwrap_err();
        assert!(format!("{e:#}").contains("absolute"), "{e:#}");
        assert!(std::fs::symlink_metadata(into.join("escape")).is_err());
    }

    #[test]
    fn a_file_written_through_a_link_is_impossible() {
        let t = tempfile::tempdir().unwrap();
        let outside = t.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let outside_text = outside.to_string_lossy().to_string();

        for (name, target) in [("absolute", outside_text.as_str()), ("parent", "..")] {
            let tar = tar_with(|b| {
                add_tar_link(b, "d", target);
                add_tar_file(b, "d/x", b"bad");
            });
            let archive = t.path().join(format!("{name}.tar.zst"));
            std::fs::write(&archive, zstd::stream::encode_all(&tar[..], 1).unwrap()).unwrap();
            let into = t.path().join(format!("out-{name}"));
            std::fs::create_dir(&into).unwrap();
            let e = unpack(&archive, ArchiveKind::TarZst, &into, 4 << 30).unwrap_err();
            assert!(
                format!("{e:#}").contains("absolute") || format!("{e:#}").contains("existing"),
                "{name}: {e:#}"
            );
            assert!(!outside.join("x").exists(), "{name} wrote outside");
            assert!(!t.path().join("x").exists(), "{name} wrote through a link");
        }

        let zip = zip_with("through-link", |w| {
            w.add_symlink("d", "..", zip::write::SimpleFileOptions::default())
                .unwrap();
            w.start_file(
                "d/x",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            w.write_all(b"bad").unwrap();
        });
        let archive = t.path().join("through-link.zip");
        std::fs::write(&archive, zip).unwrap();
        let into = t.path().join("out-zip");
        std::fs::create_dir(&into).unwrap();
        let e = unpack(&archive, ArchiveKind::Zip, &into, 4 << 30).unwrap_err();
        assert!(format!("{e:#}").contains("existing"), "{e:#}");
        assert!(!t.path().join("x").exists());
    }

    #[test]
    fn a_huge_long_name_header_stops_at_the_cap() {
        let t = tempfile::tempdir().unwrap();
        let long = "a".repeat(2 * 1024 * 1024);
        let tar = tar_with(|b| add_tar_file(b, &long, b""));
        for kind in [ArchiveKind::TarZst, ArchiveKind::TarGz, ArchiveKind::TarXz] {
            let bytes = match kind {
                ArchiveKind::TarZst => zstd::stream::encode_all(&tar[..], 1).unwrap(),
                ArchiveKind::TarGz => {
                    let mut e =
                        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                    e.write_all(&tar).unwrap();
                    e.finish().unwrap()
                }
                ArchiveKind::TarXz => {
                    let mut e = xz2::write::XzEncoder::new(Vec::new(), 1);
                    e.write_all(&tar).unwrap();
                    e.finish().unwrap()
                }
                ArchiveKind::Zip => unreachable!(),
            };
            let archive = t.path().join(format!("long-{kind:?}"));
            std::fs::write(&archive, bytes).unwrap();
            let into = t.path().join(format!("out-long-{kind:?}"));
            std::fs::create_dir(&into).unwrap();
            let e = unpack(&archive, kind, &into, 1024).unwrap_err();
            assert!(format!("{e:#}").contains("too large"), "{kind:?}: {e:#}");
        }
    }

    #[test]
    fn oversized_archives_stop() {
        let t = tempfile::tempdir().unwrap();
        let payload = vec![b'x'; 100];
        for kind in [
            ArchiveKind::TarZst,
            ArchiveKind::TarGz,
            ArchiveKind::TarXz,
            ArchiveKind::Zip,
        ] {
            let archive = t.path().join(format!("big-{kind:?}"));
            let bytes = match kind {
                ArchiveKind::Zip => zip_with("big", |w| {
                    w.start_file(
                        "big",
                        zip::write::SimpleFileOptions::default()
                            .compression_method(zip::CompressionMethod::Deflated),
                    )
                    .unwrap();
                    w.write_all(&payload).unwrap();
                }),
                _ => {
                    let mut builder = tar::Builder::new(Vec::new());
                    let mut header = tar::Header::new_gnu();
                    header.set_size(payload.len() as u64);
                    header.set_mode(0o644);
                    header.set_cksum();
                    builder
                        .append_data(&mut header, "big", &payload[..])
                        .unwrap();
                    builder.finish().unwrap();
                    let tar = builder.into_inner().unwrap();
                    match kind {
                        ArchiveKind::TarZst => zstd::stream::encode_all(&tar[..], 1).unwrap(),
                        ArchiveKind::TarGz => {
                            let mut e = flate2::write::GzEncoder::new(
                                Vec::new(),
                                flate2::Compression::default(),
                            );
                            e.write_all(&tar).unwrap();
                            e.finish().unwrap()
                        }
                        ArchiveKind::TarXz => {
                            let mut e = xz2::write::XzEncoder::new(Vec::new(), 1);
                            e.write_all(&tar).unwrap();
                            e.finish().unwrap()
                        }
                        ArchiveKind::Zip => unreachable!(),
                    }
                }
            };
            std::fs::write(&archive, bytes).unwrap();
            let into = t.path().join(format!("out-big-{kind:?}"));
            std::fs::create_dir(&into).unwrap();
            let e = unpack(&archive, kind, &into, 64).unwrap_err();
            assert!(format!("{e:#}").contains("too large"), "{kind:?}: {e:#}");
            assert!(
                !into.join("big").exists(),
                "{kind:?} left the oversized file"
            );
        }
    }
}
