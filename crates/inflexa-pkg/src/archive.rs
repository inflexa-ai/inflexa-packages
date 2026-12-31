use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use rattler_conda_types::package::CondaArchiveType;
use rattler_digest::{HashingReader, Md5, Md5Hash, Sha256, Sha256Hash};
use rattler_package_streaming::ExtractResult;
use rattler_package_streaming::read::{
    extract_conda_via_streaming, extract_tar_bz2, stream_tar_bz2,
};
use uv_extract::dirhash::HashedFile;
use uv_pypi_types::Metadata23;
use zip::ZipArchive;
use zip::read::{ZipFile, read_zipfile_from_stream};

use crate::bounded::{
    Bounded, MAX_UNPACKED_BYTES, PastLimit, TarRefusal, directories_in, refuse_records,
    unpacks_past,
};
use crate::error::format_error_chain;
use crate::licenses::{LicenseFile, MAX_LICENSE_BYTES, has_license_name, is_list_of_authors};

/// What an entry, and each directory of its path, costs on disk without its content, so that empty
/// files obey the limit too.
const ENTRY_BYTES: usize = 4096;

/// The limit on a tar record that `tar` holds in memory. A path has at most 4096 bytes.
const MAX_RECORD_BYTES: usize = 1 << 20;

/// An archive that is open one time. The digests, the size check, and the unpack read the same
/// file, so a file that takes its path between these steps has no effect.
pub(crate) struct OpenArchive {
    file: File,
    path: PathBuf,
    pub(crate) sha256: Sha256Hash,
    pub(crate) md5: Md5Hash,
}

