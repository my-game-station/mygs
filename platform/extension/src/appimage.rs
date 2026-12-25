//! Unpacking a type 2 AppImage into a folder. The file is only ever read: neither it nor
//! anything inside it runs here.
//!
//! `backhand` reads the superblock, the metadata blocks and the file data. The inode and
//! directory tables are walked here, because its own walk recurses without a depth limit and
//! reserves memory from sizes the image only claims.
use crate::archive::{
    MAX_LINK_TARGET, PackageRefused, copy_limited, create_dirs_under, create_links,
    create_parents_and_check_new, file_mode, open_new_file,
};
use anyhow::{Context, Result, bail, ensure};
use backhand::compression::{CompressionAction, Compressor};
use backhand::kind::Kind;
use backhand::v4::inode::{BasicDirectory, ExtendedFile, InodeHeader, InodeId, InodeInner};
use backhand::v4::metadata;
use backhand::v4::reader::SquashFsReader;
use backhand::{
    BackhandError, DataSize, FilesystemCompressor, FilesystemReader, Fragment, Id, Inode, Squashfs,
    SquashfsFileReader, SuperBlock,
};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// The folder an AppImage unpacks to. It has no version, so files the game made in it stay in
/// place across updates.
pub const FOLDER: &str = "AppDir";
/// The program an AppImage starts.
pub(crate) const MAIN: &str = "AppRun";

const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy)]
struct Limits {
    entries: usize,
    /// All paths together, held in memory while the image is written.
    path_bytes: usize,
    /// Decoded inode and directory blocks, 8 KiB each.
    table_blocks: usize,
    /// backhand keeps every fragment block it decoded, so the reader is reopened past this.
    fragment_cache: u64,
}

const LIMITS: Limits = Limits {
    entries: 200_000,
    path_bytes: 64 << 20,
    table_blocks: 8192,
    fragment_cache: 64 << 20,
};
const XZ_MEMORY: u64 = 16 << 20;
const NO_FRAGMENT: u32 = u32::MAX;
const STORED_PLAIN: u32 = 1 << 24;

pub(crate) fn named(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".appimage")
}

/// The links of an image that were not made, as they would lie in its unpacked folder.
pub(crate) struct LeftOut {
    root: PathBuf,
    links: HashSet<PathBuf>,
}

impl LeftOut {
    /// Refuse the image when `path`, relative to its folder, is or passes through one of them.
    pub(crate) fn check(&self, path: &Path) -> Result<()> {
        let mut at = self.root.clone();
        for part in path.components().filter(|part| *part != Component::CurDir) {
            at.push(part);
            if self.links.contains(&at) {
                let error = anyhow::anyhow!("{} needs a broken link", path.display());
                return Err(PackageRefused::AppImage.wrap(error));
            }
            match at.canonicalize() {
                Ok(real) if real.starts_with(&self.root) => at = real,
                _ => break,
            }
        }
        Ok(())
    }
}

/// Unpack `image` into the new folder `into`, with the rules of `archive::unpack`, except that
/// a link that leads outside or nowhere is left out. `proceed` fails to stop between entries.
pub(crate) fn unpack(
    image: &Path,
    into: &Path,
    limit: u64,
    proceed: &dyn Fn() -> Result<()>,
) -> Result<LeftOut> {
    unpack_within(image, into, limit, LIMITS, proceed)
}

fn unpack_within(
    image: &Path,
    into: &Path,
    limit: u64,
    limits: Limits,
    proceed: &dyn Fn() -> Result<()>,
) -> Result<LeftOut> {
    fs::create_dir(into)
        .context("cannot make its folder")
        .and_then(|()| unpack_tree(image, into, limit, limits, proceed))
        .and_then(|links| create_good_links(into, links, proceed))
        .and_then(|left_out| crate::install::check_tree(into).map(|()| left_out))
        .context("the AppImage cannot be unpacked")
        .map_err(|error| PackageRefused::AppImage.wrap(error))
}

/// Whether the way from `link` to `target` never leaves `root`. The staging folder has another
/// name once installed, so coming back in through it does not count. A link on the way is
/// checked on its own.
fn stays_inside(root: &Path, link: &Path, target: &Path) -> bool {
    let Some(mut at) = link.parent().map(Path::to_path_buf) else {
        return false;
    };
    for part in target.components() {
        if part == Component::ParentDir {
            if at == root {
                return false;
            }
            at.pop();
            continue;
        }
        match at.join(part).canonicalize() {
            Ok(real) if real.starts_with(root) => at = real,
            _ => return false,
        }
    }
    true
}

