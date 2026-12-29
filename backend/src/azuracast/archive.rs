use std::cell::{Cell, RefCell};
use std::collections::btree_map::Entry as Slot;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::ops::ControlFlow;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::MultiGzDecoder;
use serde::{Deserialize, Serialize};
use zip::{CompressionMethod, ExtraField, ZipArchive};

use super::error::ImportError;

/// The SQL dump. Newer versions of AzuraCast add it last, older ones first.
pub(super) const DUMP: &str = "tmp/azuracast_backup_mariadb/db.sql";

/// Endings an archive may have, longest first.
pub(super) const ENDINGS: &[&str] = &[".tar.zst", ".tar.gz", ".tzst", ".tgz", ".zip", ".gz"];

const DUMP_BUFFER: usize = 256 * 1024;

// No real backup comes near these limits. They keep a small, hostile archive
// from filling the memory.
/// Linux allows no longer paths.
const MAX_NAME_BYTES: usize = 4096;
const MAX_FILES: u64 = 2_000_000;
/// Of all names together.
const MAX_NAMES_BYTES: u64 = 512 * 1024 * 1024;
/// Of the headers of one file in a tar archive, which hold long names.
const MAX_HEADER_BYTES: u64 = 1024 * 1024;
const MAX_ZIP_DIRECTORY_BYTES: u64 = 512 * 1024 * 1024;
/// 128 MiB, as much as `zstd -d` allows.
const MAX_ZSTD_WINDOW_LOG: u32 = 27;

/// The regular files of an archive and their sizes in bytes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Contents {
    files: BTreeMap<String, u64>,
}

impl Contents {
    pub fn size(&self, path: &str) -> Option<u64> {
        self.files.get(path).copied()
    }

    #[cfg(test)]
    pub fn of(files: &[(&str, u64)]) -> Self {
        Self {
            files: files.iter().map(|(path, bytes)| ((*path).to_owned(), *bytes)).collect(),
        }
    }
}

/// A regular file of an archive.
pub(super) struct Entry<'a> {
    pub path: &'a str,
    pub bytes: u64,
    pub modified: Option<SystemTime>,
}

type Report<'a> = dyn FnMut(u64) -> Result<(), ImportError> + 'a;
type Pick<'a> = dyn FnMut(&str, u64) -> Result<bool, ImportError> + 'a;
type Visit<'a> = dyn FnMut(Entry<'_>, &mut dyn Read) -> Result<ControlFlow<()>, ImportError> + 'a;

/// Lists the archive and unpacks its dump to `dump`, in one pass. `watch` may
/// stop it with an error. It is called with the bytes just read of the archive,
/// and before anything is written to the dump with the bytes that will be, at
/// most `DUMP_BUFFER`: a few bytes of an archive can become gigabytes.
pub(super) fn open(archive: &Path, dump: &Path, watch: &mut dyn FnMut(u64) -> Result<(), ImportError>) -> Result<Contents, ImportError> {
    remove(dump)?;
    let result = list_and_unpack(archive, dump, watch);
    if result.is_err() {
        if let Err(error) = remove(dump) {
            tracing::warn!("AzuraCast import: {error}");
        }
    }
    result
}

/// Visits every regular file `wanted` accepts, in the order of the archive.
/// `wanted` is asked for every regular file, so that its error can stop the
/// reading between any two. `visit` need not read the content to its end, and
/// with `Break` nothing more of the archive is read. When the content cannot
/// be read, that is the error, whatever `visit` makes of it.
pub(super) fn for_each_file(
    archive: &Path,
    wanted: &mut dyn FnMut(&str) -> Result<bool, ImportError>,
    visit: &mut dyn FnMut(Entry<'_>, &mut dyn Read) -> Result<ControlFlow<()>, ImportError>,
) -> Result<(), ImportError> {
    let mut seen = HashSet::new();
    each(
        archive,
        &Watch::new(&mut |_| Ok(())),
        &mut |path, _| Ok(wanted(path)? && seen.insert(path.to_owned())),
        visit,
    )
}

fn remove(file: &Path) -> Result<(), ImportError> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(ImportError::io(file, error)),
        _ => Ok(()),
    }
}

