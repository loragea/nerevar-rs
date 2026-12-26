//! Making a `.zip` of a mod that comes as `.7z` or `.rar`, before it is sent, and of one that
//! goes back to the host it came from ([`pack`]).
//!
//! Most mods are published like that, and a host unpacks neither. That stays so: whoever
//! has stolen a token can send a host anything, and code that reads two more formats is
//! two more ways in. The co-admin's own computer reads an archive that they chose
//! themselves, and the host gets an ordinary `.zip`, held to the same limits and checks as
//! any other.
//!
//! The library that everybody uses for RAR may not be passed on with a program under the
//! GPL. `rars` may.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::rc::Rc;

use rars::{
    ArchiveMember, ArchiveMemberDetail, ArchiveReadOptions, AttrSource, ErrorKind,
    ExtractionDecision,
};
use sevenz_rust2::{ArchiveEntry, ArchiveReader, Block, EncoderMethod, Password};
use sha2::{Digest as _, Sha256};
use tokio_util::sync::CancellationToken;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::host_text::{host_name, host_words};
use crate::admin::upload::MOST_FILES;
use crate::instance_data::checksum::hex_encode;
use crate::instance_data::ManifestPackage;
use crate::lerevar_server::MAX_PACKAGE_UPLOAD_BYTES;

/// An archive can ask for any amount of memory for what is unpacked last, its dictionary. The
/// programs that pack them offer no more than this unless somebody goes looking for it.
const MOST_MEMORY: u64 = 1 << 30;

/// Room for the longest list of files that a host takes, with some 300 bytes for each.
const LONGEST_LIST: u64 = 64 << 20;

const UNPACK_IT: &str = "Unpack it, and pack its files as a .zip.";

/// The formats that are made a `.zip` of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Repacked {
    SevenZip,
    Rar,
}

impl Repacked {
    /// By how the file begins, since many are named as something else. `None` is any other
    /// file.
    pub fn of(archive: &Path) -> io::Result<Option<Self>> {
        let mut start = Vec::new();
        File::open(archive)?.take(6).read_to_end(&mut start)?;
        Ok(match &start[..] {
            b"7z\xbc\xaf\x27\x1c" => Some(Self::SevenZip),
            b"Rar!\x1a\x07" => Some(Self::Rar),
            _ => None,
        })
    }

    /// Why no `.zip` can be made of it, as far as its list of files tells.
    pub fn problem(self, archive: &Path) -> Result<(), String> {
        or_in_words(|| match self {
            Self::SevenZip => open_7z(archive).map(drop),
            Self::Rar => open_rar(archive).map(drop),
        })
    }
}

/// The libraries may panic on an archive that nobody has thought of.
fn or_in_words<T>(read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err(format!("It cannot be unpacked here. {UNPACK_IT}")))
}

/// Makes a `.zip` of `archive` and returns it, ready to be read. It lies in `folder` and is
/// gone when it is closed, also by a crash. Only on Windows does it have a name until then.
///
/// `told` hears how many bytes are unpacked, and of how many.
pub(super) fn repack(
    archive: &Path,
    format: Repacked,
    folder: &Path,
    stop: CancellationToken,
    told: impl FnMut(u64, u64) + 'static,
) -> Result<File, String> {
    let zip = NewZip::in_folder(folder, stop, told)?;
    or_in_words(|| match format {
        Repacked::SevenZip => repack_7z(archive, zip),
        Repacked::Rar => repack_rar(archive, zip),
    })
}

/// Makes a `.zip` of the files of `package`, which are in `files_in`, like [`repack`]. They
/// have to be what the host had, whose checksums are in `package`.
pub(super) fn pack(
    files_in: &Path,
    package: &ManifestPackage,
    folder: &Path,
    stop: CancellationToken,
    told: impl FnMut(u64, u64) + 'static,
) -> Result<File, String> {
    let mut zip = NewZip::in_folder(folder, stop, told)?;
    zip.total = package.total_size_bytes;
    // A host drops a folder that everything is in. This one, and not one of the mod's own.
    const AROUND_IT_ALL: &str = "mod";
    let changed = |path: &str| {
        let path = host_name(path);
        format!("Its old files are not on this computer any more, or somebody has changed {path}.")
    };
    let begun = zip.begin_folder(AROUND_IT_ALL);
    begun.map_err(|error| zip.why(error))?;
    for entry in &package.files {
        let file = File::open(files_in.join(&entry.path)).map_err(|_| changed(&entry.path))?;
        let begun = zip.begin_file(&format!("{AROUND_IT_ALL}/{}", entry.path), entry.size);
        begun.map_err(|error| zip.why(error))?;
        let mut read = Hashed {
            file,
            hasher: Sha256::new(),
        };
        io::copy(&mut read, &mut zip).map_err(|error| zip.why(error))?;
        if format!("sha256:{}", hex_encode(read.hasher.finalize())) != entry.checksum {
            return Err(changed(&entry.path));
        }
    }
    zip.finish()
}

