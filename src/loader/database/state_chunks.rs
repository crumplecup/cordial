//! The Salsa state's ingredients as content-addressed chunks.
//!
//! An ingredient is saved as a map with an entry for each slot or memo. Written as a whole, a state
//! that changed one memo rewrites every byte of the ingredient. Here the entries are grouped into
//! chunks, each stored under the SHA-256 of its bytes: a chunk that the state saved before is linked
//! into the new state and not written again, so a save writes what changed and not what it passed
//! through.
//!
//! Where a chunk ends depends only on the entries in it: after an entry whose key hashes to the
//! boundary, or when the chunk is large. An entry that grows or shrinks moves the chunks after it
//! by nothing, so they are still the chunks they were. A restore reads the chunks of an ingredient in
//! order behind a map header, which is the bytes the ingredient was encoded as before there were
//! chunks.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::ser::{Impossible, SerializeMap};
use sha2::{Digest, Sha256};
use tracing::instrument;

/// One entry in this many, by its key, ends a chunk: the chunks of an ingredient are this many
/// entries on average. Each chunk is a file that is hashed, probed for in two directories and made or linked, which cost about
/// 1.6 ms a chunk on a cold save: at 64 an ingredient of entries of 50 bytes was chunks of 3 KB, 8,000 files and 21 s for 27 MB.
/// At this many the same entries are chunks of about 50 KB, and a change moves one of those.
const KEY_MODULUS: u64 = 1024;

/// A chunk that has grown to this many bytes ends after the entry that grew it, however its keys
/// hash: a few large entries are not one chunk with the rest.
const MAX_CHUNK_BYTES: usize = 1 << 20;

/// How much of a chunk is buffered while it is read.
const READ_BUFFER_BYTES: usize = 256 * 1024;

/// The directory of the state that holds the chunks.
pub const CHUNKS: &str = "chunks";

/// A chunk as the manifest names it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChunkEntry {
    /// The SHA-256 of the chunk's bytes, in hex: its file name.
    pub hash: String,
    /// How long the chunk is.
    pub bytes: u64,
    /// How many entries the chunk has, the key of the first and a digest of their keys: how the chunk
    /// was cut, which a save that finds the entries as they were takes the chunk by (none for a state
    /// that did not say).
    #[serde(default)]
    pub entries: u64,
    /// The key of the chunk's first entry.
    #[serde(default)]
    pub first_key: String,
    /// The digest of the keys of its entries (see [`salsa::key_digest`]).
    #[serde(default)]
    pub keys: u64,
    /// How long its file is, when the file holds it compressed (none for a chunk that is its own bytes). Last, because a manifest is
    /// written as a list of fields, and a state from before this one is a list that ends before it.
    #[serde(default)]
    pub stored: u64,
}

/// What was written of an ingredient: how many entries its map has, and the chunks they are in.
#[derive(Debug, Default)]
pub struct Chunked {
    /// How many entries the map has.
    pub entries: u64,
    /// The chunks the entries are in, in order.
    pub chunks: Vec<ChunkEntry>,
}

/// Why an ingredient could not be saved as chunks.
#[derive(Debug, derive_more::Display, derive_more::Error)]
pub enum ChunkError {
    /// Something other than a map was given: every ingredient is saved as one.
    #[display("an ingredient is saved as a map, and this was a {found}")]
    NotAMap {
        /// What it was.
        found: &'static str,
    },
    /// An entry could not be encoded.
    #[display("could not encode an entry: {source}")]
    Encoding {
        /// Why.
        source: rmp_serde::encode::Error,
    },
    /// A chunk could not be put in the state.
    #[display("could not store chunk {hash}: {source}")]
    Store {
        /// The chunk.
        hash: String,
        /// Why.
        source: std::io::Error,
    },
    /// An entry stood for a chunk of the last state that it did not have.
    #[display("an entry stands for chunk {index} of the last state, which has no such chunk")]
    NoSuchChunk {
        /// Which.
        index: usize,
    },
    /// An entry stood for a chunk of the last state that is no longer there.
    #[display("chunk {hash} of the last state is gone")]
    Gone {
        /// The chunk.
        hash: String,
    },
    /// The value being saved said it could not be.
    #[display("{message}")]
    Serializing {
        /// What it said.
        message: String,
    },
}