fn create_good_links(
    into: &Path,
    links: Vec<(PathBuf, PathBuf)>,
    proceed: &dyn Fn() -> Result<()>,
) -> Result<LeftOut> {
    let root = into.canonicalize()?;
    let (mut made, bad): (Vec<_>, Vec<_>) = links
        .into_iter()
        .partition(|(_, target)| target.is_relative() && !target.as_os_str().is_empty());
    let mut left_out: HashSet<PathBuf> = bad.into_iter().map(|(rel, _)| root.join(rel)).collect();
    create_links(into, made.clone())?;
    // A link may come back inside through a bad one, so look again until none goes. The system
    // follows at most 40 links, which bounds the rounds.
    loop {
        let before = made.len();
        let mut kept = Vec::new();
        for (rel, target) in made {
            proceed()?;
            let path = root.join(&rel);
            let leads_inside = path
                .canonicalize()
                .is_ok_and(|real| real.starts_with(&root));
            if leads_inside && stays_inside(&root, &path, &target) {
                kept.push((rel, target));
            } else {
                fs::remove_file(&path)?;
                left_out.insert(path);
            }
        }
        made = kept;
        if made.len() == before {
            break;
        }
    }
    if !left_out.is_empty() {
        eprintln!("recomp: AppImage links left out: {}", left_out.len());
    }
    Ok(LeftOut {
        root,
        links: left_out,
    })
}

/// Where the squashfs starts: the end of the ELF runtime, computed as that runtime does.
fn squashfs_start(file: &File, len: u64) -> Result<u64> {
    let mut header = [0u8; 64];
    file.read_exact_at(&mut header, 0)
        .context("the file is too short")?;
    ensure!(
        header.starts_with(b"\x7fELF\x02\x01"),
        "not a 64-bit Linux program"
    );
    ensure!(&header[8..11] == b"AI\x02", "not a type 2 AppImage");
    let table = u64::from_le_bytes(field(&header, 0x28));
    let entry = u64::from(u16::from_le_bytes(field(&header, 0x3a)));
    let count = u64::from(u16::from_le_bytes(field(&header, 0x3c)));
    ensure!(entry >= 64 && count > 0, "no section headers");
    let mut last = [0u8; 64];
    let last_at = table
        .checked_add(entry * (count - 1))
        .context("bad section headers")?;
    file.read_exact_at(&mut last, last_at)
        .context("bad section headers")?;
    let table_end = last_at.checked_add(entry).context("bad section headers")?;
    let section_end = u64::from_le_bytes(field(&last, 0x18))
        .checked_add(u64::from_le_bytes(field(&last, 0x20)))
        .context("bad section headers")?;
    let start = table_end.max(section_end);
    ensure!(start < len, "the file system is missing");
    Ok(start)
}

fn field<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    std::array::from_fn(|i| bytes[at + i])
}

/// The squashfs part of the file, so an offset in the image can never reach outside it.
struct Window {
    file: File,
    start: u64,
    len: u64,
    at: u64,
}

impl Read for Window {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.len.saturating_sub(self.at).min(buf.len() as u64) as usize;
        if left == 0 {
            return Ok(0);
        }
        let read = self.file.read_at(&mut buf[..left], self.start + self.at)?;
        self.at += read as u64;
        Ok(read)
    }
}

impl Seek for Window {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.len.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        }
        .ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

/// Decompresses only into the room backhand reserved, one metadata or data block, so a block
/// cannot grow past its size.
struct Bounded;

impl CompressionAction for Bounded {
    type Error = BackhandError;
    type Compressor = Compressor;
    type FilesystemCompressor = FilesystemCompressor;
    type SuperBlock = SuperBlock;

    fn decompress(
        &self,
        bytes: &[u8],
        out: &mut Vec<u8>,
        compressor: Compressor,
    ) -> Result<(), BackhandError> {
        let whole = match compressor {
            Compressor::Gzip => matches!(
                flate2::Decompress::new(true).decompress_vec(
                    bytes,
                    out,
                    flate2::FlushDecompress::Finish
                ),
                Ok(flate2::Status::StreamEnd)
            ),
            Compressor::Xz => {
                let mut stream = xz2::stream::Stream::new_stream_decoder(XZ_MEMORY, 0)
                    .map_err(std::io::Error::from)?;
                loop {
                    let read = stream.total_in() as usize;
                    match stream.process_vec(&bytes[read..], out, xz2::stream::Action::Finish) {
                        Ok(xz2::stream::Status::Ok) => {}
                        status => break matches!(status, Ok(xz2::stream::Status::StreamEnd)),
                    }
                }
            }
            Compressor::Zstd => zstd::bulk::Decompressor::new()?
                .decompress_to_buffer(bytes, out)
                .is_ok(),
            _ => false,
        };
        if whole {
            Ok(())
        } else {
            Err(BackhandError::CorruptedOrInvalidSquashfs)
        }
    }