fn list_and_unpack(archive: &Path, dump: &Path, report: &mut Report<'_>) -> Result<Contents, ImportError> {
    let watch = Watch::new(report);
    let mut contents = Contents::default();
    each(
        archive,
        &watch,
        // Stations can share a folder, which a tar archive then has twice.
        &mut |path, bytes| {
            Ok(match contents.files.entry(path.to_owned()) {
                Slot::Occupied(_) => false,
                Slot::Vacant(slot) => {
                    slot.insert(bytes);
                    path == DUMP
                }
            })
        },
        &mut |_, content| {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(dump)
                .map_err(|error| ImportError::io(dump, error))?;
            let mut file = BufWriter::with_capacity(DUMP_BUFFER, WatchedDump { file, watch: &watch });
            io::copy(content, &mut file)
                .and_then(|_| file.flush())
                .map_err(|error| ImportError::io(dump, error))?;
            Ok(ControlFlow::Continue(()))
        },
    )?;
    match contents.size(DUMP) {
        None | Some(0) => Err(ImportError::Invalid("it has no database dump".into())),
        Some(_) => Ok(contents),
    }
}

/// Shows every regular file with its size to `pick` and hands those it accepts
/// to `visit`, until that breaks.
fn each(archive: &Path, watch: &Watch<'_>, pick: &mut Pick<'_>, visit: &mut Visit<'_>) -> Result<(), ImportError> {
    let file = match File::open(archive) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(ImportError::NotFound),
        result => result.map_err(|error| ImportError::io(archive, error))?,
    };
    let bytes = file.metadata().map_err(|error| ImportError::io(archive, error))?.len();
    let file = Watched {
        file,
        unreported: bytes,
        watch,
    };
    let result = each_in(file, pick, visit);
    match watch.stopped.take() {
        Some(error) => Err(error),
        None => result,
    }
}

fn each_in(mut file: Watched<'_, '_>, pick: &mut Pick<'_>, visit: &mut Visit<'_>) -> Result<(), ImportError> {
    let mut start = Vec::with_capacity(4);
    (&mut file.file).take(4).read_to_end(&mut start).map_err(read_failed)?;
    file.file.seek(SeekFrom::Start(0)).map_err(read_failed)?;
    match start[..] {
        [b'P', b'K', ..] => each_in_zip(file, pick, visit),
        [0x1f, 0x8b, ..] => each_in_tar(MultiGzDecoder::new(file), pick, visit),
        [0x28, 0xb5, 0x2f, 0xfd] => {
            let mut decoder = zstd::stream::read::Decoder::new(file).map_err(read_failed)?;
            decoder.window_log_max(MAX_ZSTD_WINDOW_LOG).map_err(read_failed)?;
            each_in_tar(decoder, pick, visit)
        }
        _ => Err(ImportError::Invalid(
            "neither a ZIP file nor a tar archive compressed with gzip or Zstandard".into(),
        )),
    }
}