impl serde::ser::Error for ChunkError {
    fn custom<T: std::fmt::Display>(message: T) -> Self {
        Self::Serializing {
            message: message.to_string(),
        }
    }
}

/// Where a state's chunks go, and where the state it replaces keeps its own.
#[derive(Debug)]
pub struct ChunkDir {
    previous: PathBuf,
    /// Another state whose chunks are linked when the one before has none: a base.
    also: Option<PathBuf>,
    current: PathBuf,
    /// How many chunks were written.
    pub written: u64,
    /// How many chunks the last state had, and were linked.
    pub linked: u64,
    /// How many chunks an earlier ingredient of this state had the same bytes as.
    pub repeated: u64,
    /// How many bytes were written (of the chunks, before they were compressed).
    pub bytes_written: u64,
    /// How long the files of those that were written are, compressed.
    pub bytes_stored: u64,
    /// How many bytes were linked and not written.
    pub bytes_linked: u64,
    /// How many chunks an ingredient left to the last state, entry by entry, without encoding their entries.
    pub taken: u64,
    /// Where the time of putting chunks in the state went, in microseconds: hashing a chunk, asking whether the state has it,
    /// linking it from the state before, writing it, and linking the chunks of an ingredient left to the state before.
    pub micros: ChunkMicros,
}

/// The time the chunks of a state took, by what was done with them.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChunkMicros {
    /// Hashing the bytes of chunks.
    pub hashing: u64,
    /// Asking whether this state, then the state before, has a chunk.
    pub probing: u64,
    /// Linking or copying a chunk from the state before.
    pub linking: u64,
    /// Compressing a chunk that no state had.
    pub compressing: u64,
    /// Writing a chunk that no state had.
    pub writing: u64,
    /// Linking the chunks of an ingredient that was left to the state before.
    pub reusing: u64,
}