/// Adds up what is read of a file.
struct Hashed {
    file: File,
    hasher: Sha256,
}

impl Read for Hashed {
    fn read(&mut self, piece: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(piece)?;
        self.hasher.update(&piece[..read]);
        Ok(read)
    }
}

fn open_7z(archive: &Path) -> Result<ArchiveReader<File>, String> {
    let file = File::open(archive).map_err(|error| format!("It cannot be read: {error}."))?;
    // It counts its own buffers in, for which there has to be room beside the dictionaries.
    let in_kib = (MOST_MEMORY + (64 << 20)) / 1024;
    let reader = ArchiveReader::new_with_memory_limit(file, Password::empty(), in_kib as usize)
        .map_err(|error| in_words_7z(&error))?;
    let blocks = &reader.archive().blocks;
    if blocks.iter().any(|block| memory_7z(block) > MOST_MEMORY) {
        return Err(takes_too_much_memory());
    }
    let files = &reader.archive().files;
    if files.len() as u64 > MOST_FILES {
        return Err(holds_too_many_files());
    }
    if (0..files.len()).any(|index| reader.archive().is_file_encrypted(index)) {
        return Err(has_a_password());
    }
    for file in files {
        if is_link_7z(file) {
            return Err(holds_a_link(file.name()));
        }
        path_in_zip(file.name())?;
    }
    Ok(reader)
}

/// What the dictionaries of a block take. They are in memory together, and the library's limit
/// is for each of them.
fn memory_7z(block: &Block) -> u64 {
    let dictionaries =
        block.coders.iter().map(
            |coder| match (coder.encoder_method_id(), coder.properties()) {
                (EncoderMethod::ID_LZMA2, [size, ..]) => {
                    let size = u64::from(*size).min(40);
                    (2 | size & 1) << (size / 2 + 11)
                }
                (EncoderMethod::ID_LZMA | EncoderMethod::ID_PPMD, [_, a, b, c, d, ..]) => {
                    u32::from_le_bytes([*a, *b, *c, *d]).into()
                }
                _ => 0,
            },
        );
    dictionaries.sum()
}

fn is_link_7z(entry: &ArchiveEntry) -> bool {
    /// Then the upper half is what Unix keeps of a file.
    const HAS_UNIX_MODE: u32 = 0x8000;
    const REPARSE_POINT: u32 = 0x400;
    let attributes = entry.windows_attributes();
    let is_unix_link = attributes & HAS_UNIX_MODE != 0 && is_unix_link((attributes >> 16).into());
    entry.has_windows_attributes && (is_unix_link || attributes & REPARSE_POINT != 0)
}

fn is_unix_link(mode: u64) -> bool {
    mode & 0o170_000 == 0o120_000
}

fn repack_7z(archive: &Path, mut zip: NewZip) -> Result<File, String> {
    let mut reader = open_7z(archive)?;
    let files = reader.archive().files.iter();
    zip.total = files.map(|file| file.size()).fold(0, u64::saturating_add);
    let read = reader.for_each_entries(|entry, content| {
        // It says that a file is to be deleted.
        if entry.is_anti_item() {
            return Ok(true);
        }
        if entry.is_directory() {
            zip.begin_folder(entry.name())?;
        } else {
            zip.begin_file(entry.name(), entry.size())?;
            io::copy(content, &mut zip)?;
        }
        Ok(true)
    });
    match (zip.problem.take(), read) {
        (Some(problem), _) => Err(problem),
        (None, Err(error)) => Err(in_words_7z(&error)),
        (None, Ok(())) => zip.finish(),
    }
}

fn in_words_7z(error: &sevenz_rust2::Error) -> String {
    use sevenz_rust2::Error;
    match error {
        Error::PasswordRequired | Error::MaybeBadPassword(_) => has_a_password(),
        Error::UnsupportedCompressionMethod(_)
        | Error::Unsupported(_)
        | Error::ExternalUnsupported
        | Error::UnsupportedVersion { .. } => packed_unusually(),
        Error::MaxMemLimited { .. } => takes_too_much_memory(),
        other => cannot_be_unpacked(other),
    }
}

/// What it takes to read a `.rar`, and no more than that.
fn rar_options() -> ArchiveReadOptions<'static> {
    ArchiveReadOptions::new()
        .with_max_header_count(MOST_FILES)
        .with_max_header_bytes(LONGEST_LIST)
        .with_max_rar50_dictionary_bytes(MOST_MEMORY)
}