    fn compress(
        &self,
        _: &[u8],
        _: FilesystemCompressor,
        _: u32,
    ) -> Result<Vec<u8>, BackhandError> {
        Err(BackhandError::UnsupportedCompression(String::new()))
    }
}

/// A place in the inode or directory table: a metadata block and an offset in its content.
struct Place {
    block: u64,
    offset: usize,
}

struct Folder {
    block: u32,
    offset: u16,
    size: u32,
}

enum Entry {
    Folder(Folder),
    File {
        file: ExtendedFile,
        executable: bool,
    },
    Link(PathBuf),
}

struct Image<'a> {
    path: &'a Path,
    start: u64,
    limits: Limits,
    kind: Kind,
    superblock: SuperBlock,
    reader: BufReader<Window>,
    fragments: Option<Vec<Fragment>>,
    /// Decoded metadata blocks by position, each with the position of the next one.
    blocks: HashMap<u64, (Vec<u8>, u64)>,
}

fn damaged(what: &str) -> impl FnOnce(BackhandError) -> anyhow::Error {
    let what = what.to_owned();
    // backhand's own text is empty in this build; the I/O cause tells a bad disk apart.
    move |error| anyhow::Error::new(std::io::Error::from(error)).context(what)
}

impl<'a> Image<'a> {
    fn open(path: &'a Path, limit: u64, limits: Limits) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let start = squashfs_start(&file, len)?;
        let mut magic = [0u8; 4];
        file.read_exact_at(&mut magic, start)
            .context("the file system is missing")?;
        ensure!(&magic == b"hsqs", "its file system is not squashfs");
        let mut window = Window {
            file,
            start,
            len: len - start,
            at: 0,
        };
        let kind = Kind::new_v4(&Bounded);
        let mut reader = BufReader::new(&mut window);
        let (superblock, _) = Squashfs::superblock_and_compression_options(&mut reader, &kind)
            .map_err(damaged("bad squashfs header"))?;
        drop(reader);
        ensure!(
            matches!(
                superblock.compressor,
                Compressor::Gzip | Compressor::Xz | Compressor::Zstd
            ),
            "unsupported compression {:?}",
            superblock.compressor
        );
        ensure!(superblock.bytes_used <= window.len, "the file is cut short");
        ensure!(
            superblock.inode_count as usize <= limits.entries,
            "too many files"
        );
        // Tails of files fill these blocks, so honest images hold no more than their files.
        ensure!(
            u64::from(superblock.frag_count) * u64::from(superblock.block_size)
                <= limit.saturating_mul(2).max(1 << 20),
            "too many file fragments"
        );
        window.len = superblock.bytes_used;
        let mut reader = BufReader::new(window);
        let fragments = reader
            .fragments(&superblock, &kind)
            .map_err(damaged("bad fragment table"))?
            .map(|(_, fragments)| fragments);
        Ok(Self {
            path,
            start,
            limits,
            kind,
            superblock,
            reader,
            fragments,
            blocks: HashMap::new(),
        })
    }