impl OpenArchive {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut reader = HashingReader::<_, Md5>::new(HashingReader::<_, Sha256>::new(&mut file));
        io::copy(&mut reader, &mut io::sink())?;
        let (reader, md5) = reader.finalize();
        let (_, sha256) = reader.finalize();
        file.rewind()?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            sha256,
            md5,
        })
    }

    pub(crate) fn into_file(self) -> File {
        self.file
    }

    pub(crate) fn unpack_wheel(mut self, dest: &Path) -> Result<Vec<HashedFile>, String> {
        check_wheel_size(&mut self.file, MAX_UNPACKED_BYTES)?;
        self.file.rewind().map_err(|err| err.to_string())?;
        let file = fs_err::File::from_parts(self.file, self.path);
        uv_extract::unzip_and_hash(file, dest)
            .map(|(files, _)| files)
            .map_err(|err| format_error_chain(&err))
    }

    fn conda_format(&self) -> Result<CondaArchiveType, String> {
        CondaArchiveType::try_from(self.path.as_path())
            .ok_or_else(|| "its name does not end with .conda or .tar.bz2".to_string())
    }

    /// The content of the file `name` in the `info-` part of a `.conda` archive, or in a
    /// `.tar.bz2` archive.
    pub(crate) fn info_file(
        &mut self,
        name: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>, String> {
        self.read_info_part(|part| check_tar_size(part, 0, MAX_UNPACKED_BYTES))?;
        self.read_info_part(|part| find_in_tar(tar::Archive::new(part), name, max_bytes))
            .map(Option::flatten)
    }

    /// Find the part in the stream of the archive, as the extraction does. The central directory
    /// can name bytes that the extraction does not read.
    fn read_info_part<T>(
        &mut self,
        read: impl FnOnce(&mut dyn Read) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        self.file.rewind().map_err(|err| err.to_string())?;
        let format = self.conda_format()?;
        let mut reader = BufReader::new(&self.file);
        if format == CondaArchiveType::TarBz2 {
            return read(&mut stream_tar_bz2(reader).into_inner()).map(Some);
        }
        while let Some(entry) =
            read_zipfile_from_stream(&mut reader).map_err(|err| format_error_chain(&err))?
        {
            if tar_part(&entry)?.is_some_and(|name| name.starts_with("info-")) {
                let mut part = zstd::Decoder::new(entry).map_err(|err| format_error_chain(&err))?;
                return read(&mut part).map(Some);
            }
        }
        Ok(None)
    }

    pub(crate) fn check_conda(&mut self) -> Result<(), String> {
        self.file.rewind().map_err(|err| err.to_string())?;
        let format = self.conda_format()?;
        check_conda_size(&mut self.file, format, MAX_UNPACKED_BYTES).map(|_| ())
    }

    /// The files below `info/licenses/`, which can be in each part of a `.conda` archive, and the ones with
    /// the name of a license file in `info/`, which old archives have. `None` when they have more than
    /// `MAX_LICENSE_BYTES`.
    pub(crate) fn conda_licenses(&mut self) -> Result<Option<Vec<LicenseFile>>, String> {
        let mut files = LicenseFiles::default();
        self.read_parts(|part| files.read_tar(part))?;
        Ok(files.within_limit())
    }

    /// The content of each file of a conda archive whose path `is_wanted` permits, in each part. More
    /// than `max_bytes` of these paths and contents, with `ENTRY_BYTES` for each file, is an error.
    pub(crate) fn conda_files(
        &mut self,
        is_wanted: impl Fn(&Path) -> bool,
        max_bytes: usize,
    ) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
        let mut files = Vec::new();
        let mut left = max_bytes;
        self.read_parts(|part| {
            let mut archive = tar::Archive::new(part);
            for entry in archive.entries().map_err(|err| err.to_string())? {
                let entry = entry.map_err(|err| err.to_string())?;
                let path = entry.path().map_err(|err| err.to_string())?.into_owned();
                let path = path.strip_prefix(".").unwrap_or(&path);
                if !entry.header().entry_type().is_file() || !is_wanted(path) {
                    continue;
                }
                let of_path = path.as_os_str().len() + ENTRY_BYTES;
                left = left
                    .checked_sub(of_path)
                    .ok_or_else(|| unpacks_past(max_bytes))?;
                let mut content = Vec::new();
                Bounded::new(entry, left)
                    .read_to_end(&mut content)
                    .map_err(|err| read_error(&err, max_bytes))?;
                left -= content.len();
                files.push((path.to_path_buf(), content));
            }
            Ok(())
        })?;
        Ok(files)
    }

    /// Read each tar of a conda archive, after the check of its size.
    fn read_parts(
        &mut self,
        mut read: impl FnMut(&mut dyn Read) -> Result<(), String>,
    ) -> Result<(), String> {
        self.check_conda()?;
        self.file.rewind().map_err(|err| err.to_string())?;
        let format = self.conda_format()?;
        let mut reader = BufReader::new(&self.file);
        if format == CondaArchiveType::TarBz2 {
            return read(&mut stream_tar_bz2(reader).into_inner());
        }
        while let Some(entry) =
            read_zipfile_from_stream(&mut reader).map_err(|err| format_error_chain(&err))?
        {
            if tar_part(&entry)?.is_some() {
                read(&mut zstd::Decoder::new(entry).map_err(|err| format_error_chain(&err))?)?;
            }
        }
        Ok(())
    }

    /// The metadata of a wheel, and its license files as in `conda_licenses`: each file of
    /// `*.dist-info/licenses/` but a list of authors, and the ones of `*.dist-info/` that `License-File` or
    /// their name gives.
    pub(crate) fn wheel_licenses(
        &mut self,
    ) -> Result<(Metadata23, Option<Vec<LicenseFile>>), String> {
        check_wheel_size(&mut self.file, MAX_UNPACKED_BYTES)?;
        self.file.rewind().map_err(|err| err.to_string())?;
        let mut archive =
            ZipArchive::new(BufReader::new(&self.file)).map_err(|err| format_error_chain(&err))?;
        let mut metadata = None;
        let mut others = Vec::new();
        for idx in 0..archive.len() {
            let entry = archive
                .by_index(idx)
                .map_err(|err| format_error_chain(&err))?;
            let name = entry.name().map_err(|err| format_error_chain(&err))?;
            let Some((folder, path)) = name.split_once('/') else {
                continue;
            };
            if !folder.ends_with(".dist-info") || entry.is_dir() {
                continue;
            }
            if path != "METADATA" {
                others.push((idx, path.to_string()));
                continue;
            }
            let mut content = Vec::new();
            Bounded::new(entry, MAX_LICENSE_BYTES)
                .read_to_end(&mut content)
                .map_err(|err| read_error(&err, MAX_LICENSE_BYTES))?;
            metadata = Some(Metadata23::parse(&content).map_err(|err| err.to_string())?);
        }
        let metadata = metadata.ok_or("it has no `METADATA`")?;
        let mut files = LicenseFiles::default();
        // Before the version 2.4 of the metadata, `License-File` is a path in the source, and only its last
        // part is in the wheel.
        let named: HashSet<&str> = metadata
            .license_files
            .iter()
            .map(|of| last_part(of))
            .collect();
        for (idx, path) in others {
            let of_folder = path.strip_prefix("licenses/");
            let is_license =
                of_folder.is_some() || has_license_name(&path) || named.contains(last_part(&path));
            if is_license && !is_list_of_authors(&path) {
                let entry = archive.by_index(idx);
                let entry = entry.map_err(|err| format_error_chain(&err))?;
                files.add(of_folder.unwrap_or(&path), entry)?;
            }
        }
        Ok((metadata, files.within_limit()))
    }

    pub(crate) fn unpack_conda(mut self, dest: &Path) -> Result<(), String> {
        let format = self.conda_format()?;
        self.check_conda()?;
        self.file.rewind().map_err(|err| err.to_string())?;
        let ExtractResult { sha256, .. } = match format {
            CondaArchiveType::Conda => extract_conda_via_streaming(self.file, dest),
            CondaArchiveType::TarBz2 => extract_tar_bz2(self.file, dest),
        }
        .map_err(|err| format_error_chain(&err))?;
        if sha256 != self.sha256 {
            return Err("it changed during the extraction".to_string());
        }
        Ok(())
    }
}