fn open_rar(path: &Path) -> Result<rars::Archive, String> {
    let archive =
        rars::ArchiveReader::read_path_with_options(path, rar_options()).map_err(|error| {
            match error.kind() {
                ErrorKind::ResourceLimit => holds_too_many_files(),
                _ => in_words_rar(&error),
            }
        })?;
    if archive.is_volume() {
        return Err(format!(
            "It is one part of an archive in several. {UNPACK_IT}"
        ));
    }
    // What is missing would not be noticed otherwise.
    if archive
        .truncation()
        .is_some_and(|cut| !cut.members_complete)
    {
        return Err(cannot_be_unpacked(&"it ends too early"));
    }
    for member in archive.members() {
        if member.meta.is_encrypted {
            return Err(has_a_password());
        }
        if !member.meta.is_stored && dictionary_rar(&member) > MOST_MEMORY {
            return Err(takes_too_much_memory());
        }
        let name = name_in_rar(&member);
        if is_link_rar(&member) {
            return Err(holds_a_link(&name));
        }
        path_in_zip(&name)?;
    }
    Ok(archive)
}

/// Before RAR 5 it was never more than 4 MiB.
fn dictionary_rar(member: &ArchiveMember) -> u64 {
    let ArchiveMemberDetail::Rar50Plus {
        compression_info, ..
    } = member.detail
    else {
        return 0;
    };
    // Those of RAR 7 come in steps between the powers of two.
    let is_rar_7 = compression_info & 0x3f != 0;
    let steps = if is_rar_7 {
        compression_info >> 15 & 0x1f
    } else {
        0
    };
    (32 + steps) << (12 + (compression_info >> 10 & 0x1f))
}

/// Also a file that is only noted as the same as another one in the archive.
fn is_link_rar(member: &ArchiveMember) -> bool {
    let is_unix = member.meta.attr_source() == AttrSource::Unix;
    member.meta.is_redirection || (is_unix && is_unix_link(member.meta.file_attr))
}

/// Old ones hold names as DOS wrote them.
fn name_in_rar(member: &ArchiveMember) -> String {
    let raw = &member.meta.name;
    let is_text = member.name_is_unicode() || std::str::from_utf8(raw).is_ok();
    let of_dos = (!is_text).then_some(rars::filename::LegacyNameEncoding::Cp437);
    let name = member.decoded_name(of_dos).unwrap_or(raw.into());
    String::from_utf8_lossy(&name).into_owned()
}

fn repack_rar(path: &Path, mut zip: NewZip) -> Result<File, String> {
    let archive = open_rar(path)?;
    let sizes = archive.members().map(|member| member.meta.unpacked_size);
    zip.total = sizes.fold(0, u64::saturating_add);
    let zip = Rc::new(RefCell::new(zip));
    let read = archive.extract_with_control(rar_options(), |member| {
        let name = name_in_rar(member);
        if member.meta.is_directory {
            zip.borrow_mut().begin_folder(&name)?;
            return Ok(ExtractionDecision::Extract(Box::new(io::sink())));
        }
        let size = member.meta.unpacked_size;
        zip.borrow_mut().begin_file(&name, size)?;
        Ok(ExtractionDecision::Extract(Box::new(Shared(zip.clone()))))
    });
    let problem = zip.borrow_mut().problem.take();
    match (problem, read) {
        (Some(problem), _) => Err(problem),
        (None, Err(error)) => Err(in_words_rar(&error)),
        (None, Ok(_)) => Rc::into_inner(zip)
            .ok_or("The archive is still being unpacked.")?
            .into_inner()
            .finish(),
    }
}

fn in_words_rar(error: &rars::Error) -> String {
    match error.kind() {
        ErrorKind::PasswordRequired | ErrorKind::BadPassword => has_a_password(),
        ErrorKind::UnsupportedFeature | ErrorKind::UnsupportedFormat => packed_unusually(),
        ErrorKind::ResourceLimit => takes_too_much_memory(),
        _ => cannot_be_unpacked(error),
    }
}

fn has_a_password() -> String {
    format!("It is locked with a password. {UNPACK_IT}")
}

fn packed_unusually() -> String {
    // What is locked together with its list of files is read as that too.
    format!(
        "It is locked with a password, or packed in a way that Lerevar cannot read. {UNPACK_IT}"
    )
}

fn holds_too_many_files() -> String {
    format!("Its list of files is too long. A host takes {MOST_FILES} files at most.")
}

fn takes_too_much_memory() -> String {
    format!("It takes too much memory to unpack here. {UNPACK_IT}")
}

fn cannot_be_unpacked(error: &dyn std::fmt::Display) -> String {
    let error = host_words(&error.to_string());
    format!("It cannot be unpacked, and may be damaged. Download it again. ({error})")
}

fn holds_a_link(name: &str) -> String {
    let name = host_name(name);
    format!("It holds a link, {name}, in place of a file. {UNPACK_IT}")
}

/// The path of a file as a zip has it. Both formats have been written with either slash.
fn path_in_zip(name: &str) -> Result<String, String> {
    let path = name.replace('\\', "/");
    let parts = path.split('/').filter(|part| !matches!(*part, "" | "."));
    let parts: Vec<_> = parts.collect();
    if parts.contains(&"..") || path.contains('\0') {
        return Err(format!(
            "It holds a file that would not land in the mod's folder, {}. {UNPACK_IT}",
            host_name(name)
        ));
    }
    Ok(parts.join("/"))
}

