//! Limits on the bytes that a reader gives.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use tar::{Archive, PaxExtensions};

/// The limit on the unpacked size of one archive: a package, or the source that a build makes one from.
pub const MAX_UNPACKED_BYTES: usize = 8 * GIB;

const GIB: usize = 1 << 30;

/// The message for an archive that passes `limit`.
pub fn unpacks_past(limit: usize) -> String {
    if limit >= GIB {
        format!("it unpacks to more than {} GiB", limit / GIB)
    } else {
        format!("it unpacks to more than {limit} bytes")
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the read passed the limit of {max_bytes} bytes")]
pub struct PastLimit {
    pub max_bytes: usize,
}

impl PastLimit {
    /// The limit that stopped a read of a [`Bounded`], when `err` comes from one.
    pub fn of(err: &io::Error) -> Option<&Self> {
        err.get_ref()?.downcast_ref()
    }
}

/// The one rule of each byte limit: a read passes `max_bytes` bytes and fails
/// on the byte after them, so a document of exactly the limit is complete.
pub struct Budget {
    max_bytes: usize,
    used: usize,
}

impl Budget {
    pub fn new(max_bytes: usize) -> Self {
        Self { max_bytes, used: 0 }
    }

    pub fn spend(&mut self, bytes: usize) -> Result<(), PastLimit> {
        self.used = self.used.saturating_add(bytes);
        if self.used > self.max_bytes {
            return Err(PastLimit {
                max_bytes: self.max_bytes,
            });
        }
        Ok(())
    }
}

/// A reader that obeys a `Budget`: a file, a decoder, an archive, or an entry of an archive.
pub struct Bounded<R> {
    inner: R,
    budget: Budget,
}

impl<R: Read> Bounded<R> {
    pub fn new(inner: R, max_bytes: usize) -> Self {
        Self {
            inner,
            budget: Budget::new(max_bytes),
        }
    }

    pub fn used(&self) -> usize {
        self.budget.used
    }
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.budget.max_bytes.saturating_sub(self.budget.used);
        let allowed = buf.len().min(left.saturating_add(1));
        let read = self.inner.read(&mut buf[..allowed])?;
        self.budget
            .spend(read)
            .map_err(|past| io::Error::new(io::ErrorKind::FileTooLarge, past))?;
        Ok(read)
    }
}

/// Why a tar stream is refused before the pass that reads its entries.
#[derive(Debug, thiserror::Error)]
pub enum TarRefusal {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{}: {detail}", .path.display())]
    Entry { path: PathBuf, detail: &'static str },
    #[error("a tar record has more than {max_bytes} bytes")]
    Record { max_bytes: usize },
}

/// `tar` reads a PAX record, a GNU long name or long link, and the map of a sparse entry into
/// memory before it gives the next entry. This pass over the raw entries refuses such a record
/// over `max_record`, and each sparse entry. It also refuses a PAX `size` key: the key moves the
/// entry boundaries of the normal pass and not of this one, so it can hide a record. Only a file
/// over 8 GiB needs the key. Returns the number of raw entries and of the directories in their
/// paths: an extraction makes each absent directory of a path.
pub fn refuse_records(
    archive: &mut Archive<impl Read>,
    max_record: usize,
) -> Result<usize, TarRefusal> {
    let mut paths = 0;
    for entry in archive.entries()?.raw(true) {
        let mut entry = entry?;
        paths += 1 + directories_in(&entry.path_bytes());
        let kind = entry.header().entry_type();
        let refuse = |path: &Path, detail| {
            Err(TarRefusal::Entry {
                path: path.to_path_buf(),
                detail,
            })
        };
        if kind.is_gnu_sparse() {
            return refuse(&entry.path()?, "a sparse entry");
        }
        let is_pax = kind.is_pax_local_extensions();
        if !is_pax && !kind.is_gnu_longname() && !kind.is_gnu_longlink() {
            continue;
        }
        if entry.header().entry_size()? > max_record as u64 {
            return Err(TarRefusal::Record {
                max_bytes: max_record,
            });
        }
        let mut record = Vec::new();
        entry.read_to_end(&mut record)?;
        if !is_pax {
            paths += directories_in(&record);
            continue;
        }
        for extension in PaxExtensions::new(&record).map_while(Result::ok) {
            match extension.key_bytes() {
                b"size" => return refuse(&entry.path()?, "a PAX record with a size key"),
                b"path" => paths += directories_in(extension.value_bytes()),
                _ => {}
            }
        }
    }
    Ok(paths)
}

/// An upper bound for the directories in the path of an archive entry.
pub fn directories_in(path: &[u8]) -> usize {
    path.iter().filter(|byte| **byte == b'/').count()
}