    /// A reader for file data only, over an empty tree: the files come from `entries`.
    fn data(&self) -> Result<FilesystemReader<'static>> {
        let window = Window {
            file: File::open(self.path)?,
            start: self.start,
            len: self.superblock.bytes_used,
            at: 0,
        };
        Squashfs {
            kind: self.kind.clone(),
            superblock: self.superblock,
            compression_options: None,
            inodes: Default::default(),
            root_inode: Inode::new(
                InodeId::BasicDirectory,
                InodeHeader::default(),
                InodeInner::BasicDirectory(BasicDirectory {
                    block_index: 0,
                    link_count: 0,
                    file_size: 0,
                    block_offset: 0,
                    parent_inode: 0,
                }),
            ),
            dir_blocks: Default::default(),
            fragments: self.fragments.clone(),
            export: None,
            id: Id::root(),
            file: Box::new(BufReader::new(window)),
        }
        .into_filesystem_reader()
        .map_err(damaged("bad squashfs"))
    }

    fn read<const N: usize>(&mut self, at: &mut Place) -> Result<[u8; N]> {
        let mut out = [0; N];
        self.fill(at, &mut out)?;
        Ok(out)
    }

    fn fill(&mut self, at: &mut Place, mut out: &mut [u8]) -> Result<()> {
        while !out.is_empty() {
            if !self.blocks.contains_key(&at.block) {
                ensure!(
                    self.blocks.len() < self.limits.table_blocks,
                    "its file tables are too large"
                );
                self.reader.seek(SeekFrom::Start(at.block))?;
                let data = metadata::read_block(&mut self.reader, &self.superblock, &self.kind)
                    .map_err(damaged("bad file table"))?;
                ensure!(!data.is_empty(), "empty file table block");
                let next = self.reader.stream_position()?;
                self.blocks.insert(at.block, (data, next));
            }
            let (data, next) = &self.blocks[&at.block];
            ensure!(at.offset <= data.len(), "bad file table offset");
            let count = out.len().min(data.len() - at.offset);
            if count == 0 {
                (at.block, at.offset) = (*next, 0);
                continue;
            }
            out[..count].copy_from_slice(&data[at.offset..at.offset + count]);
            at.offset += count;
            out = &mut out[count..];
        }
        Ok(())
    }

    /// Read the inode at `reference`. A file larger than `room` is refused before its block
    /// list is read.
    fn entry(&mut self, reference: u64, room: u64) -> Result<Entry> {
        let mut at = Place {
            block: self
                .superblock
                .inode_table
                .checked_add(reference >> 16)
                .context("bad inode position")?,
            offset: (reference & 0xffff) as usize,
        };
        let header: [u8; 16] = self.read(&mut at)?;
        let executable = u16::from_le_bytes(field(&header, 2)) & 0o111 != 0;
        let (blocks_start, file_size, frag_index, block_offset) =
            match u16::from_le_bytes(field(&header, 0)) {
                1 => {
                    let raw: [u8; 16] = self.read(&mut at)?;
                    return Ok(Entry::Folder(Folder {
                        block: u32::from_le_bytes(field(&raw, 0)),
                        size: u16::from_le_bytes(field(&raw, 8)).into(),
                        offset: u16::from_le_bytes(field(&raw, 10)),
                    }));
                }
                8 => {
                    let raw: [u8; 24] = self.read(&mut at)?;
                    return Ok(Entry::Folder(Folder {
                        size: u32::from_le_bytes(field(&raw, 4)),
                        block: u32::from_le_bytes(field(&raw, 8)),
                        offset: u16::from_le_bytes(field(&raw, 18)),
                    }));
                }
                3 | 10 => {
                    let raw: [u8; 8] = self.read(&mut at)?;
                    let size = u32::from_le_bytes(field(&raw, 4));
                    ensure!(u64::from(size) <= MAX_LINK_TARGET, "a link is too long");
                    let mut target = vec![0; size as usize];
                    self.fill(&mut at, &mut target)?;
                    return Ok(Entry::Link(OsString::from_vec(target).into()));
                }
                2 => {
                    let raw: [u8; 16] = self.read(&mut at)?;
                    (
                        u32::from_le_bytes(field(&raw, 0)).into(),
                        u32::from_le_bytes(field(&raw, 12)).into(),
                        u32::from_le_bytes(field(&raw, 4)),
                        u32::from_le_bytes(field(&raw, 8)),
                    )
                }
                9 => {
                    let raw: [u8; 40] = self.read(&mut at)?;
                    (
                        u64::from_le_bytes(field(&raw, 0)),
                        u64::from_le_bytes(field(&raw, 8)),
                        u32::from_le_bytes(field(&raw, 28)),
                        u32::from_le_bytes(field(&raw, 32)),
                    )
                }
                _ => bail!("a device, socket or pipe"),
            };
        ensure!(file_size <= room, "the unpacked AppImage is too large");
        let block_size = self.superblock.block_size;
        let count = if frag_index == NO_FRAGMENT {
            file_size.div_ceil(block_size.into())
        } else {
            file_size / u64::from(block_size)
        };
        let mut block_sizes = Vec::new();
        for _ in 0..count {
            let raw = u32::from_le_bytes(self.read(&mut at)?);
            let size = raw & !STORED_PLAIN;
            ensure!(size <= block_size, "a file block is too large");
            block_sizes.push(DataSize::new(size, raw & STORED_PLAIN != 0));
        }
        Ok(Entry::File {
            file: ExtendedFile {
                blocks_start,
                file_size,
                sparse: 0,
                link_count: 1,
                frag_index,
                block_offset,
                xattr_index: u32::MAX,
                block_sizes,
            },
            executable,
        })
    }

    /// The names in a folder with the inode each points at.
    fn names(&mut self, folder: &Folder, room: usize) -> Result<Vec<(OsString, u64)>> {
        let mut at = Place {
            block: self
                .superblock
                .dir_table
                .checked_add(folder.block.into())
                .context("bad folder position")?,
            offset: folder.offset.into(),
        };
        // The recorded size counts three bytes for `.` and `..`, which are not stored.
        let mut left = (folder.size as usize).saturating_sub(3);
        let mut names = Vec::new();
        while left > 0 {
            left = left.checked_sub(12).context("a folder is cut short")?;
            let header: [u8; 12] = self.read(&mut at)?;
            let count = u32::from_le_bytes(field(&header, 0));
            let block = u64::from(u32::from_le_bytes(field(&header, 4)));
            ensure!(count < 256, "bad folder header");
            for _ in 0..=count {
                ensure!(names.len() < room, "too many files");
                let raw: [u8; 8] = self.read(&mut at)?;
                let offset = u64::from(u16::from_le_bytes(field(&raw, 0)));
                let size = usize::from(u16::from_le_bytes(field(&raw, 6))) + 1;
                ensure!(size <= 255, "a file name is too long");
                left = left
                    .checked_sub(8 + size)
                    .context("a folder is cut short")?;
                let mut name = vec![0; size];
                self.fill(&mut at, &mut name)?;
                ensure!(
                    name != b"." && name != b".." && !name.iter().any(|b| matches!(b, b'/' | 0)),
                    "a file name leaves its folder"
                );
                names.push((OsString::from_vec(name), block << 16 | offset));
            }
        }
        Ok(names)
    }
}