/// The `.zip` that is being made.
struct NewZip {
    zip: ZipWriter<BufWriter<AtMost>>,
    names: HashSet<String>,
    done: u64,
    total: u64,
    stop: CancellationToken,
    told: Box<dyn FnMut(u64, u64)>,
    /// Why it cannot go on. What reads the archive only hears that it does not.
    problem: Option<String>,
}

impl NewZip {
    fn in_folder(
        folder: &Path,
        stop: CancellationToken,
        told: impl FnMut(u64, u64) + 'static,
    ) -> Result<Self, String> {
        let no_file = |error: io::Error| {
            format!(
                "No .zip can be made of it in {}: {error}.",
                folder.display()
            )
        };
        std::fs::create_dir_all(folder).map_err(no_file)?;
        let file = tempfile::tempfile_in(folder).map_err(no_file)?;
        Ok(Self {
            zip: ZipWriter::new(BufWriter::new(AtMost {
                file,
                at: 0,
                most: MAX_PACKAGE_UPLOAD_BYTES,
            })),
            names: HashSet::new(),
            done: 0,
            total: 0,
            stop,
            told: Box::new(told),
            problem: None,
        })
    }

    /// What `error` came from, if that was here, or else the error itself.
    fn why(&mut self, error: io::Error) -> String {
        self.problem
            .take()
            .unwrap_or_else(|| format!("It cannot be read: {error}."))
    }

    fn go_on(&mut self) -> io::Result<()> {
        if self.stop.is_cancelled() {
            return Err(self.end_with("It was cancelled.".to_string()));
        }
        Ok(())
    }

    fn begin_folder(&mut self, name: &str) -> io::Result<()> {
        self.go_on()?;
        let path = path_in_zip(name).map_err(|problem| self.end_with(problem))?;
        if path.is_empty() || !self.names.insert(path.clone()) {
            return Ok(());
        }
        let begun = self.zip.add_directory(path, SimpleFileOptions::default());
        begun.map_err(|error| self.not_written(error.into()))
    }

    fn begin_file(&mut self, name: &str, size: u64) -> io::Result<()> {
        self.go_on()?;
        let path = path_in_zip(name).map_err(|problem| self.end_with(problem))?;
        if !self.names.insert(path.clone()) {
            let path = host_name(&path);
            return Err(self.end_with(format!("It holds {path} twice. {UNPACK_IT}")));
        }
        // A higher level takes ten times as long, and an upload gains two hundredths by it.
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Zstd)
            .compression_level(Some(9))
            .large_file(size >= u32::MAX.into());
        let begun = self.zip.start_file(path, options);
        begun.map_err(|error| self.not_written(error.into()))
    }

    fn finish(self) -> Result<File, String> {
        let written = self.zip.finish().map_err(io::Error::from);
        let written = written.and_then(|file| Ok(file.into_inner()?.file));
        let ready = written.and_then(|mut file| file.rewind().map(|()| file));
        ready.map_err(|error| why_not_written(&error))
    }

    fn not_written(&mut self, error: io::Error) -> io::Error {
        self.end_with(why_not_written(&error))
    }

    fn end_with(&mut self, problem: String) -> io::Error {
        self.problem.get_or_insert(problem);
        io::Error::other("no .zip is made of it")
    }
}

impl Write for NewZip {
    fn write(&mut self, piece: &[u8]) -> io::Result<usize> {
        self.go_on()?;
        let written = self.zip.write(piece);
        let written = written.map_err(|error| self.not_written(error))?;
        self.done += written as u64;
        (self.told)(self.done, self.total.max(self.done));
        Ok(written)
    }

    /// Not to the disk: this is called after each file.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn why_not_written(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::FileTooLarge => {
            "It is larger than 4 GiB as a .zip, which is the most a host takes.".to_string()
        }
        io::ErrorKind::StorageFull => {
            "This computer's disk has no room for the .zip that is made of it.".to_string()
        }
        _ => format!("No .zip can be made of it: {error}."),
    }
}

/// Where a file out of a `.rar` goes, which wants to own that.
struct Shared(Rc<RefCell<NewZip>>);