fn each_in_zip(file: Watched<'_, '_>, pick: &mut Pick<'_>, visit: &mut Visit<'_>) -> Result<(), ImportError> {
    const FILE_TYPE: u32 = 0o170_000;
    const REGULAR: u32 = 0o100_000;

    // The crate keeps the whole directory in memory. `Bounded` also refuses
    // one that claims to have too many files.
    let allowance = Cell::new(MAX_ZIP_DIRECTORY_BYTES);
    let reader = Bounded {
        reader: BufReader::new(file),
        allowance: &allowance,
    };
    let mut zip = ZipArchive::new(reader).map_err(read_failed)?;
    allowance.set(u64::MAX);
    let mut names = Names::default();
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index).map_err(read_failed)?;
        check_name(entry.name_raw())?;
        // Info-ZIP does not always mark names as UTF-8.
        let name = std::str::from_utf8(entry.name_raw()).unwrap_or_else(|_| entry.name());
        let Some(path) = normalized(name).map(str::to_owned) else {
            continue;
        };
        let file_type = entry.unix_mode().unwrap_or(0) & FILE_TYPE;
        if file_type != 0 && file_type != REGULAR {
            continue;
        }
        if entry.encrypted() {
            return Err(ImportError::Invalid("it is encrypted".into()));
        }
        names.add(&path)?;
        let bytes = entry.size();
        let method = entry.compression();
        let modified = entry.extra_data_fields().find_map(|field| match field {
            ExtraField::ExtendedTimestamp(times) => times.mod_time(),
            _ => None,
        });
        drop(entry);
        if pick(&path, bytes)? {
            // The others can demand gigabytes of memory.
            if !matches!(
                method,
                CompressionMethod::Stored
                    | CompressionMethod::Deflated
                    | CompressionMethod::Deflate64
                    | CompressionMethod::Bzip2
                    | CompressionMethod::Zstd
            ) {
                return Err(ImportError::Invalid(format!("{path:?} is compressed with {method:?}")));
            }
            let entry = Entry {
                path: &path,
                bytes,
                modified: modified.and_then(|seconds| time(seconds.into())),
            };
            let mut content = zip.by_index(index).map_err(read_failed)?;
            if hand_over(entry, &mut content, visit)?.is_break() {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn each_in_tar(reader: impl Read, pick: &mut Pick<'_>, visit: &mut Visit<'_>) -> Result<(), ImportError> {
    // The crate reads long names and other headers into memory, all of them
    // before it hands out the file they belong to.
    let allowance = Cell::new(MAX_HEADER_BYTES);
    let mut tar = tar::Archive::new(Bounded {
        reader,
        allowance: &allowance,
    });
    let mut names = Names::default();
    for entry in tar.entries().map_err(read_failed)? {
        let mut content = entry.map_err(read_failed)?;
        let header = content.header();
        // The size of a sparse file counts its holes, which are not stored.
        let stored = if header.entry_type().is_gnu_sparse() {
            header.entry_size().map_err(read_failed)?
        } else {
            content.size()
        };
        allowance.set(stored.saturating_add(MAX_HEADER_BYTES));
        if !header.entry_type().is_file() {
            continue;
        }
        check_name(&content.path_bytes())?;
        let Some(path) = normalized(&String::from_utf8_lossy(&content.path_bytes())).map(str::to_owned) else {
            continue;
        };
        names.add(&path)?;
        let bytes = content.size();
        if pick(&path, bytes)? {
            let entry = Entry {
                path: &path,
                bytes,
                modified: content.header().mtime().ok().and_then(time),
            };
            if hand_over(entry, &mut content, visit)?.is_break() {
                return Ok(());
            }
        }
    }
    allowance.set(u64::MAX);
    // The checksum of the compression comes after the end of the tar archive.
    io::copy(&mut tar.into_inner(), &mut io::sink()).map_err(read_failed)?;
    Ok(())
}

fn hand_over(entry: Entry<'_>, reader: &mut dyn Read, visit: &mut Visit<'_>) -> Result<ControlFlow<()>, ImportError> {
    let mut content = Content {
        reader,
        left: entry.bytes,
        failed: None,
    };
    let result = visit(entry, &mut content);
    match content.failed {
        Some(error) => Err(error),
        None => result,
    }
}

fn check_name(name: &[u8]) -> Result<(), ImportError> {
    if name.len() > MAX_NAME_BYTES {
        return Err(ImportError::Invalid("a name in it is too long".into()));
    }
    Ok(())
}

/// What the names of the files need of the memory.
#[derive(Default)]
struct Names {
    files: u64,
    bytes: u64,
}

impl Names {
    fn add(&mut self, path: &str) -> Result<(), ImportError> {
        self.files += 1;
        self.bytes += path.len() as u64;
        if self.files > MAX_FILES || self.bytes > MAX_NAMES_BYTES {
            return Err(ImportError::Invalid("it has too many files".into()));
        }
        Ok(())
    }
}

/// The path without a leading `./` or `/`. None when it could lead elsewhere
/// or names a directory.
fn normalized(mut path: &str) -> Option<&str> {
    while let Some(rest) = path.strip_prefix("./").or_else(|| path.strip_prefix('/')) {
        path = rest;
    }
    let is_plain = !path.contains('\0') && path.split('/').all(|segment| !matches!(segment, "" | "." | ".."));
    is_plain.then_some(path)
}

/// None for times no clock can have, which damaged headers contain.
fn time(seconds: u64) -> Option<SystemTime> {
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

/// Errors of the disk have a number, those of the content do not.
fn read_failed(error: impl Into<io::Error>) -> ImportError {
    let error = error.into();
    let from_system = std::error::Error::source(&error)
        .and_then(|source| source.downcast_ref::<io::Error>())
        .unwrap_or(&error)
        .raw_os_error();
    if from_system.is_some() {
        ImportError::Failed(format!("Reading the archive failed: {error}"))
    } else {
        ImportError::Invalid(error.to_string())
    }
}

/// Tells the caller what is read and written. After its first error nothing
/// more is.
struct Watch<'a> {
    report: RefCell<&'a mut Report<'a>>,
    stopped: RefCell<Option<ImportError>>,
}

impl<'a> Watch<'a> {
    fn new(report: &'a mut Report<'a>) -> Self {
        Self {
            report: RefCell::new(report),
            stopped: RefCell::new(None),
        }
    }

    fn report(&self, bytes: u64) -> io::Result<()> {
        let mut stopped = self.stopped.borrow_mut();
        if stopped.is_none() {
            *stopped = (self.report.borrow_mut())(bytes).err();
        }
        if stopped.is_some() {
            return Err(io::Error::other("stopped"));
        }
        Ok(())
    }
}

/// The archive file. Reports what is read of it.
struct Watched<'a, 'b> {
    file: File,
    /// Limits the reports to the size of the file, because places in a ZIP
    /// file are read more than once.
    unreported: u64,
    watch: &'a Watch<'b>,
}

impl Read for Watched<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buf)?;
        let news = self.unreported.min(read as u64);
        self.unreported -= news;
        self.watch.report(news)?;
        Ok(read)
    }
}