fn last_part(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[derive(Default)]
struct LicenseFiles {
    files: Vec<LicenseFile>,
    bytes: usize,
}

impl LicenseFiles {
    /// Nothing is in memory past the limit.
    fn add(&mut self, name: &str, content: impl Read) -> Result<(), String> {
        if self.bytes > MAX_LICENSE_BYTES {
            return Ok(());
        }
        self.bytes += name.len();
        let mut bytes = Vec::new();
        let left = MAX_LICENSE_BYTES.saturating_sub(self.bytes);
        let limit = u64::try_from(left).unwrap_or(u64::MAX).saturating_add(1);
        content
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|err| err.to_string())?;
        self.bytes += bytes.len();
        self.files.push(LicenseFile {
            name: name.to_string(),
            text: String::from_utf8_lossy(&bytes).into_owned(),
        });
        Ok(())
    }

    fn read_tar(&mut self, part: impl Read) -> Result<(), String> {
        for entry in tar::Archive::new(part)
            .entries()
            .map_err(|err| err.to_string())?
        {
            let entry = entry.map_err(|err| err.to_string())?;
            let path = entry.path().map_err(|err| err.to_string())?.into_owned();
            let path = path.strip_prefix(".").unwrap_or(&path);
            let Ok(path) = path.strip_prefix("info") else {
                continue;
            };
            let is_of_info =
                || path.components().count() == 1 && has_license_name(&path.to_string_lossy());
            let name = match path.strip_prefix("licenses") {
                Ok(name) => name,
                Err(_) if is_of_info() => path,
                Err(_) => continue,
            };
            let name = name.to_string_lossy();
            let kind = entry.header().entry_type();
            if kind.is_file() {
                self.add(&name, entry)?;
            } else if !kind.is_dir() {
                // The check knows no such text, thus a person looks at it.
                let target = entry.link_name().map_err(|err| err.to_string())?;
                let target = target.unwrap_or_default().display().to_string();
                self.add(&name, format!("A link to `{target}`.\n").as_bytes())?;
            }
        }
        Ok(())
    }

    fn within_limit(self) -> Option<Vec<LicenseFile>> {
        (self.bytes <= MAX_LICENSE_BYTES).then_some(self.files)
    }
}