fn micros_since(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

impl ChunkDir {
    /// Chunks go to `current`, which is made; those that `previous` has are linked from it.
    #[instrument(level = "trace")]
    pub fn new(previous: PathBuf, current: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&current)?;
        Ok(Self {
            previous,
            also: None,
            current,
            written: 0,
            linked: 0,
            repeated: 0,
            bytes_written: 0,
            bytes_stored: 0,
            bytes_linked: 0,
            taken: 0,
            micros: ChunkMicros::default(),
        })
    }

    /// Link the chunks of `other` too, when the state before has not got them.
    #[must_use]
    pub fn also_linking_from(mut self, other: PathBuf) -> Self {
        self.also = Some(other);
        self
    }

    /// Whether every chunk of `chunks` is in the state before or the base: an ingredient can be left to them.
    #[must_use]
    pub fn has_all(&self, chunks: &[ChunkEntry]) -> bool {
        chunks.iter().all(|chunk| {
            [Some(&self.previous), self.also.as_ref()]
                .into_iter()
                .flatten()
                .any(|directory| directory.join(&chunk.hash).is_file())
        })
    }

    /// Put the chunks of an ingredient that the state before (or the base) has in this state without
    /// encoding it: each is linked from there. Returns whether they all were, which is not so when
    /// the state they were restored from has since been replaced by one without them.
    #[instrument(level = "trace", skip_all)]
    pub fn reuse(&mut self, chunks: &[ChunkEntry]) -> bool {
        let started = std::time::Instant::now();
        let all = self.reuse_chunks(chunks);
        self.micros.reusing += micros_since(started);
        all
    }

    fn reuse_chunks(&mut self, chunks: &[ChunkEntry]) -> bool {
        for chunk in chunks {
            let target = self.current.join(&chunk.hash);
            if target.exists() {
                self.repeated += 1;
                continue;
            }
            let linked = [Some(&self.previous), self.also.as_ref()]
                .into_iter()
                .flatten()
                .map(|directory| directory.join(&chunk.hash))
                .any(|before| {
                    before.is_file()
                        && (std::fs::hard_link(&before, &target).is_ok() || copy(&before, &target))
                });
            if !linked {
                return false;
            }
            self.linked += 1;
            self.bytes_linked += chunk.bytes;
        }
        true
    }

    /// Put the chunk in the state: linked from the state before when that had it, written if not, compressed. How long its file is.
    fn store(&mut self, hash: &str, bytes: &[u8]) -> std::io::Result<u64> {
        let target = self.current.join(hash);
        let length = bytes.len() as u64;
        let probing = std::time::Instant::now();
        if target.exists() {
            self.micros.probing += micros_since(probing);
            self.repeated += 1;
            return Ok(std::fs::metadata(&target)?.len());
        }
        // A copy when the filesystem cannot link, which is still no encoding or hashing to do again.
        let have = [Some(&self.previous), self.also.as_ref()]
            .into_iter()
            .flatten()
            .map(|directory| directory.join(hash))
            .find(|before| before.is_file());
        self.micros.probing += micros_since(probing);
        if let Some(before) = have {
            let linking = std::time::Instant::now();
            let linked = std::fs::hard_link(&before, &target).is_ok() || copy(&before, &target);
            self.micros.linking += micros_since(linking);
            if linked {
                self.linked += 1;
                self.bytes_linked += length;
                return Ok(std::fs::metadata(&target)?.len());
            }
        }
        let packing = std::time::Instant::now();
        let packed = compress(bytes)?;
        self.micros.compressing += micros_since(packing);
        let writing = std::time::Instant::now();
        std::fs::write(&target, &packed)?;
        self.micros.writing += micros_since(writing);
        self.written += 1;
        self.bytes_written += length;
        self.bytes_stored += packed.len() as u64;
        Ok(packed.len() as u64)
    }
}

/// The first bytes of a zstd frame: a chunk file that has them holds a compressed chunk, and one that does not is the chunk itself, as a state
/// from before chunks were compressed has them. A chunk's own bytes begin with the text of a key, which is never these.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// How hard a chunk is compressed: the state of cordial on itself is 1.1 GB that shrinks 8.7 times at this level, at 400 MB/s a thread,
/// and the disk it is written to and read from is slower than that.
const COMPRESSION_LEVEL: i32 = 1;

/// `bytes` as a zstd frame that carries a checksum, so a file that is cut short or changed is found out when it is read.
fn compress(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = zstd::stream::write::Encoder::new(Vec::with_capacity(bytes.len() / 4), COMPRESSION_LEVEL)?;
    encoder.include_checksum(true)?;
    std::io::Write::write_all(&mut encoder, bytes)?;
    encoder.finish()
}