impl Seek for Watched<'_, '_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

/// The unpacked dump. Reports what will be written to it.
struct WatchedDump<'a, 'b> {
    file: File,
    watch: &'a Watch<'b>,
}

impl Write for WatchedDump<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let piece = &buf[..buf.len().min(DUMP_BUFFER)];
        self.watch.report(piece.len() as u64)?;
        self.file.write(piece)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Hands out as many bytes as `allowance` says, which its owner renews.
struct Bounded<'a, R> {
    reader: R,
    allowance: &'a Cell<u64>,
}

impl<R: Read> Read for Bounded<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let allowed = self.allowance.get();
        if allowed == 0 {
            return Err(io::Error::new(ErrorKind::InvalidData, "its headers are damaged or too large"));
        }
        let len = usize::try_from(allowed).map_or(buf.len(), |allowed| allowed.min(buf.len()));
        let read = self.reader.read(&mut buf[..len])?;
        self.allowance.set(allowed - read as u64);
        Ok(read)
    }

    /// The ZIP crate reads the end record of a ZIP64 archive in one piece and
    /// reserves memory for all files it claims, before it looks for them.
    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let mut filled = 0;
        while filled < buf.len() {
            match self.read(&mut buf[filled..]) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(read) => filled += read,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        if claimed_files(buf).is_some_and(|files| files > MAX_FILES) {
            return Err(io::Error::new(ErrorKind::InvalidData, "it has too many files"));
        }
        Ok(())
    }
}

/// The number of files, if this is the end record of a ZIP64 archive. Without
/// one there are at most 65535.
fn claimed_files(record: &[u8]) -> Option<u64> {
    const LEN: usize = 56;
    if record.len() != LEN || !record.starts_with(b"PK\x06\x06") {
        return None;
    }
    <[u8; 8]>::try_from(&record[32..40]).ok().map(u64::from_le_bytes)
}

impl<R: Seek> Seek for Bounded<'_, R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.reader.seek(position)
    }

    /// Without this, asking for the position would empty the buffer.
    fn stream_position(&mut self) -> io::Result<u64> {
        self.reader.stream_position()
    }
}

/// The content of one entry, which must have the size it announced. Remembers
/// why it could not be read.
struct Content<'a> {
    reader: &'a mut dyn Read,
    left: u64,
    failed: Option<ImportError>,
}

impl Content<'_> {
    fn read_checked(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Reading on at the end makes a ZIP file compare the checksum.
        let read = self.reader.read(buf)?;
        if read == 0 && self.left > 0 {
            return Err(io::Error::new(ErrorKind::UnexpectedEof, "a file in the archive is cut off"));
        }
        self.left = self
            .left
            .checked_sub(read as u64)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "a file in the archive is longer than announced"))?;
        Ok(read)
    }
}