/// The name of a zip entry that the extraction of a `.conda` archive unpacks.
fn tar_part(entry: &ZipFile<'_, impl Read>) -> Result<Option<String>, String> {
    let path = entry
        .mangled_name()
        .map_err(|err| format_error_chain(&err))?;
    Ok(path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tar.zst")))
}

fn find_in_tar(
    mut archive: tar::Archive<impl Read>,
    name: &str,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, String> {
    for entry in archive.entries().map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        if entry.path().map_err(|err| err.to_string())? == Path::new(name) {
            let mut content = Vec::new();
            Bounded::new(entry, max_bytes)
                .read_to_end(&mut content)
                .map_err(|err| err.to_string())?;
            return Ok(Some(content));
        }
    }
    Ok(None)
}

fn read_error(err: &io::Error, limit: usize) -> String {
    match PastLimit::of(err) {
        Some(_) => unpacks_past(limit),
        None => err.to_string(),
    }
}

/// Read `reader` to its end and return the number of its bytes.
fn drain(reader: impl Read, used: usize, limit: usize) -> io::Result<usize> {
    let mut reader = Bounded::new(reader, limit.saturating_sub(used));
    io::copy(&mut reader, &mut io::sink())?;
    Ok(reader.used())
}

fn within(used: usize, limit: usize) -> Result<usize, String> {
    if used > limit {
        return Err(unpacks_past(limit));
    }
    Ok(used)
}

// uv compares the size of an entry with its declared size after it wrote the entry. Thus each entry
// is read one time here: `zip` stops at the first byte past the declared size.
fn check_wheel_size(file: &mut File, limit: usize) -> Result<usize, String> {
    let mut archive =
        ZipArchive::new(BufReader::new(file)).map_err(|err| format_error_chain(&err))?;
    let mut used = 0usize;
    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|err| format_error_chain(&err))?;
        let paths = 1 + directories_in(entry.name_raw());
        used = within(
            used.saturating_add(paths.saturating_mul(ENTRY_BYTES)),
            limit,
        )?;
        used += drain(entry, used, limit).map_err(|err| match PastLimit::of(&err) {
            Some(_) => unpacks_past(limit),
            None => format!("cannot read entry #{idx}: {err}"),
        })?;
    }
    Ok(used)
}

fn check_conda_size(
    file: &mut File,
    format: CondaArchiveType,
    limit: usize,
) -> Result<usize, String> {
    let mut reader = BufReader::new(file);
    match format {
        CondaArchiveType::TarBz2 => check_tar_size(stream_tar_bz2(reader).into_inner(), 0, limit),
        // The extraction reads each entry of the stream, also one that the central directory does
        // not name.
        CondaArchiveType::Conda => {
            let mut used = 0;
            while let Some(entry) =
                read_zipfile_from_stream(&mut reader).map_err(|err| format_error_chain(&err))?
            {
                used = if tar_part(&entry)?.is_some() {
                    let decoder =
                        zstd::Decoder::new(entry).map_err(|err| format_error_chain(&err))?;
                    check_tar_size(decoder, used, limit)?
                } else {
                    used + drain(entry, used, limit).map_err(|err| read_error(&err, limit))?
                };
            }
            Ok(used)
        }
    }
}

