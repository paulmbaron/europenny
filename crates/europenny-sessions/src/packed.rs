//! Transcripts a client compressed: Codex packs a chat nobody wrote to for
//! some days into `<name>.jsonl.zst` and unpacks it when it goes on.
//!
//! The packed file stands for the plain one everywhere. It keeps the plain
//! file's time (the client sets it), and its size here is the size of its
//! content, so its stat stamp is the one the plain file had; every byte
//! offset and hash is taken from the content. Packing and unpacking
//! therefore change nothing: no new stretch in the archive, no stale note.
//!
//! Read as a stream, never unpacked to the disk, and at most
//! [`MAX_UNPACKED`] bytes.

use std::collections::HashMap;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use ruzstd::decoding::{FrameDecoder, StreamingDecoder};

use crate::transcript::TranscriptError;

/// The most a packed transcript may unpack to.
pub(crate) const MAX_UNPACKED: u64 = 512 * 1024 * 1024;
/// The most memory its packing may ask for (the client's needs 2 MB).
const MAX_WINDOW: u64 = 32 * 1024 * 1024;

const SUFFIX: &str = ".zst";

/// True for the name of a packed transcript.
pub(crate) fn is_packed(path: &Path) -> bool {
    path.to_string_lossy().ends_with(SUFFIX)
}

/// The other name a transcript of such a client can have: packed or plain.
pub(crate) fn other_name(path: &str) -> String {
    match path.strip_suffix(SUFFIX) {
        Some(plain) => plain.to_string(),
        None => format!("{path}{SUFFIX}"),
    }
}

/// The content of a packed file.
struct Unpacked(StreamingDecoder<BufReader<std::fs::File>, FrameDecoder>);

impl Unpacked {
    fn open(path: &Path) -> Result<Unpacked, TranscriptError> {
        #[cfg(test)]
        tests::OPENED.lock().unwrap().push(path.to_path_buf());
        let f = BufReader::new(std::fs::File::open(path)?);
        StreamingDecoder::new_with_max_window_size(f, MAX_WINDOW)
            .map(Unpacked)
            .map_err(|e| TranscriptError::Unreadable(format!("it cannot be unpacked: {e}")))
    }
}

impl Read for Unpacked {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(buf)?;
        let d = &self.0.decoder;
        if d.is_finished() && d.can_collect() == 0 {
            // The client writes one frame; more would be left out unseen.
            let mut more = [0u8; 1];
            if self.0.get_mut().read(&mut more)? > 0 {
                return Err(std::io::Error::other(
                    "it holds more than one packed part; its form may have changed",
                ));
            }
        }
        Ok(n)
    }
}

/// The content of a transcript from its start, plain or packed. Links are
/// the caller's to refuse.
pub(crate) fn open(path: &Path) -> Result<Box<dyn Read>, TranscriptError> {
    if !is_packed(path) {
        return Ok(Box::new(std::fs::File::open(path)?));
    }
    let r = Unpacked::open(path)?;
    if r.0.decoder.content_size() > MAX_UNPACKED {
        return Err(TranscriptError::Unreadable(format!(
            "it unpacks to more than {} MB",
            MAX_UNPACKED / (1024 * 1024)
        )));
    }
    Ok(Box::new(r))
}

/// Size and time of a packed file, and the size of its content.
type Counted = (u64, Option<SystemTime>, u64);

/// Sizes counted by unpacking, by path, for as long as the file is the same.
static COUNTED: Mutex<Option<HashMap<PathBuf, Counted>>> = Mutex::new(None);

