//! Disposable prefilter for large, plain session transcripts. Lock the transcript inode so
//! searches and destructive lifecycle operations use one lock without a separate lock file.

mod frames;
mod reduce;

use super::search_copy_path::copy_path;
use super::{EntryFilter, FileRange, READ_BUFFER_SIZE, ReverseLines, chain_link};
use frames::{Frames, invalid, read_at, read_u64, write_frames};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub(super) const MIN_BYTES: u64 = 16 * 1024 * 1024;
/// Do not write one small frame for every search of a growing transcript.
const UPDATE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_REPAIRS: usize = 2;
const FORMAT: &str = "pi-history-search/1";
const TAIL_BYTES: usize = 8;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
}

impl From<&Metadata> for Identity {
    fn from(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
        }
    }
}

pub(super) fn require_current(path: &Path, file: &File) -> io::Result<Metadata> {
    let current = fs::metadata(path)?;
    if Identity::from(&current) != Identity::from(&file.metadata()?) {
        return Err(invalid("transcript was replaced"));
    }
    Ok(current)
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
}

impl From<&Metadata> for FileStamp {
    fn from(meta: &Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Anchor {
    range: FileRange,
    id: Vec<u16>,
}

impl Anchor {
    fn read(transcript: &mut File, covered: u64) -> io::Result<Option<Self>> {
        let mut lines = ReverseLines::new(covered, READ_BUFFER_SIZE);
        while let Some((start, line)) = lines.read_line(transcript)? {
            if let Some(id) = chain_link(&line, &EntryFilter::All).and_then(|link| link.id) {
                return Ok(Some(Self {
                    range: FileRange { start, len: line.len() },
                    id: id.units().to_vec(),
                }));
            }
        }
        Ok(None)
    }

    fn still_present(&self, transcript: &mut File, covered: u64) -> io::Result<bool> {
        let FileRange { start, len } = self.range;
        if start.checked_add(len as u64).is_none_or(|end| end >= covered) {
            return Ok(false);
        }
        let mut line = vec![0; len + 1];
        read_at(transcript, start, &mut line)?;
        if line.pop() != Some(b'\n') {
            return Ok(false);
        }
        if start > 0 {
            let mut previous = [0];
            read_at(transcript, start - 1, &mut previous)?;
            if previous != [b'\n'] {
                return Ok(false);
            }
        }
        Ok(chain_link(&line, &EntryFilter::All)
            .and_then(|link| link.id)
            .is_some_and(|id| id.units() == self.id))
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Manifest {
    format: String,
    identity: Identity,
    source: FileStamp,
    covered: u64,
    last: Option<Anchor>,
    frames_end: u64,
}

impl Manifest {
    fn needs_update(&self, meta: &Metadata) -> bool {
        meta.len() > self.source.len && meta.len() - self.covered > UPDATE_BYTES
    }

    fn read(file: &mut File) -> io::Result<Self> {
        let len = file.metadata()?.len();
        let tail = len
            .checked_sub(TAIL_BYTES as u64)
            .ok_or_else(|| invalid("cut copy manifest"))?;
        let mut size = [0; TAIL_BYTES];
        read_at(file, tail, &mut size)?;
        let size = read_u64(&size);
        let start = tail
            .checked_sub(size)
            .filter(|_| size <= MAX_MANIFEST_BYTES)
            .ok_or_else(|| invalid("invalid copy manifest length"))?;
        let mut data = vec![0; size as usize];
        read_at(file, start, &mut data)?;
        let manifest: Self = serde_json::from_slice(&data).map_err(io::Error::other)?;
        if manifest.format != FORMAT || manifest.frames_end != start || manifest.covered > manifest.source.len {
            return Err(invalid("invalid copy manifest"));
        }
        Ok(manifest)
    }

    fn write(&self, copy: &mut File) -> io::Result<()> {
        let data = serde_json::to_vec(self).map_err(io::Error::other)?;
        if data.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(invalid("copy manifest exceeds its size limit"));
        }
        copy.write_all(&data)?;
        copy.write_all(&(data.len() as u64).to_le_bytes())?;
        let end = copy.stream_position()?;
        copy.set_len(end)
    }

    fn matches(&self, transcript: &mut File, meta: &Metadata) -> io::Result<bool> {
        if self.identity != Identity::from(meta) || self.source.len > meta.len() || self.source.mode != meta.mode() {
            return Ok(false);
        }
        if self.source.len == meta.len() && self.source != FileStamp::from(meta) {
            return Ok(false);
        }
        match &self.last {
            Some(last) => last.still_present(transcript, self.covered),
            None => Ok(self.covered == 0),
        }
    }
}

fn read_manifest(copy: &mut File) -> io::Result<Option<Manifest>> {
    match Manifest::read(copy) {
        Ok(manifest) => Ok(Some(manifest)),
        Err(cause) if cause.raw_os_error().is_none() => Ok(None),
        Err(cause) => Err(cause),
    }
}

/// On failure the partial copy has no committed manifest. Readers hold a shared lock and
/// writers hold an exclusive lock until the new manifest has replaced the old one.
fn update_copy(copy: &mut File, transcript: &mut File, meta: &Metadata, old: Option<Manifest>) -> io::Result<()> {
    copy.set_permissions(meta.permissions())?;
    let (frames_end, covered) = old
        .as_ref()
        .map_or((0, 0), |manifest| (manifest.frames_end, manifest.covered));
    copy.set_len(frames_end)?;
    copy.seek(SeekFrom::Start(frames_end))?;
    let end = write_frames(copy, transcript, covered, meta.len())?;
    let last = if end == covered {
        old.and_then(|manifest| manifest.last)
    } else {
        Anchor::read(transcript, end)?
    };
    let manifest = Manifest {
        format: FORMAT.to_owned(),
        identity: Identity::from(meta),
        source: FileStamp::from(meta),
        covered: end,
        last,
        frames_end: copy.stream_position()?,
    };
    manifest.write(copy)
}

pub(super) struct CopyScan<'a> {
    pub(super) frames: Frames<'a>,
    pub(super) covered: u64,
}

pub(super) enum ScanError<E> {
    Copy(io::Error),
    Transcript(E),
}

impl<E> From<io::Error> for ScanError<E> {
    fn from(cause: io::Error) -> Self {
        Self::Copy(cause)
    }
}

/// Search a committed snapshot. Only an absent, outdated, or damaged copy needs the write lock.
pub(super) fn search<T, E>(
    path: &Path,
    transcript: &mut File,
    scan: impl Fn(CopyScan<'_>, &mut File) -> Result<T, ScanError<E>>,
) -> Result<T, ScanError<E>> {
    let path = fs::canonicalize(path)?;
    let copy = copy_path(&path);
    for attempt in 0..=MAX_REPAIRS {
        transcript.lock_shared()?;
        let read = search_existing(&path, &copy, transcript, &scan);
        transcript.unlock()?;
        let rebuild = match read {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => false,
            Err(ScanError::Copy(cause)) if cause.raw_os_error().is_none() && attempt < MAX_REPAIRS => true,
            Err(cause) => return Err(cause),
        };
        if attempt < MAX_REPAIRS {
            transcript.lock()?;
            let updated = update_if_needed(&path, &copy, transcript, rebuild);
            transcript.unlock()?;
            updated?;
        }
    }
    Err(invalid("search copy still needs an update").into())
}

fn search_existing<T, E>(
    path: &Path,
    copy: &Path,
    transcript: &mut File,
    scan: &impl Fn(CopyScan<'_>, &mut File) -> Result<T, ScanError<E>>,
) -> Result<Option<T>, ScanError<E>> {
    let meta = require_current(path, transcript)?;
    let mut file = match File::open(copy) {
        Ok(file) => file,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(cause) => return Err(cause.into()),
    };
    let saved = read_valid_manifest(&mut file, transcript, &meta)?;
    let Some(saved) = saved.filter(|saved| !saved.needs_update(&meta)) else {
        return Ok(None);
    };
    let covered = saved.covered;
    let frames = Frames::new(&mut file, saved.frames_end, covered);
    scan(CopyScan { frames, covered }, transcript).map(Some)
}

fn update_if_needed(path: &Path, copy: &Path, transcript: &mut File, rebuild: bool) -> io::Result<()> {
    let meta = require_current(path, transcript)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(meta.mode() & 0o777)
        .open(copy)?;
    let old = if rebuild {
        None
    } else {
        read_valid_manifest(&mut file, transcript, &meta)?
    };
    if old.as_ref().is_none_or(|saved| saved.needs_update(&meta)) {
        update_copy(&mut file, transcript, &meta, old)?;
    }
    Ok(())
}

fn read_valid_manifest(file: &mut File, transcript: &mut File, meta: &Metadata) -> io::Result<Option<Manifest>> {
    match read_manifest(file)? {
        Some(saved) if saved.matches(transcript, meta)? => Ok(Some(saved)),
        _ => Ok(None),
    }
}