/// The size of a tar stream is each byte that `decoder` gives, also after the end marker, where the
/// extraction reads on.
fn check_tar_size(decoder: impl Read, used: usize, limit: usize) -> Result<usize, String> {
    let mut reader = Bounded::new(decoder, limit.saturating_sub(used));
    let paths =
        refuse_records(&mut tar::Archive::new(&mut reader), MAX_RECORD_BYTES).map_err(|err| {
            match err {
                TarRefusal::Io(err) => read_error(&err, limit),
                TarRefusal::Entry { .. } | TarRefusal::Record { .. } => err.to_string(),
            }
        })?;
    io::copy(&mut reader, &mut io::sink()).map_err(|err| read_error(&err, limit))?;
    within(
        used.saturating_add(reader.used())
            .saturating_add(paths.saturating_mul(ENTRY_BYTES)),
        limit,
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::io::Write;

    use rattler_conda_types::compression_level::CompressionLevel;
    use rattler_package_streaming::write::{write_conda_package, write_tar_bz2_package};
    use zip::write::SimpleFileOptions;

    use super::*;

    fn wheel(path: &Path, payload: &[u8]) {
        let mut zip = zip::ZipWriter::new(File::create(path).expect("create wheel"));
        zip.start_file("demo.py", SimpleFileOptions::default())
            .expect("start entry");
        zip.write_all(payload).expect("write entry");
        zip.finish().expect("finish wheel");
    }

    #[test]
    fn a_file_that_takes_the_path_of_an_open_archive_is_not_unpacked() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo.whl");
        wheel(&path, b"checked");
        let archive = OpenArchive::open(&path).expect("open");

        let other = tmp.path().join("other.whl");
        wheel(&other, b"planted");
        fs::rename(&other, &path).expect("replace the wheel");

        let dest = tmp.path().join("out");
        archive.unpack_wheel(&dest).expect("unpack");
        assert_eq!(fs::read(dest.join("demo.py")).expect("read"), b"checked");
    }

    pub(crate) fn tar_header(kind: tar::EntryType, name: &str, size: u64) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_path(name).expect("header path");
        header.set_size(size);
        header.set_mode(0o644);
        header.set_cksum();
        header
    }

    pub(crate) fn tar_with(append: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        append(&mut builder);
        builder.into_inner().expect("finish tar")
    }

    pub(crate) fn conda(path: &Path, info_tar: &[u8]) {
        conda_parts(path, &[("info", info_tar)]);
    }

    fn conda_parts(path: &Path, parts: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).expect("create .conda"));
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (part, tar) in parts {
            zip.start_file(format!("{part}-demo-1-0.tar.zst"), stored)
                .expect("start entry");
            zip.write_all(&zstd::encode_all(*tar, 1).expect("compress"))
                .expect("write entry");
        }
        zip.finish().expect("finish .conda");
    }

    fn licenses(files: &[(&str, &str)]) -> Vec<LicenseFile> {
        let files = files.iter().map(|(name, text)| LicenseFile {
            name: name.to_string(),
            text: text.to_string(),
        });
        files.collect()
    }

    #[test]
    fn the_license_files_of_a_conda_archive_are_in_each_part() {
        let part = |files: &[(&str, &str)]| {
            tar_with(|tar| {
                for (path, text) in files {
                    let header = tar_header(tar::EntryType::Regular, path, text.len() as u64);
                    tar.append(&header, text.as_bytes()).expect("append");
                }
            })
        };
        let of = |path: &Path| OpenArchive::open(path).expect("open").conda_licenses();
        let info = part(&[
            ("info/index.json", "{}"),
            ("info/licenses/LICENSE", "in info"),
        ]);
        let pkg = part(&[
            ("./info/licenses/part/COPYING", "in pkg"),
            ("lib/info/licenses/LICENSE", "of the content"),
        ]);
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo-1-0.conda");
        conda_parts(&path, &[("info", &info), ("pkg", &pkg)]);
        let both = licenses(&[("LICENSE", "in info"), ("part/COPYING", "in pkg")]);
        assert_eq!(of(&path), Ok(Some(both)));

        let folder = tmp.path().join("demo");
        fs::create_dir_all(folder.join("info/licenses")).expect("folder");
        let file = folder.join("info/licenses/LICENSE");
        fs::write(&file, "in bz2").expect("write");
        let path = tmp.path().join("demo-1-0.tar.bz2");
        write_tar_bz2_package(
            File::create(&path).expect("create .tar.bz2"),
            &folder,
            &[file],
            CompressionLevel::Default,
            None,
            None,
        )
        .expect("write .tar.bz2");
        assert_eq!(of(&path), Ok(Some(licenses(&[("LICENSE", "in bz2")]))));

        // The limit is for the two parts together, with the names `A` and `B`.
        let half = "a".repeat(MAX_LICENSE_BYTES / 2 - 1);
        for (more, has_files) in [("", true), ("b", false)] {
            let first = part(&[("info/licenses/A", &half)]);
            let second = part(&[("info/licenses/B", &format!("{half}{more}"))]);
            let path = tmp.path().join("large-1-0.conda");
            conda_parts(&path, &[("info", &first), ("pkg", &second)]);
            assert_eq!(of(&path).expect("files").is_some(), has_files);
        }
    }

    #[test]
    fn the_names_of_license_files_have_the_limit_too() {
        let mut files = LicenseFiles::default();
        for _ in 0..8 {
            let name = "a".repeat(MAX_LICENSE_BYTES / 2);
            files.add(&name, io::empty()).expect("a file");
        }
        assert_eq!(files.files.len(), 3);
        assert_eq!(files.within_limit(), None);
    }

    #[test]
    fn the_paths_of_the_files_of_a_conda_archive_have_the_limit_too() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo-1-0.conda");
        let archive = tar_with(|tar| {
            for name in ["info/one", "info/two"] {
                let header = tar_header(tar::EntryType::Regular, name, 2);
                tar.append(&header, &b"ab"[..]).expect("append");
            }
        });
        conda(&path, &archive);
        let files = |max_bytes| {
            let mut open = OpenArchive::open(&path).expect("open");
            open.conda_files(|_| true, max_bytes)
        };
        let of_two = 2 * ENTRY_BYTES + 20;
        assert_eq!(files(of_two).expect("files").len(), 2);
        // The second path, and then its content.
        for max_bytes in [of_two - 3, of_two - 1] {
            assert_eq!(files(max_bytes), Err(unpacks_past(max_bytes)));
        }
    }

    #[test]
    fn an_old_archive_and_a_link_give_a_license_file() {
        let archive = tar_with(|tar| {
            for (path, text) in [("info/LICENSE.txt", "old"), ("info/index.json", "{}")] {
                let header = tar_header(tar::EntryType::Regular, path, text.len() as u64);
                tar.append(&header, text.as_bytes()).expect("append");
            }
            let folder = tar_header(tar::EntryType::Directory, "info/licenses/", 0);
            tar.append(&folder, io::empty()).expect("append");
            let mut link = tar_header(tar::EntryType::Symlink, "info/licenses/COPYING", 0);
            link.set_link_name("../../share/COPYING").expect("a target");
            link.set_cksum();
            tar.append(&link, io::empty()).expect("append");
        });
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo-1-0.conda");
        conda_parts(&path, &[("info", &archive)]);
        let files = OpenArchive::open(&path).expect("open").conda_licenses();
        let expected = licenses(&[
            ("LICENSE.txt", "old"),
            ("COPYING", "A link to `../../share/COPYING`.\n"),
        ]);
        assert_eq!(files, Ok(Some(expected)));
    }

    #[test]
    fn the_license_files_of_a_wheel_are_in_its_metadata_folder() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo.whl");
        let mut zip = zip::ZipWriter::new(File::create(&path).expect("create wheel"));
        for (name, text) in [
            ("demo/LICENSE", "of a module"),
            ("demo-1.dist-info/licenses/LICENSE.txt", "terms"),
            ("demo-1.dist-info/NOTICE", "notice"),
            // A name of the folder `licenses/` says nothing, but for a list of authors.
            ("demo-1.dist-info/licenses/deep/VENDOR_TERMS.md", "eula"),
            ("demo-1.dist-info/licenses/AUTHORS.md", "Ann"),
            ("demo-1.dist-info/TERMS", "named"),
            ("demo-1.dist-info/AUTHORS", "Ann"),
            ("demo-1.dist-info/BUSL-1.1.txt", "of a folder"),
            ("demo-1.dist-info/license_files/EXTRA", "of Windows"),
            ("demo-1.dist-info/entry_points.txt", "[console_scripts]"),
            (
                "demo-1.dist-info/METADATA",
                "Metadata-Version: 2.1\nName: demo\nVersion: 1\nLicense: ours\nLicense-File: TERMS\nLicense-File: AUTHORS\nLicense-File: LICENSES/BUSL-1.1.txt\nLicense-File: legal\\EXTRA\n",
            ),
            ("demo-1.dist-info/RECORD", "record"),
        ] {
            zip.start_file(name, SimpleFileOptions::default())
                .expect("start entry");
            zip.write_all(text.as_bytes()).expect("write entry");
        }
        zip.finish().expect("finish wheel");
        let (metadata, files) = OpenArchive::open(&path)
            .expect("open")
            .wheel_licenses()
            .expect("read");
        assert_eq!(metadata.license.as_deref(), Some("ours"));
        let expected = licenses(&[
            ("LICENSE.txt", "terms"),
            ("NOTICE", "notice"),
            ("deep/VENDOR_TERMS.md", "eula"),
            ("TERMS", "named"),
            ("BUSL-1.1.txt", "of a folder"),
            ("license_files/EXTRA", "of Windows"),
        ]);
        assert_eq!(files, Some(expected));

        wheel(&path, b"no metadata");
        let of = OpenArchive::open(&path).expect("open").wheel_licenses();
        assert_eq!(of.err().as_deref(), Some("it has no `METADATA`"));
    }

    /// `(name, tar stream, expected error)`, with a limit of 1 MiB.
    #[test]
    fn a_tar_stream_costs_what_the_decoder_and_the_disk_give() {
        const LIMIT: usize = 1 << 20;
        let empty_files = |count: usize| {
            tar_with(|tar| {
                for idx in 0..count {
                    let header = tar_header(tar::EntryType::Regular, &format!("f{idx}"), 0);
                    tar.append(&header, io::empty()).expect("append");
                }
            })
        };
        let long_name = tar_with(|tar| {
            let size = MAX_RECORD_BYTES + 1;
            let header = tar_header(tar::EntryType::GNULongName, "long", size as u64);
            tar.append(&header, io::repeat(b'n').take(size as u64))
                .expect("append record");
            tar.append(&tar_header(tar::EntryType::Regular, "f", 0), io::empty())
                .expect("append");
        });
        let mut tail = empty_files(1);
        tail.resize(tail.len() + LIMIT, 0);
        let hidden = tar_with(|tar| {
            let pax = b"10 size=0\n";
            let header = tar_header(tar::EntryType::XHeader, "pax", pax.len() as u64);
            tar.append(&header, &pax[..]).expect("append pax");
            tar.append(&tar_header(tar::EntryType::Regular, "f", 4), &b"data"[..])
                .expect("append");
        });
        let sparse = tar_with(|tar| {
            tar.append(
                &tar_header(tar::EntryType::GNUSparse, "hole", 0),
                io::empty(),
            )
            .expect("append sparse");
        });

        // 50 directories and files cost 200 KiB.
        let deep = format!("{}f", "d/".repeat(49));
        let deep_paths = tar_with(|tar| {
            for _ in 0..6 {
                tar.append(&tar_header(tar::EntryType::Regular, &deep, 0), io::empty())
                    .expect("append");
            }
        });
        let deeper = format!("{}f", "d/".repeat(300));
        let deep_long_name = tar_with(|tar| {
            let size = deeper.len() as u64;
            let header = tar_header(tar::EntryType::GNULongName, "long", size);
            tar.append(&header, deeper.as_bytes())
                .expect("append record");
            tar.append(&tar_header(tar::EntryType::Regular, "f", 0), io::empty())
                .expect("append");
        });
        let deep_pax = tar_with(|tar| {
            let pax = format!("{} path={deeper}\n", deeper.len() + 10);
            let header = tar_header(tar::EntryType::XHeader, "pax", pax.len() as u64);
            tar.append(&header, pax.as_bytes()).expect("append pax");
            tar.append(&tar_header(tar::EntryType::Regular, "f", 0), io::empty())
                .expect("append");
        });

        let past_limit = "it unpacks to more than 1048576 bytes";
        let rows = [
            ("directories of a path", deep_paths, Err(past_limit)),
            (
                "directories of a long name",
                deep_long_name,
                Err(past_limit),
            ),
            ("directories of a PAX path", deep_pax, Err(past_limit)),
            ("few empty files", empty_files(200), Ok(())),
            ("many empty files", empty_files(300), Err(past_limit)),
            ("data after the end marker", tail, Err(past_limit)),
            (
                "a long name",
                long_name,
                Err("a tar record has more than 1048576 bytes"),
            ),
            (
                "a PAX size",
                hidden,
                Err("pax: a PAX record with a size key"),
            ),
            ("a sparse file", sparse, Err("hole: a sparse entry")),
        ];
        let tmp = tempfile::tempdir().expect("temp dir");
        for (name, stream, expected) in rows {
            let path = tmp.path().join("demo-1-0.conda");
            conda(&path, &stream);
            let checked = check_conda_size(
                &mut File::open(&path).expect("open"),
                CondaArchiveType::Conda,
                LIMIT,
            );
            assert_eq!(
                checked.map(|_| ()),
                expected.map_err(str::to_string),
                "{name}"
            );
        }
    }

    #[test]
    fn the_directories_of_a_wheel_have_the_limit() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo.whl");
        let mut zip = zip::ZipWriter::new(File::create(&path).expect("create wheel"));
        zip.start_file(format!("{}f", "d/".repeat(9)), SimpleFileOptions::default())
            .expect("start entry");
        zip.finish().expect("finish wheel");
        let check = |limit| check_wheel_size(&mut File::open(&path).expect("open"), limit);
        assert_eq!(check(10 * ENTRY_BYTES), Ok(10 * ENTRY_BYTES));
        assert!(check(10 * ENTRY_BYTES - 1).is_err());
    }

    #[test]
    fn an_entry_of_the_zip_that_is_not_a_tar_has_the_limit() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo-1-0.conda");
        wheel(&path, &[0u8; 5000]);
        let check = |limit| {
            check_conda_size(
                &mut File::open(&path).expect("open"),
                CondaArchiveType::Conda,
                limit,
            )
        };
        assert_eq!(check(5000), Ok(5000));
        assert_eq!(
            check(4999),
            Err("it unpacks to more than 4999 bytes".to_string())
        );
    }

    #[test]
    fn each_archive_format_has_the_limit() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let root = tmp.path().join("root");
        fs::create_dir(&root).expect("create root");
        let payload = root.join("payload");
        fs::write(&payload, [7u8; 100]).expect("write payload");

        let whl = tmp.path().join("demo.whl");
        wheel(&whl, &[7u8; 100]);
        let conda = tmp.path().join("demo-1-0.conda");
        write_conda_package(
            File::create(&conda).expect("create .conda"),
            &root,
            std::slice::from_ref(&payload),
            CompressionLevel::Default,
            None,
            "demo-1-0",
            None,
            None,
        )
        .expect("write .conda");
        let tar_bz2 = tmp.path().join("demo-1-0.tar.bz2");
        write_tar_bz2_package(
            File::create(&tar_bz2).expect("create .tar.bz2"),
            &root,
            std::slice::from_ref(&payload),
            CompressionLevel::Default,
            None,
            None,
        )
        .expect("write .tar.bz2");

        let open = |path: &Path| File::open(path).expect("open");
        let wheel_check = |limit| check_wheel_size(&mut open(&whl), limit);
        let conda_check =
            |limit| check_conda_size(&mut open(&conda), CondaArchiveType::Conda, limit);
        let bz2_check =
            |limit| check_conda_size(&mut open(&tar_bz2), CondaArchiveType::TarBz2, limit);
        type Check<'a> = &'a dyn Fn(usize) -> Result<usize, String>;
        let checks: [(&str, Check<'_>); 3] = [
            ("wheel", &wheel_check),
            (".conda", &conda_check),
            (".tar.bz2", &bz2_check),
        ];
        for (format, check) in checks {
            let used = check(MAX_UNPACKED_BYTES).expect(format);
            assert!(used >= 100 + ENTRY_BYTES, "{format}: {used}");
            assert_eq!(check(used), Ok(used), "{format}");
            assert_eq!(
                check(used - 1),
                Err(format!("it unpacks to more than {} bytes", used - 1)),
                "{format}"
            );
        }
    }

    /// The extraction reads the stream. The central directory at the end of the file can name
    /// another `info-` entry, which no check reads.
    #[test]
    fn an_info_file_comes_from_the_stream_of_the_extraction() {
        let index = |content: &'static [u8]| {
            tar_with(|tar| {
                let header = tar_header(
                    tar::EntryType::Regular,
                    "info/index.json",
                    content.len() as u64,
                );
                tar.append(&header, content).expect("append");
            })
        };
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo-1-0.conda");
        let hidden = tmp.path().join("hidden.conda");
        conda(&path, &index(b"stream"));
        conda(&hidden, &index(b"hidden"));
        let mut both = fs::read(&path).expect("read");
        both.extend(fs::read(&hidden).expect("read"));
        fs::write(&path, both).expect("write");

        let mut archive = OpenArchive::open(&path).expect("open");
        assert_eq!(
            archive.info_file("info/index.json", 6),
            Ok(Some(b"stream".to_vec()))
        );
    }

    #[test]
    fn an_info_file_behind_a_long_record_is_refused() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo-1-0.conda");
        let size = MAX_RECORD_BYTES as u64 + 1;
        conda(
            &path,
            &tar_with(|tar| {
                let header = tar_header(tar::EntryType::GNULongName, "long", size);
                tar.append(&header, io::repeat(b'n').take(size))
                    .expect("append record");
                tar.append(&tar_header(tar::EntryType::Regular, "f", 0), io::empty())
                    .expect("append");
                tar.append(
                    &tar_header(tar::EntryType::Regular, "info/index.json", 2),
                    &b"{}"[..],
                )
                .expect("append");
            }),
        );
        let mut archive = OpenArchive::open(&path).expect("open");
        assert_eq!(
            archive.info_file("info/index.json", 2),
            Err("a tar record has more than 1048576 bytes".to_string())
        );
    }

    #[test]
    fn an_info_file_over_its_limit_is_refused() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let path = tmp.path().join("demo-1-0.conda");
        let content = tar_with(|tar| {
            tar.append(
                &tar_header(tar::EntryType::Regular, "info/files", 6),
                &b"a\nb\nc\n"[..],
            )
            .expect("append");
        });
        conda(&path, &content);
        let mut archive = OpenArchive::open(&path).expect("open");
        assert_eq!(
            archive.info_file("info/files", 6),
            Ok(Some(b"a\nb\nc\n".to_vec()))
        );
        assert_eq!(archive.info_file("info/paths.json", 6), Ok(None));
        assert_eq!(
            archive.info_file("info/files", 5),
            Err("the read passed the limit of 5 bytes".to_string())
        );
    }
}