impl Read for Content<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.read_checked(buf).map_err(|error| {
            if error.kind() == ErrorKind::Interrupted {
                return error;
            }
            let told = io::Error::new(error.kind(), error.to_string());
            self.failed = Some(read_failed(error));
            told
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use flate2::write::GzEncoder;
    use flate2::Compression;
    use zip::write::{FullFileOptions, SimpleFileOptions};
    use zip::{AesMode, ZipWriter};

    use super::*;

    const MODIFIED: u32 = 1_700_000_000;
    const SONG: &str = "var/azuracast/stations/radio/media/a.mp3";
    const POLISH: &str = "var/azuracast/stations/radio/media/Zażółć gęślą.mp3";
    const DUMP_TEXT: &[u8] = b"-- MariaDB dump\nINSERT INTO `station` VALUES (1);\n";

    enum Item<'a> {
        File(&'a str, &'a [u8]),
        Folder(&'a str),
        Link(&'a str),
    }

    /// Replaces every occurrence and counts them.
    fn patch(bytes: &mut [u8], from: &[u8], to: &[u8]) -> usize {
        let places: Vec<usize> = bytes
            .windows(from.len())
            .enumerate()
            .filter(|(_, window)| *window == from)
            .map(|(place, _)| place)
            .collect();
        for place in &places {
            bytes[*place..place + to.len()].copy_from_slice(to);
        }
        places.len()
    }

    /// Names are never marked as UTF-8: they are written in ASCII with the
    /// same length and put in afterwards.
    fn zip_of(items: &[Item<'_>]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut renamed = Vec::new();
        for item in items {
            match *item {
                Item::File(path, content) => {
                    let method = if path == DUMP {
                        CompressionMethod::Deflated
                    } else {
                        CompressionMethod::Stored
                    };
                    let mut options = FullFileOptions::default().compression_method(method);
                    let mut field = [1; 5];
                    field[1..].copy_from_slice(&MODIFIED.to_le_bytes());
                    options.add_extra_data(0x5455, field, false).unwrap();
                    let ascii: String = path
                        .bytes()
                        .map(|byte| if byte.is_ascii() { char::from(byte) } else { '~' })
                        .collect();
                    zip.start_file(ascii.as_str(), options).unwrap();
                    zip.write_all(content).unwrap();
                    if ascii != path {
                        renamed.push((ascii, path));
                    }
                }
                Item::Folder(path) => zip.add_directory(path, SimpleFileOptions::default()).unwrap(),
                Item::Link(path) => zip.add_symlink(path, "/etc/passwd", SimpleFileOptions::default()).unwrap(),
            }
        }
        let mut bytes = zip.finish().unwrap().into_inner();
        for (ascii, path) in renamed {
            // In front of the content and in the directory.
            assert_eq!(patch(&mut bytes, ascii.as_bytes(), path.as_bytes()), 2);
        }
        bytes
    }

    /// Long names are written in the way of GNU or of PAX.
    fn tar_of(items: &[Item<'_>], pax: bool) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for item in items {
            let mut header = tar::Header::new_gnu();
            let (path, content) = match *item {
                Item::File(path, content) => {
                    header.set_entry_type(tar::EntryType::Regular);
                    (path, content)
                }
                Item::Folder(path) => {
                    header.set_entry_type(tar::EntryType::Directory);
                    (path, &b""[..])
                }
                Item::Link(path) => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_link_name("/etc/passwd").unwrap();
                    (path, &b""[..])
                }
            };
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(MODIFIED.into());
            let name = path.as_bytes();
            if name.len() > 100 {
                if !pax {
                    tar.append_data(&mut header, path, content).unwrap();
                    continue;
                }
                tar.append_pax_extensions([("path", name)]).unwrap();
            }
            // Set by hand, because the crate refuses hostile names.
            let short = &name[..name.len().min(100)];
            header.as_old_mut().name[..short.len()].copy_from_slice(short);
            header.set_cksum();
            tar.append(&header, content).unwrap();
        }
        tar.into_inner().unwrap()
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn archives(items: &[Item<'_>]) -> [(&'static str, Vec<u8>); 3] {
        [
            ("zip", zip_of(items)),
            ("gzip", gzip(&tar_of(items, false))),
            ("zstd", zstd::encode_all(&tar_of(items, true)[..], 1).unwrap()),
        ]
    }

    /// Bytes that cannot be compressed.
    fn noise(len: usize) -> Vec<u8> {
        let mut state = 1_u32;
        std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .take(len)
        .collect()
    }

    struct Place {
        dir: tempfile::TempDir,
    }

    impl Place {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        /// The name says nothing about the format.
        fn archive(&self, bytes: &[u8]) -> PathBuf {
            let path = self.dir.path().join("backup.zip");
            fs::write(&path, bytes).unwrap();
            path
        }

        fn dump(&self) -> PathBuf {
            self.dir.path().join("dump.sql")
        }

        fn open(&self, bytes: &[u8]) -> Result<Contents, ImportError> {
            open(&self.archive(bytes), &self.dump(), &mut |_| Ok(()))
        }
    }

    #[test]
    fn all_formats_give_the_same_files() {
        let song = noise(100_000);
        let long = format!("var/azuracast/stations/radio/media/{}/b.mp3", "long".repeat(40));
        let items = [
            Item::Folder("var/azuracast/stations/radio/media/"),
            Item::File("./var/azuracast/stations/radio/media/a.mp3", &song),
            Item::File(POLISH, b"polish"),
            Item::File(&long, b"long"),
            Item::File("var/azuracast/stations/radio/media/empty.mp3", b""),
            Item::File("var/azuracast/stations/radio/media/../evil.mp3", b"evil"),
            Item::File("../../evil.mp3", b"evil"),
            Item::File("var//evil.mp3", b"evil"),
            Item::File("var/./evil.mp3", b"evil"),
            Item::Link("var/azuracast/stations/radio/media/link.mp3"),
            // Again, by another name for the ZIP file.
            Item::File("/var/azuracast/stations/radio/media/a.mp3", b"second"),
            Item::File(DUMP, DUMP_TEXT),
        ];
        let expected: [(&str, &[u8]); 5] = [
            (SONG, &song),
            (POLISH, b"polish"),
            (&long, b"long"),
            ("var/azuracast/stations/radio/media/empty.mp3", b""),
            (DUMP, DUMP_TEXT),
        ];
        let sizes = Contents::of(&expected.map(|(path, content)| (path, content.len() as u64)));
        let expected: BTreeMap<String, Vec<u8>> = expected
            .into_iter()
            .map(|(path, content)| (path.to_owned(), content.to_vec()))
            .collect();

        for (format, bytes) in archives(&items) {
            let place = Place::new();
            let archive = place.archive(&bytes);
            // Longer than the new one, which must replace it.
            fs::write(place.dump(), "old".repeat(1000)).unwrap();
            let mut reported = 0;
            let contents = open(&archive, &place.dump(), &mut |bytes| {
                reported += bytes;
                Ok(())
            })
            .unwrap();
            assert_eq!(contents.files, sizes.files, "{format}");
            assert_eq!(fs::read(place.dump()).unwrap(), DUMP_TEXT, "{format}");
            assert_eq!(fs::metadata(place.dump()).unwrap().permissions().mode() & 0o777, 0o600, "{format}");
            let most = (bytes.len() + DUMP_TEXT.len()) as u64;
            if format == "zip" {
                assert!(reported > 0 && reported <= most, "{reported}");
            } else {
                assert_eq!(reported, most, "{format}");
            }

            let mut found = BTreeMap::new();
            for_each_file(&archive, &mut |_| Ok(true), &mut |entry, content| {
                let mut read = Vec::new();
                content.read_to_end(&mut read).unwrap();
                assert_eq!(entry.bytes, read.len() as u64, "{format}");
                assert_eq!(entry.modified, time(MODIFIED.into()), "{format}");
                assert!(found.insert(entry.path.to_owned(), read).is_none(), "{format}: {}", entry.path);
                Ok(ControlFlow::Continue(()))
            })
            .unwrap();
            assert_eq!(found, expected, "{format}");

            // Content that nobody reads does not disturb the next files.
            let mut visited = Vec::new();
            for_each_file(&archive, &mut |path| Ok(path != POLISH), &mut |entry, _| {
                visited.push(entry.path.to_owned());
                Ok(ControlFlow::Continue(()))
            })
            .unwrap();
            assert_eq!(
                visited,
                [SONG, long.as_str(), "var/azuracast/stations/radio/media/empty.mp3", DUMP],
                "{format}"
            );
        }
    }

    #[test]
    fn a_truncated_archive_is_invalid() {
        let song = noise(300_000);
        for (format, bytes) in archives(&[Item::File(SONG, &song), Item::File(DUMP, DUMP_TEXT)]) {
            for len in [bytes.len() / 2, bytes.len() - 4] {
                let place = Place::new();
                let result = place.open(&bytes[..len]);
                assert!(matches!(result, Err(ImportError::Invalid(_))), "{format}, {len} bytes: {result:?}");
                assert!(!place.dump().exists(), "{format}");
            }
            let place = Place::new();
            let archive = place.archive(&bytes[..bytes.len() / 2]);
            let result = for_each_file(&archive, &mut |_| Ok(true), &mut |_, content| {
                io::copy(content, &mut io::sink())
                    .map(|_| ControlFlow::Continue(()))
                    .map_err(|error| ImportError::Failed(error.to_string()))
            });
            assert!(matches!(result, Err(ImportError::Invalid(_))), "{format}: {result:?}");
        }
    }

    #[test]
    fn damaged_content_is_invalid_even_when_the_visitor_ignores_it() {
        let song = noise(100_000);
        let mut bytes = zip_of(&[Item::File(SONG, &song), Item::File(DUMP, DUMP_TEXT)]);
        assert_eq!(patch(&mut bytes, &song[50_000..50_032], &[0; 32]), 1);
        let place = Place::new();
        let archive = place.archive(&bytes);
        let result = for_each_file(&archive, &mut |_| Ok(true), &mut |_, content| {
            let _ = io::copy(content, &mut io::sink());
            Ok(ControlFlow::Break(()))
        });
        assert!(matches!(result, Err(ImportError::Invalid(_))), "{result:?}");
    }

    #[test]
    fn errors_of_the_visitor_are_kept() {
        for (format, bytes) in archives(&[Item::File(SONG, b"song"), Item::File(DUMP, DUMP_TEXT)]) {
            let place = Place::new();
            let mut visits = 0;
            let result = for_each_file(&place.archive(&bytes), &mut |_| Ok(true), &mut |_, _| {
                visits += 1;
                Err(ImportError::Cancelled)
            });
            assert!(matches!(result, Err(ImportError::Cancelled)), "{format}: {result:?}");
            assert_eq!(visits, 1, "{format}");
        }
    }

    #[test]
    fn errors_of_the_choice_are_kept_behind_the_last_wanted_file() {
        for (format, bytes) in archives(&[Item::File(SONG, b"song"), Item::File(DUMP, DUMP_TEXT)]) {
            let place = Place::new();
            let mut visits = 0;
            let result = for_each_file(
                &place.archive(&bytes),
                &mut |path| if path == SONG { Ok(true) } else { Err(ImportError::Cancelled) },
                &mut |_, _| {
                    visits += 1;
                    Ok(ControlFlow::Continue(()))
                },
            );
            assert!(matches!(result, Err(ImportError::Cancelled)), "{format}: {result:?}");
            assert_eq!(visits, 1, "{format}");
        }
    }

    #[test]
    fn nothing_is_read_after_a_break() {
        let song = noise(300_000);
        let items = [Item::File(SONG, b"song"), Item::File(POLISH, &song), Item::File(DUMP, DUMP_TEXT)];
        for (format, mut bytes) in archives(&items) {
            if format == "zip" {
                assert_eq!(patch(&mut bytes, &song[50_000..50_032], &[0; 32]), 1);
            } else {
                bytes.truncate(bytes.len() / 2);
            }
            let place = Place::new();
            let archive = place.archive(&bytes);
            for (answer, expected_visits) in [(ControlFlow::Continue(()), 2), (ControlFlow::Break(()), 1)] {
                let mut visits = 0;
                let result = for_each_file(&archive, &mut |_| Ok(true), &mut |_, content| {
                    visits += 1;
                    let _ = io::copy(content, &mut io::sink());
                    Ok(answer)
                });
                assert_eq!(visits, expected_visits, "{format}");
                if answer.is_break() {
                    assert!(result.is_ok(), "{format}: {result:?}");
                } else {
                    assert!(matches!(result, Err(ImportError::Invalid(_))), "{format}: {result:?}");
                }
            }
        }
    }

    #[test]
    fn the_watcher_stops_the_reading() {
        let song = noise(300_000);
        for (format, bytes) in archives(&[Item::File(SONG, &song), Item::File(DUMP, DUMP_TEXT)]) {
            for calls in [1, 3] {
                let place = Place::new();
                let mut left = calls;
                let result = open(&place.archive(&bytes), &place.dump(), &mut |_| {
                    left -= 1;
                    if left == 0 {
                        Err(ImportError::Cancelled)
                    } else {
                        Ok(())
                    }
                });
                assert!(matches!(result, Err(ImportError::Cancelled)), "{format}: {result:?}");
                assert!(!place.dump().exists(), "{format}");
            }
        }
    }

    #[test]
    fn a_dump_that_grows_is_stopped_in_time() {
        const MIB: u64 = 1024 * 1024;
        // A few kilobytes in the archive.
        let text = vec![b'-'; 24 * MIB as usize];
        for (format, bytes) in archives(&[Item::File(DUMP, &text)]) {
            let place = Place::new();
            let mut on_disk = 0;
            let result = open(&place.archive(&bytes), &place.dump(), &mut |_| {
                on_disk = fs::metadata(place.dump()).map_or(0, |metadata| metadata.len());
                if on_disk < MIB {
                    Ok(())
                } else {
                    Err(ImportError::NoSpace { needed: 1, free: 0 })
                }
            });
            assert!(
                matches!(result, Err(ImportError::NoSpace { needed: 1, free: 0 })),
                "{format}: {result:?}"
            );
            assert!((MIB..=2 * MIB).contains(&on_disk), "{format}: {on_disk}");
            assert!(!place.dump().exists(), "{format}");
        }
    }

    #[test]
    fn large_headers_are_invalid() {
        // Larger than the limit for headers, which must not count it.
        let song = vec![0; 3 * 1024 * 1024];
        let files = tar_of(&[Item::File(SONG, &song), Item::File(DUMP, DUMP_TEXT)], false);
        for kind in [tar::EntryType::XHeader, tar::EntryType::GNULongLink] {
            for (len, is_valid) in [(4096, true), (2 * 1024 * 1024, false)] {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(kind);
                header.set_size(len);
                header.set_cksum();
                let mut tar = tar::Builder::new(Vec::new());
                tar.append(&header, io::repeat(b'x').take(len)).unwrap();
                let mut bytes = tar.into_inner().unwrap();
                // The mark of the end.
                bytes.truncate(bytes.len() - 1024);
                bytes.extend_from_slice(&files);
                let result = Place::new().open(&gzip(&bytes));
                if is_valid {
                    assert_eq!(result.unwrap().size(SONG), Some(song.len() as u64), "{kind:?}");
                } else {
                    assert!(matches!(result, Err(ImportError::Invalid(_))), "{kind:?}: {result:?}");
                }
            }
        }
    }

    #[test]
    fn long_names_are_invalid() {
        for (len, is_valid) in [(MAX_NAME_BYTES, true), (MAX_NAME_BYTES + 1, false)] {
            let name = "n".repeat(len);
            for (format, bytes) in archives(&[Item::File(&name, b"song"), Item::File(DUMP, DUMP_TEXT)]) {
                let result = Place::new().open(&bytes);
                if is_valid {
                    assert_eq!(result.unwrap().size(&name), Some(4), "{format}");
                } else {
                    assert!(matches!(result, Err(ImportError::Invalid(_))), "{format}: {result:?}");
                }
            }
        }
    }

    #[test]
    fn too_many_names_are_invalid() {
        let mut names = Names::default();
        for _ in 0..MAX_FILES {
            names.add("a").unwrap();
        }
        assert!(matches!(names.add("a"), Err(ImportError::Invalid(_))));

        let mut names = Names::default();
        let name = "n".repeat(MAX_NAME_BYTES);
        for _ in 0..MAX_NAMES_BYTES / MAX_NAME_BYTES as u64 {
            names.add(&name).unwrap();
        }
        assert!(matches!(names.add("a"), Err(ImportError::Invalid(_))));
    }

    #[test]
    fn a_zip_file_that_claims_too_many_files_is_refused_early() {
        for (files, is_refused) in [(MAX_FILES, false), (MAX_FILES + 1, true), (u64::MAX, true)] {
            let bytes = [
                &b"PK\x03\x04"[..],
                // The end record of ZIP64, ...
                &b"PK\x06\x06"[..],
                &44_u64.to_le_bytes()[..],
                &[45, 0, 45, 0][..],
                &[0; 8][..],
                &files.to_le_bytes()[..],
                &files.to_le_bytes()[..],
                &[0; 16][..],
                // ... where it is, ...
                &b"PK\x06\x07"[..],
                &[0; 4][..],
                &4_u64.to_le_bytes()[..],
                &1_u32.to_le_bytes()[..],
                // ... and the old end record, which refers to it.
                &b"PK\x05\x06"[..],
                &[0; 4][..],
                &[0xff; 12][..],
                &[0; 2][..],
            ]
            .concat();
            // The archive is too small for any of these numbers, but the
            // crate compares that only after it has read the record.
            match Place::new().open(&bytes) {
                Err(ImportError::Invalid(reason)) => assert_eq!(reason.contains("too many files"), is_refused, "{files}: {reason}"),
                result => panic!("{files}: {result:?}"),
            }
        }
    }

    #[test]
    fn archives_without_a_dump_are_invalid() {
        let without = archives(&[Item::File(SONG, b"song")]);
        let empty = archives(&[Item::File(SONG, b"song"), Item::File(DUMP, b"")]);
        for (format, bytes) in without.into_iter().chain(empty) {
            let place = Place::new();
            let result = place.open(&bytes);
            assert!(matches!(result, Err(ImportError::Invalid(_))), "{format}: {result:?}");
            assert!(!place.dump().exists(), "{format}");
        }
    }

    #[test]
    fn other_and_encrypted_files_are_invalid() {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Xz);
        zip.start_file(DUMP, options).unwrap();
        zip.write_all(DUMP_TEXT).unwrap();
        // Its header says how much memory it takes.
        let hungry = zip.finish().unwrap().into_inner();
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().with_aes_encryption(AesMode::Aes128, "secret");
        zip.start_file(DUMP, options).unwrap();
        zip.write_all(DUMP_TEXT).unwrap();
        let encrypted = zip.finish().unwrap().into_inner();
        let plain_tar = tar_of(&[Item::File(DUMP, DUMP_TEXT)], false);
        let no_tar = gzip(&noise(10_000));
        for bytes in [
            &hungry[..],
            &encrypted[..],
            &plain_tar[..],
            &no_tar[..],
            DUMP_TEXT,
            &b"PK"[..],
            &b""[..],
        ] {
            let result = Place::new().open(bytes);
            assert!(matches!(result, Err(ImportError::Invalid(_))), "{result:?}");
        }
        let place = Place::new();
        let result = open(&place.dir.path().join("missing.zip"), &place.dump(), &mut |_| Ok(()));
        assert!(matches!(result, Err(ImportError::NotFound)), "{result:?}");
    }
}