/// The size of the content of the transcript at `path`, of which `m` is the
/// metadata. The head of a packed file says it; an older client left it
/// out, then the content is counted, once per process. A file that cannot
/// be unpacked, or is not stored on this machine, gives its own size.
pub(crate) fn content_size(path: &Path, m: &std::fs::Metadata) -> u64 {
    if !is_packed(path) || europenny_intake::not_local(m) {
        return m.len();
    }
    let Ok(r) = Unpacked::open(path) else {
        return m.len();
    };
    match r.0.decoder.content_size() {
        0 => {}
        n => return n,
    }
    let key = (m.len(), m.modified().ok());
    let mut known = COUNTED.lock().unwrap_or_else(PoisonError::into_inner);
    let known = known.get_or_insert_default();
    if let Some((_, _, n)) = known.get(path).filter(|(l, t, _)| (*l, *t) == key) {
        return *n;
    }
    let n = std::io::copy(&mut r.take(MAX_UNPACKED + 1), &mut std::io::sink()).unwrap_or(m.len());
    known.insert(path.to_path_buf(), (key.0, key.1, n));
    n
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Every packed file opened, by any test.
    pub(crate) static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// How often the packed file at `p` was opened.
    pub(crate) fn opened(p: &Path) -> usize {
        OPENED.lock().unwrap().iter().filter(|o| *o == p).count()
    }

    /// `text` packed as the client does it: one frame, its size in the head.
    pub(crate) fn pack(text: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(text, ruzstd::encoding::CompressionLevel::Fastest)
    }

    /// The same without the size, as older clients wrote it: a head with a
    /// window (2 MB) and stored blocks.
    pub(crate) fn pack_unsized(text: &[u8]) -> Vec<u8> {
        let mut out = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 11 << 3];
        let n = text.len().div_ceil(100_000).max(1);
        for (i, c) in text.chunks(100_000).enumerate() {
            let head = (u32::try_from(c.len()).unwrap() << 3) | u32::from(i + 1 == n);
            out.extend(&head.to_le_bytes()[..3]);
            out.extend(c);
        }
        out
    }

    #[test]
    fn a_packed_file_stands_for_its_content() {
        let tmp = tempfile::tempdir().unwrap();
        let text = "a line of text\n".repeat(40_000);
        for (name, bytes) in [
            ("a.zst", pack(text.as_bytes())),
            ("b.zst", pack_unsized(text.as_bytes())),
        ] {
            let p = tmp.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            let m = std::fs::symlink_metadata(&p).unwrap();
            assert_eq!(content_size(&p, &m), text.len() as u64, "{name}");
            assert_eq!(content_size(&p, &m), text.len() as u64, "{name} again");
            let mut got = String::new();
            open(&p).unwrap().read_to_string(&mut got).unwrap();
            assert!(got == text, "{name}");
        }
        assert_eq!(other_name("/a.jsonl"), "/a.jsonl.zst");
        assert_eq!(other_name("/a.jsonl.zst"), "/a.jsonl");
    }

    #[test]
    fn a_damaged_or_oversized_one_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.zst");
        let read = |b: &[u8]| {
            std::fs::write(&p, b).unwrap();
            let m = std::fs::symlink_metadata(&p).unwrap();
            let size = content_size(&p, &m);
            let r = open(&p).and_then(|mut r| Ok(std::io::copy(&mut r, &mut std::io::sink())?));
            (size, r)
        };
        assert_eq!(read(b"not packed").0, 10);
        assert!(read(b"not packed").1.is_err());
        let ok = pack_unsized(&[b'x'; 5000]);
        assert!(read(&ok[..2000]).1.is_err(), "cut");
        let two = [ok.clone(), ok.clone()].concat();
        assert!(
            read(&two)
                .1
                .unwrap_err()
                .to_string()
                .contains("more than one")
        );
        // A head that says 1 GB: refused before anything is unpacked.
        let mut big = vec![0x28, 0xb5, 0x2f, 0xfd, 0x80, 11 << 3];
        big.extend(&(1u32 << 30).to_le_bytes());
        let (size, r) = read(&big);
        assert_eq!(size, 1 << 30);
        assert!(r.unwrap_err().to_string().contains("512 MB"));
        // A window of 1 GB is never set aside.
        assert!(
            read(&[0x28, 0xb5, 0x2f, 0xfd, 0x00, 20 << 3, 1, 0, 0])
                .1
                .is_err()
        );
    }
}