fn copy(from: &Path, to: &Path) -> bool {
    std::fs::copy(from, to).is_ok()
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// FNV-1a: the same on every machine and run, as where a chunk ends must be.
fn key_hash(key: &[u8]) -> u64 {
    key.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Save `part`, an ingredient, as chunks in `store`.
#[instrument(level = "trace", skip_all)]
///
/// `previous` is how the last state cut the ingredient: an entry whose key says it stands for chunk `n` of
/// it (see [`salsa::REUSED_PREFIX`]) is that chunk, linked as it was and not written.
pub fn write_chunked<T: serde::Serialize + ?Sized>(
    part: &T,
    store: &mut ChunkDir,
    previous: &[ChunkEntry],
) -> Result<Chunked, ChunkError> {
    part.serialize(MapChunker { store, previous })
}

/// A serializer that takes a map and writes its entries as chunks.
struct MapChunker<'a> {
    store: &'a mut ChunkDir,
    previous: &'a [ChunkEntry],
}

macro_rules! not_a_map {
    ($($method:ident($($argument:ty)?) => $found:literal),* $(,)?) => {
        $(fn $method(self $(, _: $argument)?) -> Result<Self::Ok, Self::Error> {
            Err(ChunkError::NotAMap { found: $found })
        })*
    };
}

impl<'a> serde::Serializer for MapChunker<'a> {
    type Ok = Chunked;
    type Error = ChunkError;
    type SerializeSeq = Impossible<Chunked, ChunkError>;
    type SerializeTuple = Impossible<Chunked, ChunkError>;
    type SerializeTupleStruct = Impossible<Chunked, ChunkError>;
    type SerializeTupleVariant = Impossible<Chunked, ChunkError>;
    type SerializeMap = MapChunks<'a>;
    type SerializeStruct = Impossible<Chunked, ChunkError>;
    type SerializeStructVariant = Impossible<Chunked, ChunkError>;

    not_a_map! {
        serialize_bool(bool) => "bool",
        serialize_i8(i8) => "number",
        serialize_i16(i16) => "number",
        serialize_i32(i32) => "number",
        serialize_i64(i64) => "number",
        serialize_u8(u8) => "number",
        serialize_u16(u16) => "number",
        serialize_u32(u32) => "number",
        serialize_u64(u64) => "number",
        serialize_f32(f32) => "number",
        serialize_f64(f64) => "number",
        serialize_char(char) => "char",
        serialize_str(&str) => "string",
        serialize_bytes(&[u8]) => "byte string",
        serialize_none() => "none",
        serialize_unit() => "unit",
        serialize_unit_struct(&'static str) => "unit struct",
    }

    fn serialize_some<T: ?Sized + serde::Serialize>(
        self,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        Err(ChunkError::NotAMap {
            found: "unit variant",
        })
    }

    fn serialize_newtype_struct<T: ?Sized + serde::Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + serde::Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<Self::Ok, Self::Error> {
        Err(ChunkError::NotAMap {
            found: "newtype variant",
        })
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Err(ChunkError::NotAMap { found: "sequence" })
    }

    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Err(ChunkError::NotAMap { found: "tuple" })
    }

    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Err(ChunkError::NotAMap {
            found: "tuple struct",
        })
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Err(ChunkError::NotAMap {
            found: "tuple variant",
        })
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Ok(MapChunks {
            store: self.store,
            previous: self.previous,
            chunk: Vec::new(),
            key_hash: 0,
            keys: Vec::new(),
            reusing: None,
            done: Chunked::default(),
        })
    }

    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Err(ChunkError::NotAMap { found: "struct" })
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Err(ChunkError::NotAMap {
            found: "struct variant",
        })
    }
}

/// The entries of a map, encoded one after another into the chunk being made.
struct MapChunks<'a> {
    store: &'a mut ChunkDir,
    previous: &'a [ChunkEntry],
    chunk: Vec<u8>,
    /// The hash of the key of the entry being written.
    key_hash: u64,
    /// The keys of the entries in the chunk being made.
    keys: Vec<String>,
    /// The chunk of the last state the entry being written stands for.
    reusing: Option<usize>,
    done: Chunked,
}

/// The text of a key that was written as a MessagePack string.
fn key_text(bytes: &[u8]) -> Option<&str> {
    let (length, offset) = match *bytes.first()? {
        marker @ 0xa0..=0xbf => (usize::from(marker & 0x1f), 1),
        0xd9 => (usize::from(*bytes.get(1)?), 2),
        0xda => (
            usize::from(u16::from_be_bytes([*bytes.get(1)?, *bytes.get(2)?])),
            3,
        ),
        0xdb => (
            u32::from_be_bytes([
                *bytes.get(1)?,
                *bytes.get(2)?,
                *bytes.get(3)?,
                *bytes.get(4)?,
            ]) as usize,
            5,
        ),
        _ => return None,
    };
    std::str::from_utf8(bytes.get(offset..offset + length)?).ok()
}