impl Write for Shared {
    fn write(&mut self, piece: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(piece)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A file that stops growing before a small archive fills the disk.
struct AtMost {
    file: File,
    at: u64,
    most: u64,
}

impl Write for AtMost {
    fn write(&mut self, piece: &[u8]) -> io::Result<usize> {
        if self.at + piece.len() as u64 > self.most {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let written = self.file.write(piece)?;
        self.at += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for AtMost {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.at = self.file.seek(to)?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rars::{ArchiveVersion, Builder};
    use sevenz_rust2::{encoder_options::AesEncoderOptions, ArchiveWriter, EncoderMethod};
    use std::path::PathBuf;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Scratch {
        fn new() -> Self {
            let name = format!("lerevar-repack-{}", uuid::Uuid::new_v4());
            let folder = std::env::temp_dir().join(name);
            std::fs::create_dir_all(folder.join("made")).unwrap();
            Self(folder)
        }

        fn write(&self, name: &str, archive: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, archive).unwrap();
            path
        }

        fn problem(&self, name: &str, archive: &[u8]) -> Result<(), String> {
            let path = self.write(name, archive);
            Repacked::of(&path).unwrap().unwrap().problem(&path)
        }

        fn repack(&self, archive: &Path) -> Result<Held, String> {
            self.repack_until(archive, CancellationToken::new(), |_, _| ())
        }

        fn repack_until(
            &self,
            archive: &Path,
            stop: CancellationToken,
            told: impl FnMut(u64, u64) + 'static,
        ) -> Result<Held, String> {
            let format = Repacked::of(archive).unwrap().expect("a .7z or .rar");
            let made = repack(archive, format, &self.0.join("made"), stop, told);
            let held = made.map(content);
            let left = std::fs::read_dir(self.0.join("made")).unwrap().count();
            assert_eq!(left, 0, "it is gone once it is closed");
            held
        }
    }

    /// The names in a zip, with what is in each.
    type Held = Vec<(String, Vec<u8>)>;

    /// `None` is a folder.
    type Files<'a> = &'a [(&'a str, Option<&'a [u8]>)];

    fn seven_zip(files: Files, password: Option<&str>) -> Vec<u8> {
        let mut writer = ArchiveWriter::new(io::Cursor::new(Vec::new())).unwrap();
        if let Some(password) = password {
            let lock = AesEncoderOptions::new(Password::from(password));
            writer.set_content_methods(vec![lock.into(), EncoderMethod::LZMA2.into()]);
            writer.set_encrypt_header(false);
        }
        for (name, content) in files {
            match content {
                Some(content) => {
                    let entry = ArchiveEntry::new_file(name);
                    writer.push_archive_entry(entry, Some(*content)).unwrap();
                }
                None => {
                    let entry = ArchiveEntry::new_directory(name);
                    writer.push_archive_entry(entry, None::<&[u8]>).unwrap();
                }
            }
        }
        writer.finish().unwrap().into_inner()
    }

    fn rar(version: ArchiveVersion, files: Files, password: Option<&str>) -> Vec<u8> {
        let mut builder = Builder::new(version)
            .solid(password.is_none())
            .password(password.map(|password| password.as_bytes().to_vec()));
        for (name, content) in files {
            let name = name.as_bytes().to_vec();
            match content {
                Some(content) => builder.add_bytes(name, content.to_vec(), None, None),
                None => builder.add_directory(name, None, None),
            }
            .unwrap();
        }
        builder.to_bytes().unwrap()
    }

    /// The same files in each format that is repacked.
    fn in_each_format(files: Files, password: Option<&str>) -> [(&'static str, Vec<u8>); 3] {
        [
            ("mod.7z", seven_zip(files, password)),
            ("new.rar", rar(ArchiveVersion::Rar50, files, password)),
            ("old.rar", rar(ArchiveVersion::Rar29, files, password)),
        ]
    }

    fn content(zip: File) -> Held {
        let mut zip = zip::ZipArchive::new(zip).unwrap();
        let mut files: Vec<_> = (0..zip.len())
            .map(|index| {
                let mut entry = zip.by_index(index).unwrap();
                let mut content = Vec::new();
                entry.read_to_end(&mut content).unwrap();
                (entry.name().to_string(), content)
            })
            .collect();
        files.sort();
        files
    }

    #[test]
    fn a_zip_holds_what_the_archive_held() {
        let texture: Vec<u8> = (0..30_000u32).flat_map(u32::to_le_bytes).collect();
        let files: Files = &[
            ("Better Bodies", None),
            ("Better Bodies/thing.esp", Some(b"TES3")),
            ("Better Bodies/textures/häst.dds", Some(&texture)),
            ("Better Bodies/textures/again.dds", Some(&texture)),
            ("Better Bodies/empty.txt", Some(b"")),
        ];
        let expected = vec![
            ("Better Bodies/".to_string(), vec![]),
            ("Better Bodies/empty.txt".to_string(), vec![]),
            (
                "Better Bodies/textures/again.dds".to_string(),
                texture.clone(),
            ),
            (
                "Better Bodies/textures/häst.dds".to_string(),
                texture.clone(),
            ),
            ("Better Bodies/thing.esp".to_string(), b"TES3".to_vec()),
        ];
        let all = 2 * texture.len() as u64 + 4;
        let scratch = Scratch::new();
        for (name, archive) in in_each_format(files, None) {
            let path = scratch.write(name, &archive);
            let last = Rc::new(RefCell::new((0, 0)));
            let heard = last.clone();
            let told = move |done, total| *heard.borrow_mut() = (done, total);
            let zip = scratch.repack_until(&path, CancellationToken::new(), told);
            assert_eq!(zip.unwrap(), expected, "{name}");
            assert_eq!(*last.borrow(), (all, all), "{name}");
        }
    }

    #[test]
    fn what_cannot_be_repacked_is_said_before_anything_is_unpacked() {
        let scratch = Scratch::new();
        let refused = |name: &str, archive: &[u8]| scratch.problem(name, archive).unwrap_err();
        for (name, archive) in in_each_format(&[("a.esp", Some(b"TES3"))], Some("secret")) {
            let why = refused(name, &archive);
            assert!(why.contains("password"), "{name}: {why}");
        }
        for outside in ["../a.esp", "Mod\\..\\..\\a.esp"] {
            let why = refused("outside.7z", &seven_zip(&[(outside, Some(b"TES3"))], None));
            assert!(why.contains("would not land"), "{outside}: {why}");
        }

        for (of, attributes) in [("Unix", 0o120_777 << 16 | 0x8000), ("Windows", 0x400)] {
            let mut link = ArchiveEntry::new_file("a.esp");
            link.has_windows_attributes = true;
            link.windows_attributes = attributes;
            let mut writer = ArchiveWriter::new(io::Cursor::new(Vec::new())).unwrap();
            let leads_to: &[u8] = b"/etc/passwd";
            writer.push_archive_entry(link, Some(leads_to)).unwrap();
            let why = refused("link.7z", &writer.finish().unwrap().into_inner());
            assert!(why.contains("holds a link, a.esp"), "{of}: {why}");
        }
        for version in [ArchiveVersion::Rar50, ArchiveVersion::Rar29] {
            let mut builder = Builder::new(version);
            let (name, to) = (b"a.esp".to_vec(), b"/etc/passwd".to_vec());
            builder
                .add_unix_symlink(name, to, false, None, None)
                .unwrap();
            let why = refused("link.rar", &builder.to_bytes().unwrap());
            assert!(why.contains("holds a link, a.esp"), "{version:?}: {why}");

            let mut builder = Builder::new(version).store(true).volume_size(Some(1000));
            let (name, content) = (b"a.nif".to_vec(), vec![7; 3000]);
            builder.add_bytes(name, content, None, None).unwrap();
            for part in builder.build_volumes(None).unwrap() {
                let why = refused("mod.part1.rar", &part);
                assert!(why.contains("one part of"), "{version:?}: {why}");
            }
        }
    }

    /// A `.7z` with other bytes in its list of files.
    fn with_list_changed(archive: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
        // The start says where the list is and how long, with a checksum of it and one of itself.
        let at = 32 + u64::from_le_bytes(archive[12..20].try_into().unwrap()) as usize;
        let (mut list, mut rest) = (Vec::new(), &archive[at..]);
        while let Some((first, others)) = rest.split_first() {
            if let Some(after) = rest.strip_prefix(old) {
                list.extend(new);
                rest = after;
            } else {
                list.push(*first);
                rest = others;
            }
        }
        assert_ne!(list, archive[at..]);
        let mut changed = archive[..at].to_vec();
        changed[20..28].copy_from_slice(&(list.len() as u64).to_le_bytes());
        changed[28..32].copy_from_slice(&crc32fast::hash(&list).to_le_bytes());
        let start = crc32fast::hash(&changed[12..32]).to_le_bytes();
        changed[8..12].copy_from_slice(&start);
        changed.extend(list);
        changed
    }

    /// The start of what the list says of LZMA2. The size of the dictionary comes next.
    const LZMA2: [u8; 3] = [0x21, 0x21, 1];

    /// A `.7z` with a small file, packed so many times over, each with a dictionary of that size
    /// in LZMA2's own notation.
    fn with_dictionaries(size: u8, times: usize) -> Vec<u8> {
        let mut writer = ArchiveWriter::new(io::Cursor::new(Vec::new())).unwrap();
        writer.set_content_methods(vec![EncoderMethod::LZMA2.into(); times]);
        let (entry, content) = (ArchiveEntry::new_file("a.esp"), &b"TES3"[..]);
        writer.push_archive_entry(entry, Some(content)).unwrap();
        let archive = writer.finish().unwrap().into_inner();
        let at = archive.windows(3).position(|bytes| bytes == LZMA2).unwrap();
        let [a, b, c] = LZMA2;
        with_list_changed(&archive, &archive[at..at + 4], &[a, b, c, size])
    }

    #[test]
    fn what_takes_too_much_memory_is_refused_before_it_is_unpacked() {
        const HALF: u8 = 34;
        const ONE: u8 = 36;
        const ONE_AND_A_HALF: u8 = 37;
        let scratch = Scratch::new();
        let refused = |name: &str, archive: &[u8]| {
            let why = scratch.problem(name, archive).unwrap_err();
            assert!(why.contains("too much memory"), "{name}: {why}");
        };
        refused("one.7z", &with_dictionaries(ONE_AND_A_HALF, 1));
        refused("three.7z", &with_dictionaries(HALF, 3));
        assert_eq!(scratch.problem("a.7z", &with_dictionaries(HALF, 2)), Ok(()));
        // Nor is there less room later on, where a file is said to be as large as that.
        let (small, large) = ([ONE, 0x0c, 4], [ONE, 0x0c, 0xf0, 0, 0, 0, 0x40]);
        let fits = with_list_changed(&with_dictionaries(ONE, 1), &small, &large);
        assert_eq!(scratch.problem("large.7z", &fits), Ok(()));
        let why = scratch.repack(&scratch.0.join("large.7z")).unwrap_err();
        assert!(why.contains("damaged"), "{why}");

        for (version, size, fits) in [
            (ArchiveVersion::Rar50, 1 << 30, true),
            (ArchiveVersion::Rar50, 2 << 30, false),
            (ArchiveVersion::Rar70, (1 << 30) + (1 << 25), false),
        ] {
            let mut builder = Builder::new(version).dictionary_size(Some(size));
            let (name, content) = (b"a.nif".to_vec(), vec![7; 1000]);
            builder.add_bytes(name, content, None, None).unwrap();
            let archive = builder.to_bytes().unwrap();
            if fits {
                assert_eq!(scratch.problem("a.rar", &archive), Ok(()));
            } else {
                refused("large.rar", &archive);
            }
        }
    }

    /// A header of RAR 5: a row of numbers, and the name if it is that of a file or folder.
    fn header_of_rar(numbers: &[u64], name: &str) -> Vec<u8> {
        let mut row = Vec::new();
        for number in numbers {
            let mut number = *number;
            while number > 0x7f {
                row.push(number as u8 | 0x80);
                number >>= 7;
            }
            row.push(number as u8);
        }
        row.extend(name.bytes());
        // The size of a header takes three bytes here, and is in the checksum.
        let size =
            [row.len() | 0x80, row.len() >> 7 | 0x80, row.len() >> 14].map(|part| part as u8);
        row.splice(0..0, size);
        [&crc32fast::hash(&row).to_le_bytes()[..], &row].concat()
    }

    /// A list of files takes many times its size in memory.
    #[test]
    fn a_list_of_files_without_an_end_is_not_read_to_the_end() {
        let scratch = Scratch::new();
        for (name, times) in [("a".to_string(), MOST_FILES), ("a".repeat(60_000), 1200)] {
            let folder = header_of_rar(&[2, 0, 1, 0, 0, 0, 0, name.len() as u64], &name);
            let begun = [&b"Rar!\x1a\x07\x01\x00"[..], &header_of_rar(&[1, 0, 0], "")].concat();
            let sound = [&begun[..], &folder, &header_of_rar(&[5, 0, 0], "")].concat();
            assert_eq!(scratch.problem("sound.rar", &sound), Ok(()));
            let endless = [begun, folder.repeat(times as usize)].concat();
            let why = scratch.problem("endless.rar", &endless).unwrap_err();
            assert!(why.contains("list of files is too long"), "{why}");
        }

        let mut writer = ArchiveWriter::new(io::Cursor::new(Vec::new())).unwrap();
        for _ in 0..=MOST_FILES {
            let entry = ArchiveEntry::new_file("a");
            writer.push_archive_entry(entry, None::<&[u8]>).unwrap();
        }
        let archive = writer.finish().unwrap().into_inner();
        let why = scratch.problem("endless.7z", &archive).unwrap_err();
        assert!(why.contains("list of files is too long"), "{why}");
    }

    /// Whoever made the archive wrote them.
    #[test]
    fn names_out_of_an_archive_cannot_rearrange_the_screen() {
        let scratch = Scratch::new();
        let odd = format!("\u{1b}[2J\u{202e}{}", "x".repeat(20_000));
        let outside = seven_zip(&[(&format!("../{odd}"), Some(b"TES3"))], None);
        let twice = seven_zip(&[(&odd, Some(b"TES3")), (&odd, Some(b"TES3"))], None);
        let mut link = Builder::new(ArchiveVersion::Rar50);
        let (name, to) = (odd.clone().into_bytes(), b"a.esp".to_vec());
        link.add_unix_symlink(name, to, false, None, None).unwrap();
        let harmless = |from: &str, why: String| {
            assert!(why.contains("[2Jxxx") && why.len() < 900, "{from}: {why}");
            assert!(!why.contains(['\u{1b}', '\u{202e}']), "{from}: {why:?}");
        };
        for (name, archive) in [
            ("outside.7z", outside),
            ("twice.7z", twice),
            ("link.rar", link.to_bytes().unwrap()),
        ] {
            let path = scratch.write(name, &archive);
            harmless(name, scratch.repack(&path).unwrap_err());
        }
        // A library may say which file it is.
        harmless("the library", cannot_be_unpacked(&odd));
    }

    #[test]
    fn what_is_no_file_of_the_mod_is_left_out_and_old_names_are_read() {
        let scratch = Scratch::new();
        let mut deleted = ArchiveEntry::new_file("gone.esp");
        deleted.is_anti_item = true;
        let mut writer = ArchiveWriter::new(io::Cursor::new(Vec::new())).unwrap();
        writer.push_archive_entry(deleted, None::<&[u8]>).unwrap();
        let (entry, content) = (ArchiveEntry::new_file("a.esp"), &b"TES3"[..]);
        writer.push_archive_entry(entry, Some(content)).unwrap();
        let path = scratch.write("patch.7z", &writer.finish().unwrap().into_inner());
        let held = scratch.repack(&path).unwrap();
        assert_eq!(held, [("a.esp".to_string(), b"TES3".to_vec())]);

        let mut old = Builder::new(ArchiveVersion::Rar29);
        let (name, content) = (b"h\x84st.esp".to_vec(), b"TES3".to_vec());
        old.add_bytes(name, content, None, None).unwrap();
        let path = scratch.write("old.rar", &old.to_bytes().unwrap());
        let held = scratch.repack(&path).unwrap();
        assert_eq!(held, [("häst.esp".to_string(), b"TES3".to_vec())]);
    }

    /// As a download that broke off.
    #[test]
    fn an_archive_that_ends_too_early_is_no_smaller_mod() {
        let scratch = Scratch::new();
        let files: Files = &[
            ("a.esp", Some(b"TES3 a")),
            ("b.esp", Some(b"TES3 b")),
            ("c.esp", Some(b"TES3 c")),
        ];
        for (name, archive) in in_each_format(files, None) {
            let unnoticed = (8..archive.len()).filter(|length| {
                scratch.problem(name, &archive[..*length]).is_ok()
                    && scratch
                        .repack(&scratch.0.join(name))
                        .is_ok_and(|held| held.len() < files.len())
            });
            // An old one that ends just between two of its parts looks whole. Those are the
            // start, a note of the library that made it, and the files.
            let expected = if name == "old.rar" {
                1 + files.len()
            } else {
                0
            };
            assert_eq!(unnoticed.count(), expected, "{name}");
        }
    }

    #[test]
    fn a_damaged_archive_makes_no_zip() {
        let noise: Vec<u8> = (0..10_000u32)
            .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
            .collect();
        let scratch = Scratch::new();
        for (name, archive) in in_each_format(&[("a.nif", Some(&noise))], None) {
            let mut one_byte_off = archive.clone();
            one_byte_off[archive.len() / 2] ^= 0x55;
            for damaged in [&one_byte_off[..], &archive[..archive.len() / 2]] {
                let path = scratch.write(name, damaged);
                let why = scratch.repack(&path).unwrap_err();
                assert!(why.contains("damaged"), "{name}: {why}");
            }
        }
    }

    #[test]
    fn a_name_that_is_there_twice_is_refused() {
        let scratch = Scratch::new();
        let twice: Files = &[("a/b.esp", Some(b"one")), ("a\\b.esp", Some(b"two"))];
        let path = scratch.write("twice.7z", &seven_zip(twice, None));
        let why = scratch.repack(&path).unwrap_err();
        assert!(why.contains("a/b.esp twice"), "{why}");
    }

    #[test]
    fn repacking_ends_when_it_is_cancelled() {
        let large = vec![7; 100_000];
        let files: Files = &[("a.nif", Some(&large)), ("b.nif", Some(&large))];
        let scratch = Scratch::new();
        for (name, archive) in in_each_format(files, None) {
            let path = scratch.write(name, &archive);
            let (stop, done) = (CancellationToken::new(), Rc::new(RefCell::new(0)));
            let (stopped, last) = (stop.clone(), done.clone());
            let made = scratch.repack_until(&path, stop, move |done, _| {
                stopped.cancel();
                *last.borrow_mut() = done;
            });
            assert!(made.unwrap_err().contains("cancelled"), "{name}");
            assert!(*done.borrow() <= large.len() as u64, "{name}");
        }
        // Not only in the middle of a file.
        let empty: Files = &[("a", None), ("a/b.txt", Some(b""))];
        for (name, archive) in in_each_format(empty, None) {
            let path = scratch.write(name, &archive);
            let stop = CancellationToken::new();
            stop.cancel();
            let made = scratch.repack_until(&path, stop, |_, _| ());
            assert!(made.unwrap_err().contains("cancelled"), "{name}");
        }
    }

    #[test]
    fn a_panic_is_put_in_words() {
        let why = or_in_words::<()>(|| panic!("nobody has thought of this")).unwrap_err();
        assert!(why.contains("cannot be unpacked here"), "{why}");
    }

    /// A small archive can unpack to more than any disk has.
    #[test]
    fn the_zip_does_not_grow_past_what_a_host_takes() {
        let scratch = Scratch::new();
        let mut file = AtMost {
            file: File::create(scratch.0.join("zip")).unwrap(),
            at: 0,
            most: 10,
        };
        file.write_all(&[0; 8]).unwrap();
        // The size of a file is written into the zip after the file.
        file.seek(SeekFrom::Start(2)).unwrap();
        file.write_all(&[0; 8]).unwrap();
        let error = file.write_all(&[0; 1]).unwrap_err();
        assert!(why_not_written(&error).contains("4 GiB"), "{error}");
        assert_eq!(file.file.metadata().unwrap().len(), 10);
    }
}