/// Write the folders and files. Returns the links, still to be made: as in `archive` they come
/// last, so nothing is written through one.
fn unpack_tree(
    path: &Path,
    into: &Path,
    limit: u64,
    limits: Limits,
    proceed: &dyn Fn() -> Result<()>,
) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut image = Image::open(path, limit, limits)?;
    let Entry::Folder(root) = image.entry(image.superblock.root_inode, limit)? else {
        bail!("its root is not a folder");
    };
    let mut folders = vec![(PathBuf::new(), root, 0)];
    let (mut files, mut links) = (Vec::new(), Vec::new());
    let (mut entries, mut path_bytes, mut total) = (0, 0, 0u64);
    // Everything is measured before the first file is written.
    while let Some((folder, place, depth)) = folders.pop() {
        proceed()?;
        for (name, reference) in image.names(&place, limits.entries - entries)? {
            entries += 1;
            let rel = folder.join(name);
            path_bytes += rel.as_os_str().as_bytes().len();
            ensure!(path_bytes <= limits.path_bytes, "its paths are too long");
            let entry = image
                .entry(reference, limit - total)
                .with_context(|| format!("{}", rel.display()))?;
            match entry {
                Entry::Folder(place) => {
                    ensure!(depth < MAX_DEPTH, "its folders are nested too deeply");
                    create_dirs_under(into, &rel)?;
                    folders.push((rel, place, depth + 1));
                }
                Entry::File { file, executable } => {
                    total += file.file_size;
                    files.push((rel, file, executable));
                }
                Entry::Link(target) => links.push((rel, target)),
            }
        }
    }
    // Files that share a fragment block follow each other, so each block is decoded once.
    files.sort_by_key(|(_, file, _)| file.frag_index);
    let block_size = u64::from(image.superblock.block_size);
    let mut data = image.data()?;
    let (mut fragment, mut cached) = (NO_FRAGMENT, 0);
    for (rel, file, executable) in files {
        proceed()?;
        if file.frag_index != fragment {
            fragment = file.frag_index;
            cached += block_size;
            if cached > limits.fragment_cache {
                data = image.data()?;
                cached = block_size;
            }
        }
        let size = file.file_size;
        let dest = create_parents_and_check_new(into, &rel)?;
        let mut out = open_new_file(&dest, executable)?;
        let file = SquashfsFileReader::Extended(file);
        let mut content = data
            .file(&file)
            .reader_checked()
            .map_err(damaged("bad file fragment"))?;
        let copied = copy_limited(&mut content, &mut out, size)
            .with_context(|| format!("cannot unpack {}", rel.display()))?;
        ensure!(copied == size, "{} is cut short", rel.display());
        drop(out);
        fs::set_permissions(&dest, fs::Permissions::from_mode(file_mode(executable)))?;
    }
    Ok(links)
}

#[cfg(test)]
pub(crate) mod tests;