impl MapChunks<'_> {
    fn flush(&mut self) -> Result<(), ChunkError> {
        if self.chunk.is_empty() {
            return Ok(());
        }
        let hashing = std::time::Instant::now();
        let hash = hex(&Sha256::digest(&self.chunk));
        self.store.micros.hashing += micros_since(hashing);
        let stored = self
            .store
            .store(&hash, &self.chunk)
            .map_err(|source| ChunkError::Store {
                hash: hash.clone(),
                source,
            })?;
        self.done.chunks.push(ChunkEntry {
            hash,
            bytes: self.chunk.len() as u64,
            // A file linked from a state before that wrote it as it was is its own length.
            stored: if stored == self.chunk.len() as u64 { 0 } else { stored },
            entries: self.keys.len() as u64,
            first_key: self.keys.first().cloned().unwrap_or_default(),
            keys: salsa::key_digest(self.keys.iter().map(String::as_str)),
        });
        self.keys.clear();
        self.chunk.clear();
        Ok(())
    }
}

impl SerializeMap for MapChunks<'_> {
    type Ok = Chunked;
    type Error = ChunkError;

    fn serialize_key<T: ?Sized + serde::Serialize>(&mut self, key: &T) -> Result<(), ChunkError> {
        let start = self.chunk.len();
        rmp_serde::encode::write(&mut self.chunk, key)
            .map_err(|source| ChunkError::Encoding { source })?;
        self.key_hash = key_hash(&self.chunk[start..]);
        let text = key_text(&self.chunk[start..]).map(str::to_owned);
        if let Some(index) = text
            .as_deref()
            .and_then(|text| text.strip_prefix(salsa::REUSED_PREFIX))
            .and_then(|index| index.parse::<usize>().ok())
        {
            // The entry stands for a chunk of the last state: what came before it is a chunk of its own.
            self.chunk.truncate(start);
            self.flush()?;
            self.reusing = Some(index);
        } else {
            self.keys.push(text.unwrap_or_default());
        }
        Ok(())
    }

    fn serialize_value<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), ChunkError> {
        if let Some(index) = self.reusing.take() {
            let chunk = self
                .previous
                .get(index)
                .ok_or(ChunkError::NoSuchChunk { index })?
                .clone();
            if !self.store.reuse(std::slice::from_ref(&chunk)) {
                return Err(ChunkError::Gone { hash: chunk.hash });
            }
            self.store.taken += 1;
            self.done.entries += chunk.entries;
            self.done.chunks.push(chunk);
            return Ok(());
        }
        rmp_serde::encode::write(&mut self.chunk, value)
            .map_err(|source| ChunkError::Encoding { source })?;
        self.done.entries += 1;
        // Salsa can reuse a dependency table and append another universe/sets pair before
        // writing memos. Keep each pair together and end its chunk before any memo, so a
        // reused table cannot put old memos ahead of the appended table entries.
        let key = self.keys.last().map(String::as_str).unwrap_or_default();
        let universe = key == "universe" || key.starts_with("universe+");
        let sets = key == "sets" || key.starts_with("sets+");
        if sets
            || (!universe
                && (self.key_hash.is_multiple_of(KEY_MODULUS)
                    || self.chunk.len() >= MAX_CHUNK_BYTES))
        {
            self.flush()?;
        }
        Ok(())
    }

    fn end(mut self) -> Result<Chunked, ChunkError> {
        self.flush()?;
        Ok(self.done)
    }
}

/// The bytes of a map header for `entries` entries, as MessagePack writes it.
fn map_header(entries: u64) -> Vec<u8> {
    match u32::try_from(entries) {
        Ok(entries @ 0..=15) => vec![0x80 | entries as u8],
        Ok(entries @ 16..=0xffff) => {
            let mut header = vec![0xde];
            header.extend_from_slice(&(entries as u16).to_be_bytes());
            header
        }
        Ok(entries) => {
            let mut header = vec![0xdf];
            header.extend_from_slice(&entries.to_be_bytes());
            header
        }
        // Past what MessagePack can count: a state this large is not one.
        Err(_) => vec![0xdf, 0xff, 0xff, 0xff, 0xff],
    }
}

/// Why the chunks of an ingredient cannot be read.
#[derive(Debug, derive_more::Display, derive_more::Error)]
pub enum ChunkReadError {
    /// A chunk cannot be read.
    #[display("chunk {hash} is unreadable: {source}")]
    Unreadable {
        /// The chunk.
        hash: String,
        /// Why.
        source: std::io::Error,
    },
    /// A chunk is not as long as the manifest says.
    #[display("chunk {hash} is {found} bytes where the manifest says {expected}")]
    Length {
        /// The chunk.
        hash: String,
        /// What the manifest says.
        expected: u64,
        /// What the file is.
        found: u64,
    },
}

/// The bytes of an ingredient as one map: a header and then its chunks, read as they are asked for.
/// Their lengths are checked first, so a chunk cut short is found out before anything is decoded.
#[instrument(level = "trace", skip(chunks))]
pub fn chunked_reader(
    dir: &Path,
    entries: u64,
    chunks: &[ChunkEntry],
) -> Result<std::io::BufReader<ChunkedReader>, ChunkReadError> {
    for chunk in chunks {
        let found = std::fs::metadata(dir.join(&chunk.hash))
            .map_err(|source| ChunkReadError::Unreadable {
                hash: chunk.hash.clone(),
                source,
            })?
            .len();
        // The length of its file: its own, or compressed.
        let expected = if chunk.stored > 0 { chunk.stored } else { chunk.bytes };
        if found != expected {
            return Err(ChunkReadError::Length {
                hash: chunk.hash.clone(),
                expected,
                found,
            });
        }
    }
    // A decoder asks for a few bytes at a time, hundreds of millions of times over a state: the reader behind it is asked for a buffer's
    // worth, so what it does per call (the header, the open chunk, the next one) is done once per buffer and not once per field.
    Ok(std::io::BufReader::with_capacity(
        READ_BUFFER_BYTES,
        ChunkedReader {
            header: std::io::Cursor::new(map_header(entries)),
            remaining: chunks
                .iter()
                .rev()
                .map(|chunk| dir.join(&chunk.hash))
                .collect(),
            open: None,
        },
    ))
}

/// The bytes of an ingredient as one map, read from its chunks.
pub struct ChunkedReader {
    header: std::io::Cursor<Vec<u8>>,
    /// The chunks not yet opened, the next last.
    remaining: Vec<PathBuf>,
    open: Option<Box<dyn Read + Send>>,
}

thread_local! {
    /// How long this thread has waited on the files of chunks (opening them and reading them), in nanoseconds: what a restore asks the
    /// disk for, apart from what it does with the bytes.
    static WAITED_ON_FILES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How long, in microseconds, this thread has waited on the files of chunks since it last asked.
pub fn take_file_wait_micros() -> u64 {
    WAITED_ON_FILES.with(|waited| waited.replace(0)) / 1000
}

impl Read for ChunkedReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.header.read(buffer)?;
        if read > 0 || buffer.is_empty() {
            return Ok(read);
        }
        loop {
            let waiting = std::time::Instant::now();
            let outcome = self.read_file(buffer);
            WAITED_ON_FILES.with(|waited| {
                waited.set(waited.get().saturating_add(u64::try_from(waiting.elapsed().as_nanos()).unwrap_or(u64::MAX)));
            });
            if let Some(outcome) = outcome? {
                return Ok(outcome);
            }
        }
    }
}

/// The bytes of a chunk file, decompressed when it holds a compressed chunk.
fn open_chunk(path: &Path) -> std::io::Result<Box<dyn Read + Send>> {
    let mut file = std::fs::File::open(path)?;
    let mut magic = [0_u8; 4];
    let mut have = 0;
    while have < magic.len() {
        let read = file.read(&mut magic[have..])?;
        if read == 0 {
            break;
        }
        have += read;
    }
    let head = std::io::Cursor::new(magic[..have].to_vec());
    let whole = head.chain(file);
    if have == magic.len() && magic == ZSTD_MAGIC {
        return Ok(Box::new(zstd::stream::read::Decoder::new(whole)?));
    }
    Ok(Box::new(whole))
}

impl ChunkedReader {
    /// Bytes from the open chunk, opening the next when it is done: `None` when one was opened and there is more to ask, `Some(0)` at the end.
    fn read_file(&mut self, buffer: &mut [u8]) -> std::io::Result<Option<usize>> {
        if let Some(open) = self.open.as_mut() {
            let read = open.read(buffer)?;
            if read > 0 {
                return Ok(Some(read));
            }
            self.open = None;
        }
        let Some(next) = self.remaining.pop() else {
            return Ok(Some(0));
        };
        self.open = Some(open_chunk(&next)?);
        Ok(None)
    }
}

/// The files of the chunks of a state, read ahead of the decoder that will ask for them one at a time.
///
/// A state of 4,500 files that are each read when the decoder gets to them is 4,500 reads the disk takes in the order they come: on a disk
/// that seeks, 70 s for 1.1 GB that is 0.4 s once it is cached. Read ahead by several threads, the disk has a queue to put in an order
/// of its own, and the decoder finds the files cached: 29 s for the same state, cold, and the decode is not waiting for each.
pub struct Prefetch {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    workers: Vec<std::thread::JoinHandle<(u64, u64)>>,
    started: std::time::Instant,
}

/// What a prefetch did.
#[derive(Debug, Clone, Copy, Default)]
pub struct PrefetchReport {
    /// The files it read.
    pub files: u64,
    /// The bytes it read.
    pub bytes: u64,
    /// How long, in microseconds, from its start to the last of its workers ending.
    pub micros: u64,
}

/// How many files are asked of the disk at once.
const PREFETCH_THREADS: usize = 32;

impl Prefetch {
    /// Start reading the files of `chunks`, in the order the decoder will ask for them.
    #[instrument(level = "debug", skip(chunks))]
    pub fn start<'a>(dir: &Path, chunks: impl IntoIterator<Item = &'a ChunkEntry>) -> Self {
        let files: std::sync::Arc<Vec<PathBuf>> = std::sync::Arc::new(chunks.into_iter().map(|chunk| dir.join(&chunk.hash)).collect());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let workers = (0..PREFETCH_THREADS.min(files.len()))
            .filter_map(|_| {
                let (files, stop, next) = (files.clone(), stop.clone(), next.clone());
                std::thread::Builder::new()
                    .name("chunk-prefetch".to_owned())
                    .spawn(move || {
                        let (mut read_files, mut read_bytes) = (0_u64, 0_u64);
                        let mut sink = Vec::new();
                        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                            let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(path) = files.get(at) else { break };
                            sink.clear();
                            // A file that cannot be read now is the decoder's to report when it asks for it.
                            if let Ok(mut file) = std::fs::File::open(path)
                                && let Ok(length) = file.read_to_end(&mut sink)
                            {
                                read_files += 1;
                                read_bytes += length as u64;
                            }
                        }
                        (read_files, read_bytes)
                    })
                    .ok()
            })
            .collect();
        Self { stop, workers, started: std::time::Instant::now() }
    }

    /// Stop reading ahead, and say what was read.
    #[instrument(level = "debug", skip(self))]
    pub fn finish(self) -> PrefetchReport {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.join()
    }

    /// Let it read every file, and say what was read.
    #[instrument(level = "debug", skip(self))]
    pub fn wait(self) -> PrefetchReport {
        self.join()
    }

    fn join(self) -> PrefetchReport {
        let mut report = PrefetchReport::default();
        for worker in self.workers {
            if let Ok((files, bytes)) = worker.join() {
                report.files += files;
                report.bytes += bytes;
            }
        }
        report.micros = u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX);
        report
    }
}
