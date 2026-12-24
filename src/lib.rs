//! Batch URL decoder for text and files.
//!
//! # Examples
//!
//! Decode percent escapes inside URLs found in a string:
//!
//! ```
//! use urldecoder::{DecodeOptions, decode_str};
//!
//! let decoded = decode_str(
//!     "see https://a.com/%E5%A4%A9%E6%B0%94",
//!     &DecodeOptions::new(),
//! )
//! .unwrap();
//! assert_eq!(decoded, "see https://a.com/天气");
//! ```
//!
//! Decode arbitrary percent-encoded bytes without URL scanning:
//!
//! ```
//! use urldecoder::{DecodeOptions, decode_percent};
//!
//! let decoded = decode_percent(b"a%20b", &DecodeOptions::new()).unwrap();
//! assert_eq!(decoded.as_ref(), b"a b");
//! ```

// Hot-path helpers are force-inlined by design.
#![allow(clippy::inline_always)]

pub mod error;
pub mod observer;
pub mod options;
pub mod stream;

use std::{
    borrow::Cow,
    fs::{self, OpenOptions},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub use error::*;
use memchr::{memchr, memchr2};
use memmap2::MmapOptions;
pub use observer::{NoOpObserver, Observer};
pub use options::*;
use rayon::prelude::*;
use snafu::ResultExt;
use tempfile::NamedTempFile;

const SMALL_FILE_THRESHOLD: u64 = 256 * 1024;
const IO_BUF_SIZE: usize = 64 * 1024;
const DECODED_BUF_SIZE: usize = 128;
const HEX_MAP: [u8; 256] = gen_hex_map();
const HEX_INVALID: u8 = 0xff;

const fn gen_hex_map() -> [u8; 256] {
    let mut map = [HEX_INVALID; 256];
    let mut i = 0;
    while i < 10 {
        map[(b'0' + i) as usize] = i;
        i += 1;
    }
    let mut i = 0;
    while i < 6 {
        map[(b'a' + i) as usize] = 10 + i;
        map[(b'A' + i) as usize] = 10 + i;
        i += 1;
    }
    map
}

#[inline]
#[cold]
fn cold() {}

#[inline]
fn likely(b: bool) -> bool {
    if !b {
        cold();
    }
    b
}

#[inline(always)]
fn decode_hex_pair(h1: u8, h2: u8) -> Option<u8> {
    let v1 = unsafe { *HEX_MAP.get_unchecked(h1 as usize) };
    let v2 = unsafe { *HEX_MAP.get_unchecked(h2 as usize) };
    if likely((v1 | v2) != HEX_INVALID) { Some((v1 << 4) | v2) } else { None }
}

#[inline(always)]
fn find_special<const PLUS_AS_SPACE: bool>(haystack: &[u8]) -> Option<usize> {
    if PLUS_AS_SPACE { memchr2(b'%', b'+', haystack) } else { memchr(b'%', haystack) }
}

#[inline(always)]
fn find_special_range<const PLUS_AS_SPACE: bool>(
    data: &[u8],
    start: usize,
    end: usize,
) -> Option<usize> {
    find_special::<PLUS_AS_SPACE>(&data[start..end]).map(|off| start + off)
}

// ============================================================================
// Writer engine
// ============================================================================

/// Writes through unchanged input bytes without allocating; switches to an owned buffer once
/// the output diverges from the input.
struct CowWriter<'a> {
    input: &'a [u8],
    matched: usize,
    buf: Option<Vec<u8>>,
}

impl<'a> CowWriter<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            matched: 0,
            buf: None,
        }
    }

    fn finish(self) -> Cow<'a, [u8]> {
        match self.buf {
            Some(buf) => Cow::Owned(buf),
            None => Cow::Borrowed(self.input),
        }
    }
}

impl Write for CowWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if let Some(buf) = &mut self.buf {
            buf.extend_from_slice(data);
        } else {
            let end = self.matched + data.len();
            if end <= self.input.len() && &self.input[self.matched..end] == data {
                self.matched = end;
            } else {
                let mut buf = Vec::with_capacity(self.input.len().max(end));
                buf.extend_from_slice(&self.input[..self.matched]);
                buf.extend_from_slice(data);
                self.buf = Some(buf);
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[inline(always)]
fn emit<W: Write + ?Sized, O: Observer>(
    writer: &mut W,
    capture: &mut Vec<u8>,
    bytes: &[u8],
) -> Result<()> {
    writer.write_all(bytes).context(WriteOutputSnafu)?;
    if O::ENABLED {
        capture.extend_from_slice(bytes);
    }
    Ok(())
}

/// Decode one URL body (no URL scanning) into `writer`.
#[inline(always)]
fn decode_url_to_writer<
    const KEEP_SPACE: bool,
    const PLUS_AS_SPACE: bool,
    const STRICT: bool,
    W: Write + ?Sized,
    O: Observer,
>(
    url: &[u8],
    writer: &mut W,
    observer: &mut O,
    offset: usize,
) -> Result<bool> {
    let mut capture = Vec::new();
    let len = url.len();

    let Some(mut i) = find_special::<PLUS_AS_SPACE>(url) else {
        emit::<W, O>(writer, &mut capture, url)?;
        return Ok(false);
    };

    if i > 0 {
        emit::<W, O>(writer, &mut capture, &url[..i])?;
    }

    let mut literal_start = i;
    let mut changed = false;
    let mut decoded_buf = [0u8; DECODED_BUF_SIZE];
    let mut decoded_len = 0;

    while i < len {
        let byte = url[i];
        if byte == b'%' {
            if i + 2 < len {
                if let Some(mut decoded) = decode_hex_pair(url[i + 1], url[i + 2]) {
                    if KEEP_SPACE && decoded == b' ' {
                        i += 3;
                        continue;
                    }
                    changed = true;
                    if i > literal_start {
                        if decoded_len > 0 {
                            emit::<W, O>(writer, &mut capture, &decoded_buf[..decoded_len])?;
                            decoded_len = 0;
                        }
                        emit::<W, O>(writer, &mut capture, &url[literal_start..i])?;
                    }
                    // Consecutive escapes share one literal boundary.
                    loop {
                        if decoded_len == DECODED_BUF_SIZE {
                            emit::<W, O>(writer, &mut capture, &decoded_buf)?;
                            decoded_len = 0;
                        }
                        decoded_buf[decoded_len] = decoded;
                        decoded_len += 1;
                        i += 3;
                        if i + 2 >= len || url[i] != b'%' {
                            break;
                        }
                        let Some(next) = decode_hex_pair(url[i + 1], url[i + 2]) else {
                            break;
                        };
                        if KEEP_SPACE && next == b' ' {
                            break;
                        }
                        decoded = next;
                    }
                    literal_start = i;
                    continue;
                }
            }
            if STRICT {
                return Err(Error::InvalidEscape { offset: offset + i });
            }
            i += 1;
        } else if PLUS_AS_SPACE && byte == b'+' {
            changed = true;
            if decoded_len > 0 {
                emit::<W, O>(writer, &mut capture, &decoded_buf[..decoded_len])?;
                decoded_len = 0;
            }
            if i > literal_start {
                emit::<W, O>(writer, &mut capture, &url[literal_start..i])?;
            }
            emit::<W, O>(writer, &mut capture, b" ")?;
            i += 1;
            literal_start = i;
        } else {
            // Flush pending decoded bytes before scanning past literal bytes so the buffer
            // length is not live across the memchr call.
            if decoded_len > 0 {
                emit::<W, O>(writer, &mut capture, &decoded_buf[..decoded_len])?;
                decoded_len = 0;
            }
            match find_special::<PLUS_AS_SPACE>(&url[i..]) {
                Some(off) => i += off,
                None => break,
            }
        }
    }

    if decoded_len > 0 {
        emit::<W, O>(writer, &mut capture, &decoded_buf[..decoded_len])?;
    }
    if literal_start < len {
        emit::<W, O>(writer, &mut capture, &url[literal_start..len])?;
    }

    if O::ENABLED && changed {
        observer.on_change(url, &capture);
    }
    Ok(changed)
}

/// Decode URLs in `input`, writing the result to `writer`. Returns whether anything changed.
pub fn decode_to_writer<W: Write + ?Sized>(
    input: &[u8],
    writer: &mut W,
    options: &DecodeOptions,
) -> Result<bool> {
    let mut observer = NoOpObserver;
    decode_to_writer_with_observer(input, writer, options, &mut observer)
}

/// [`decode_to_writer`] with an [`Observer`] receiving each changed URL.
pub fn decode_to_writer_with_observer<W: Write + ?Sized, O: Observer>(
    input: &[u8],
    writer: &mut W,
    options: &DecodeOptions,
    observer: &mut O,
) -> Result<bool> {
    match (options.space, options.plus_as_space, options.strict) {
        (SpaceMode::Decode, false, false) => {
            decode_to_writer_inner::<false, false, false, W, O>(input, writer, options, observer)
        },
        (SpaceMode::Decode, false, true) => {
            decode_to_writer_inner::<false, false, true, W, O>(input, writer, options, observer)
        },
        (SpaceMode::Decode, true, false) => {
            decode_to_writer_inner::<false, true, false, W, O>(input, writer, options, observer)
        },
        (SpaceMode::Decode, true, true) => {
            decode_to_writer_inner::<false, true, true, W, O>(input, writer, options, observer)
        },
        (SpaceMode::KeepEncoded, false, false) => {
            decode_to_writer_inner::<true, false, false, W, O>(input, writer, options, observer)
        },
        (SpaceMode::KeepEncoded, false, true) => {
            decode_to_writer_inner::<true, false, true, W, O>(input, writer, options, observer)
        },
        (SpaceMode::KeepEncoded, true, false) => {
            decode_to_writer_inner::<true, true, false, W, O>(input, writer, options, observer)
        },
        (SpaceMode::KeepEncoded, true, true) => {
            decode_to_writer_inner::<true, true, true, W, O>(input, writer, options, observer)
        },
    }
}

// Keep the eight option monomorphizations out of every caller's register allocation.
#[inline(never)]
fn decode_to_writer_inner<
    const KEEP_SPACE: bool,
    const PLUS_AS_SPACE: bool,
    const STRICT: bool,
    W: Write + ?Sized,
    O: Observer,
>(
    input: &[u8],
    writer: &mut W,
    options: &DecodeOptions,
    observer: &mut O,
) -> Result<bool> {
    let scanner = options.url.scanner();
    let len = input.len();
    let mut pos = 0;
    let mut changed = false;

    while pos < len {
        let Some(m) = scanner.next_match(input, pos) else {
            writer.write_all(&input[pos..]).context(WriteOutputSnafu)?;
            break;
        };
        if m.start > pos {
            writer
                .write_all(&input[pos..m.start])
                .context(WriteOutputSnafu)?;
        }
        changed |= decode_url_to_writer::<KEEP_SPACE, PLUS_AS_SPACE, STRICT, W, O>(
            &input[m.start..m.valid_end],
            writer,
            observer,
            m.start,
        )?;
        if m.valid_end < m.raw_end {
            writer
                .write_all(&input[m.valid_end..m.raw_end])
                .context(WriteOutputSnafu)?;
        }
        pos = m.raw_end;
    }
    Ok(changed)
}

// ============================================================================
// In-place engine
// ============================================================================

/// Decode URLs in `data` in place. The decoded bytes occupy `data[..outcome.len]`.
///
/// On error (strict mode) the buffer content is unspecified.
pub fn decode_in_place(data: &mut [u8], options: &DecodeOptions) -> Result<InPlaceOutcome> {
    let mut observer = NoOpObserver;
    decode_in_place_with_observer(data, options, &mut observer)
}

/// [`decode_in_place`] with an [`Observer`] receiving each changed URL.
pub fn decode_in_place_with_observer<O: Observer>(
    data: &mut [u8],
    options: &DecodeOptions,
    observer: &mut O,
) -> Result<InPlaceOutcome> {
    match (options.space, options.plus_as_space, options.strict) {
        (SpaceMode::Decode, false, false) => {
            decode_in_place_inner::<false, false, false, O>(data, options, observer)
        },
        (SpaceMode::Decode, false, true) => {
            decode_in_place_inner::<false, false, true, O>(data, options, observer)
        },
        (SpaceMode::Decode, true, false) => {
            decode_in_place_inner::<false, true, false, O>(data, options, observer)
        },
        (SpaceMode::Decode, true, true) => {
            decode_in_place_inner::<false, true, true, O>(data, options, observer)
        },
        (SpaceMode::KeepEncoded, false, false) => {
            decode_in_place_inner::<true, false, false, O>(data, options, observer)
        },
        (SpaceMode::KeepEncoded, false, true) => {
            decode_in_place_inner::<true, false, true, O>(data, options, observer)
        },
        (SpaceMode::KeepEncoded, true, false) => {
            decode_in_place_inner::<true, true, false, O>(data, options, observer)
        },
        (SpaceMode::KeepEncoded, true, true) => {
            decode_in_place_inner::<true, true, true, O>(data, options, observer)
        },
    }
}

fn decode_in_place_inner<
    const KEEP_SPACE: bool,
    const PLUS_AS_SPACE: bool,
    const STRICT: bool,
    O: Observer,
>(
    data: &mut [u8],
    options: &DecodeOptions,
    observer: &mut O,
) -> Result<InPlaceOutcome> {
    let scanner = options.url.scanner();
    let len = data.len();
    let mut r = 0;
    // `pending` is the source start of literal bytes not yet moved to `written`;
    // `written <= pending <= r` keeps decoding writes behind unread source bytes.
    let mut written = 0;
    let mut pending = 0;
    let mut changed = false;

    while r < len {
        let Some(m) = scanner.next_match(data, r) else {
            break
        };

        let mut original = Vec::new();
        if O::ENABLED {
            original.extend_from_slice(&data[m.start..m.valid_end]);
        }
        let url_dst_start = written + (m.start - pending);

        let mut url_changed = false;
        let mut i = m.start;
        while i < m.valid_end {
            let byte = data[i];
            if byte == b'%' {
                if i + 2 < m.valid_end {
                    if let Some(mut decoded) = decode_hex_pair(data[i + 1], data[i + 2]) {
                        if KEEP_SPACE && decoded == b' ' {
                            i += 3;
                            continue;
                        }
                        flush_literal(data, &mut written, &mut pending, i);
                        url_changed = true;
                        // Consecutive escapes have no literal bytes between them.
                        loop {
                            data[written] = decoded;
                            written += 1;
                            pending = i + 3;
                            i += 3;
                            if i + 2 >= m.valid_end || data[i] != b'%' {
                                break;
                            }
                            let Some(next) = decode_hex_pair(data[i + 1], data[i + 2]) else {
                                break;
                            };
                            if KEEP_SPACE && next == b' ' {
                                break;
                            }
                            decoded = next;
                        }
                        continue;
                    }
                }
                if STRICT {
                    return Err(Error::InvalidEscape { offset: i });
                }
                i += 1;
            } else if PLUS_AS_SPACE && byte == b'+' {
                flush_literal(data, &mut written, &mut pending, i);
                data[written] = b' ';
                written += 1;
                pending = i + 1;
                url_changed = true;
                i += 1;
            } else {
                match find_special_range::<PLUS_AS_SPACE>(data, i, m.valid_end) {
                    Some(next) => i = next,
                    None => break,
                }
            }
        }

        if url_changed {
            changed = true;
            if O::ENABLED {
                flush_literal(data, &mut written, &mut pending, m.valid_end);
                observer.on_change(&original, &data[url_dst_start..written]);
            }
        }
        r = m.raw_end;
    }

    flush_literal(data, &mut written, &mut pending, len);
    Ok(InPlaceOutcome {
        len: written,
        changed,
    })
}

/// Move pending literal bytes `*pending..end` down to `*written` unless both cursors coincide.
#[inline(always)]
fn flush_literal(data: &mut [u8], written: &mut usize, pending: &mut usize, end: usize) {
    if end > *pending {
        if *written != *pending {
            data.copy_within(*pending..end, *written);
        }
        *written += end - *pending;
        *pending = end;
    }
}

// ============================================================================
// Buffer / string helpers
// ============================================================================

/// Decode URLs in `input`. Returns [`Cow::Borrowed`] when nothing changed.
pub fn decode_bytes<'a>(input: &'a [u8], options: &DecodeOptions) -> Result<Cow<'a, [u8]>> {
    let mut observer = NoOpObserver;
    decode_bytes_with_observer(input, options, &mut observer)
}

/// [`decode_bytes`] with an [`Observer`] receiving each changed URL.
pub fn decode_bytes_with_observer<'a, O: Observer>(
    input: &'a [u8],
    options: &DecodeOptions,
    observer: &mut O,
) -> Result<Cow<'a, [u8]>> {
    let mut writer = CowWriter::new(input);
    decode_to_writer_with_observer(input, &mut writer, options, observer)?;
    Ok(writer.finish())
}

/// Decode URLs in `input`. Returns [`Cow::Borrowed`] when nothing changed.
pub fn decode_str<'a>(input: &'a str, options: &DecodeOptions) -> Result<Cow<'a, str>> {
    let mut observer = NoOpObserver;
    decode_str_with_observer(input, options, &mut observer)
}

/// [`decode_str`] with an [`Observer`] receiving each changed URL.
pub fn decode_str_with_observer<'a, O: Observer>(
    input: &'a str,
    options: &DecodeOptions,
    observer: &mut O,
) -> Result<Cow<'a, str>> {
    match decode_bytes_with_observer(input.as_bytes(), options, observer)? {
        Cow::Borrowed(_) => Ok(Cow::Borrowed(input)),
        Cow::Owned(bytes) => {
            simdutf8::basic::from_utf8(&bytes).context(InvalidUtf8Snafu)?;
            // SAFETY: `bytes` was just validated as UTF-8.
            Ok(Cow::Owned(unsafe { String::from_utf8_unchecked(bytes) }))
        },
    }
}

/// Decode percent escapes in the whole input without URL scanning.
pub fn decode_percent<'a>(input: &'a [u8], options: &DecodeOptions) -> Result<Cow<'a, [u8]>> {
    let mut writer = CowWriter::new(input);
    decode_percent_to_writer(input, &mut writer, options)?;
    Ok(writer.finish())
}

/// Decode percent escapes in the whole input into `writer`. Returns whether anything changed.
pub fn decode_percent_to_writer<W: Write + ?Sized>(
    input: &[u8],
    writer: &mut W,
    options: &DecodeOptions,
) -> Result<bool> {
    let mut observer = NoOpObserver;
    match (options.space, options.plus_as_space, options.strict) {
        (SpaceMode::Decode, false, false) => decode_url_to_writer::<
            false,
            false,
            false,
            W,
            NoOpObserver,
        >(input, writer, &mut observer, 0),
        (SpaceMode::Decode, false, true) => decode_url_to_writer::<
            false,
            false,
            true,
            W,
            NoOpObserver,
        >(input, writer, &mut observer, 0),
        (SpaceMode::Decode, true, false) => decode_url_to_writer::<
            false,
            true,
            false,
            W,
            NoOpObserver,
        >(input, writer, &mut observer, 0),
        (SpaceMode::Decode, true, true) => {
            decode_url_to_writer::<false, true, true, W, NoOpObserver>(
                input,
                writer,
                &mut observer,
                0,
            )
        },
        (SpaceMode::KeepEncoded, false, false) => decode_url_to_writer::<
            true,
            false,
            false,
            W,
            NoOpObserver,
        >(input, writer, &mut observer, 0),
        (SpaceMode::KeepEncoded, false, true) => decode_url_to_writer::<
            true,
            false,
            true,
            W,
            NoOpObserver,
        >(input, writer, &mut observer, 0),
        (SpaceMode::KeepEncoded, true, false) => decode_url_to_writer::<
            true,
            true,
            false,
            W,
            NoOpObserver,
        >(input, writer, &mut observer, 0),
        (SpaceMode::KeepEncoded, true, true) => decode_url_to_writer::<
            true,
            true,
            true,
            W,
            NoOpObserver,
        >(input, writer, &mut observer, 0),
    }
}

// ============================================================================
// Files
// ============================================================================

/// Decode URLs in one file according to `options`.
pub fn decode_file(path: impl AsRef<Path>, options: &FileOptions) -> Result<FileOutcome> {
    let mut observer = NoOpObserver;
    decode_file_with_observer(path, options, &mut observer)
}

/// [`decode_file`] with an [`Observer`] receiving each changed URL.
pub fn decode_file_with_observer<O: Observer>(
    path: impl AsRef<Path>,
    options: &FileOptions,
    observer: &mut O,
) -> Result<FileOutcome> {
    let path = path.as_ref();
    let writable = !options.dry_run && matches!(options.strategy, WriteStrategy::InPlace);
    let Some(input) = open_input(path, writable)? else {
        return Ok(FileOutcome { changed: false });
    };
    let file_len = input.metadata.len();

    if options.dry_run {
        return decode_file_dry(input, file_len, options, observer);
    }
    match options.strategy {
        WriteStrategy::Atomic => decode_file_atomic(path, input, file_len, options, observer),
        WriteStrategy::InPlace => decode_file_in_place(path, input, file_len, options, observer),
    }
}

/// Decode multiple files in parallel. Results are aligned with `paths`.
#[must_use]
pub fn decode_files(paths: &[PathBuf], options: &FileOptions) -> Vec<Result<FileOutcome>> {
    paths
        .par_iter()
        .map(|path| decode_file(path, options))
        .collect()
}

struct OpenedInput {
    file: fs::File,
    metadata: fs::Metadata,
    writable: bool,
}

/// Opens the input once and derives metadata from the handle.
fn open_input(path: &Path, writable: bool) -> Result<Option<OpenedInput>> {
    if writable {
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => return opened(file, true),
            Err(read_write_error) => {
                return match fs::File::open(path) {
                    Ok(file) => {
                        let metadata = file.metadata().context(ReadInputSnafu)?;
                        if metadata.len() == 0 {
                            return Ok(None);
                        }
                        if metadata.len() >= SMALL_FILE_THRESHOLD {
                            return Err(read_write_error).context(OpenInputSnafu { path });
                        }
                        Ok(Some(OpenedInput {
                            file,
                            metadata,
                            writable: false,
                        }))
                    },
                    Err(read_error) => open_error_in_place(path, read_write_error, read_error),
                };
            },
        }
    }
    match fs::File::open(path) {
        Ok(file) => opened(file, false),
        Err(err) => open_error(path, err),
    }
}

fn opened(file: fs::File, writable: bool) -> Result<Option<OpenedInput>> {
    let metadata = file.metadata().context(ReadInputSnafu)?;
    if metadata.len() == 0 {
        return Ok(None);
    }
    Ok(Some(OpenedInput {
        file,
        metadata,
        writable,
    }))
}

/// Preserves the metadata-first error variant and empty-file short circuit when opening fails.
#[cold]
fn open_error(path: &Path, err: io::Error) -> Result<Option<OpenedInput>> {
    let metadata = fs::metadata(path).context(ReadInputSnafu)?;
    let file_len = metadata.len();
    if file_len == 0 {
        return Ok(None);
    }
    if file_len < SMALL_FILE_THRESHOLD {
        Err(err).context(ReadInputSnafu)
    } else {
        Err(err).context(OpenInputSnafu { path })
    }
}

#[cold]
fn open_error_in_place(
    path: &Path,
    read_write_error: io::Error,
    read_error: io::Error,
) -> Result<Option<OpenedInput>> {
    let metadata = fs::metadata(path).context(ReadInputSnafu)?;
    let file_len = metadata.len();
    if file_len == 0 {
        return Ok(None);
    }
    if file_len < SMALL_FILE_THRESHOLD {
        Err(read_error).context(ReadInputSnafu)
    } else {
        Err(read_write_error).context(OpenInputSnafu { path })
    }
}

/// Reads the file through an existing handle without an extra fstat or EOF probe.
fn read_small_file(file: &fs::File, file_len: u64) -> Result<Vec<u8>> {
    // Callers only pass lengths below SMALL_FILE_THRESHOLD.
    #[allow(clippy::cast_possible_truncation)]
    let mut buf = Vec::with_capacity(file_len as usize);
    file.take(file_len)
        .read_to_end(&mut buf)
        .context(ReadInputSnafu)?;
    Ok(buf)
}

fn decode_file_dry<O: Observer>(
    input: OpenedInput,
    file_len: u64,
    options: &FileOptions,
    observer: &mut O,
) -> Result<FileOutcome> {
    let mut sink = io::sink();
    let changed = if file_len < SMALL_FILE_THRESHOLD {
        let buf = read_small_file(&input.file, file_len)?;
        drop(input);
        decode_to_writer_with_observer(&buf, &mut sink, &options.decode, observer)?
    } else {
        let mmap = unsafe {
            MmapOptions::new()
                .map(&input.file)
                .context(ReadInputSnafu)?
        };
        #[cfg(unix)]
        let _ = mmap.advise(memmap2::Advice::Sequential);
        decode_to_writer_with_observer(&mmap, &mut sink, &options.decode, observer)?
    };
    Ok(FileOutcome { changed })
}

fn decode_file_atomic<O: Observer>(
    path: &Path,
    input: OpenedInput,
    file_len: u64,
    options: &FileOptions,
    observer: &mut O,
) -> Result<FileOutcome> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let OpenedInput { file, metadata, .. } = input;

    if file_len < SMALL_FILE_THRESHOLD {
        let mut buf = read_small_file(&file, file_len)?;
        drop(file);
        let outcome = decode_in_place_with_observer(&mut buf, &options.decode, observer)?;
        if outcome.changed {
            buf.truncate(outcome.len);
            let mut temp_file =
                NamedTempFile::new_in(parent).context(CreateTempSnafu { dir: parent })?;
            temp_file.write_all(&buf).context(WriteOutputSnafu)?;
            temp_file.flush().context(WriteOutputSnafu)?;
            // No fsync before persist: per-file sync_all costs ~40% small-file
            // throughput. rename is atomic; the tool is idempotent (re-run recovers).
            let _ = temp_file.as_file().set_permissions(metadata.permissions());
            temp_file.persist(path).context(PersistTempSnafu { path })?;
        }
        return Ok(FileOutcome {
            changed: outcome.changed,
        });
    }

    let mmap = unsafe { MmapOptions::new().map(&file).context(ReadInputSnafu)? };
    #[cfg(unix)]
    let _ = mmap.advise(memmap2::Advice::Sequential);

    let mut temp_file = NamedTempFile::new_in(parent).context(CreateTempSnafu { dir: parent })?;
    let changed = {
        let mut buf_writer = BufWriter::with_capacity(IO_BUF_SIZE, &mut temp_file);
        let changed =
            decode_to_writer_with_observer(&mmap, &mut buf_writer, &options.decode, observer)?;
        buf_writer.flush().context(WriteOutputSnafu)?;
        changed
    };
    drop(mmap);
    drop(file);

    if changed {
        // No fsync: see small-file path above.
        let _ = temp_file.as_file().set_permissions(metadata.permissions());
        temp_file.persist(path).context(PersistTempSnafu { path })?;
    }
    Ok(FileOutcome { changed })
}

fn decode_file_in_place<O: Observer>(
    path: &Path,
    input: OpenedInput,
    file_len: u64,
    options: &FileOptions,
    observer: &mut O,
) -> Result<FileOutcome> {
    let OpenedInput { file, writable, .. } = input;

    if file_len < SMALL_FILE_THRESHOLD {
        let mut buf = read_small_file(&file, file_len)?;
        let outcome = decode_in_place_with_observer(&mut buf, &options.decode, observer)?;
        if outcome.changed {
            if writable {
                let mut writer = &file;
                writer
                    .seek(SeekFrom::Start(0))
                    .context(WriteBackSnafu { path })?;
                writer
                    .write_all(&buf[..outcome.len])
                    .context(WriteBackSnafu { path })?;
                file.set_len(outcome.len as u64)
                    .context(WriteBackSnafu { path })?;
            } else {
                drop(file);
                let write_file = OpenOptions::new()
                    .write(true)
                    .open(path)
                    .context(OpenInputSnafu { path })?;
                (&write_file)
                    .write_all(&buf[..outcome.len])
                    .context(WriteBackSnafu { path })?;
                write_file
                    .set_len(outcome.len as u64)
                    .context(WriteBackSnafu { path })?;
            }
        }
        return Ok(FileOutcome {
            changed: outcome.changed,
        });
    }

    let mut mmap = unsafe { MmapOptions::new().map_mut(&file).context(ReadInputSnafu)? };
    #[cfg(unix)]
    let _ = mmap.advise(memmap2::Advice::Sequential);

    let outcome = decode_in_place_with_observer(&mut mmap, &options.decode, observer)?;
    if outcome.changed {
        mmap.flush().context(WriteOutputSnafu)?;
        drop(mmap);
        file.set_len(outcome.len as u64).context(WriteOutputSnafu)?;
    }
    Ok(FileOutcome {
        changed: outcome.changed,
    })
}

#[cfg(test)]
mod tests {
    use tempfile::NamedTempFile;

    use super::*;

    fn default_options() -> DecodeOptions {
        DecodeOptions::new()
    }

    #[test]
    fn test_basic() {
        let opts = default_options();
        assert_eq!(
            decode_str(
                "https://www.baidu.com/s?ie=UTF-8&wd=%E5%A4%A9%E6%B0%94",
                &opts
            )
            .unwrap(),
            "https://www.baidu.com/s?ie=UTF-8&wd=天气"
        );
        // trailing punctuation stays outside the URL
        assert_eq!(
            decode_str(
                "(https://www.baidu.com/s?ie=UTF-8&wd=%E5%A4%A9%E6%B0%94)",
                &opts
            )
            .unwrap(),
            "(https://www.baidu.com/s?ie=UTF-8&wd=天气)"
        );
        // unchanged input stays borrowed
        assert!(matches!(
            decode_str("https://osu.ppy.sh", &opts).unwrap(),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn test_space_modes() {
        let input = "https://osu.ppy.sh/beatmapsets?q=malody%204k%20extra%20dan%20v3%E4%B8%AD";
        let decoded = decode_str(input, &DecodeOptions::new()).unwrap();
        assert_eq!(
            decoded,
            "https://osu.ppy.sh/beatmapsets?q=malody 4k extra dan v3中"
        );

        let keep = DecodeOptions::new().with_space(SpaceMode::KeepEncoded);
        let decoded = decode_str(input, &keep).unwrap();
        assert_eq!(
            decoded,
            "https://osu.ppy.sh/beatmapsets?q=malody%204k%20extra%20dan%20v3中"
        );
    }

    #[test]
    fn test_plus_as_space() {
        let input = "https://a.com/?q=hello+world%21";
        let opts = DecodeOptions::new().with_plus_as_space(true);
        assert_eq!(
            decode_str(input, &opts).unwrap(),
            "https://a.com/?q=hello world!"
        );

        // length can stay equal while content changed
        let mut buf = input.as_bytes().to_vec();
        let out = decode_in_place(&mut buf, &opts).unwrap();
        assert!(out.changed);
        assert_eq!(&buf[..out.len], b"https://a.com/?q=hello world!");
    }

    #[test]
    fn test_plus_after_escape() {
        let input = "https://a.com/%41+%42";
        let expected = "https://a.com/A B";
        let opts = DecodeOptions::new().with_plus_as_space(true);

        assert_eq!(decode_str(input, &opts).unwrap(), expected);
        assert_eq!(decode_percent(b"%41+%42", &opts).unwrap().as_ref(), b"A B");

        let mut buf = input.as_bytes().to_vec();
        let out = decode_in_place(&mut buf, &opts).unwrap();
        assert_eq!(&buf[..out.len], expected.as_bytes());

        let mut out = Vec::new();
        assert!(decode_to_writer(input.as_bytes(), &mut out, &opts).unwrap());
        assert_eq!(out, expected.as_bytes());
    }

    #[test]
    fn test_strict() {
        let opts = DecodeOptions::new().with_strict(true);
        let err = decode_str("https://a.com/%ZZ", &opts).unwrap_err();
        assert!(matches!(err, Error::InvalidEscape { .. }));

        // lenient by default
        assert_eq!(
            decode_str("https://a.com/%ZZ", &DecodeOptions::new()).unwrap(),
            "https://a.com/%ZZ"
        );

        let mut buf = b"https://a.com/%ZZ".to_vec();
        assert!(decode_in_place(&mut buf, &opts).is_err());
    }

    #[test]
    fn test_percent() {
        let opts = DecodeOptions::new();
        assert_eq!(
            decode_percent(b"a%20b%E5%A4%A9%E6%B0%94", &opts)
                .unwrap()
                .as_ref(),
            "a b天气".as_bytes()
        );
        assert!(matches!(
            decode_percent(b"plain", &opts).unwrap(),
            Cow::Borrowed(_)
        ));

        let opts = DecodeOptions::new()
            .with_plus_as_space(true)
            .with_space(SpaceMode::KeepEncoded);
        assert_eq!(
            decode_percent(b"a%20b+c", &opts).unwrap().as_ref(),
            b"a%20b c"
        );
    }

    #[test]
    fn test_escape_runs_and_kept_space() {
        let input = "x https://a.com/%41%42%20%43%44 y https://b.com/%E5%A4%A9";
        let expected = "x https://a.com/AB%20CD y https://b.com/天";
        let opts = DecodeOptions::new().with_space(SpaceMode::KeepEncoded);
        assert_eq!(decode_str(input, &opts).unwrap(), expected);

        let mut buf = input.as_bytes().to_vec();
        let outcome = decode_in_place(&mut buf, &opts).unwrap();
        assert!(outcome.changed);
        assert_eq!(std::str::from_utf8(&buf[..outcome.len]).unwrap(), expected);
    }

    #[test]
    fn test_observer_spans_and_unescaped_url() {
        #[derive(Default)]
        struct Collect(Vec<(Vec<u8>, Vec<u8>)>);
        impl Observer for Collect {
            fn on_change(&mut self, original: &[u8], decoded: &[u8]) {
                self.0.push((original.to_vec(), decoded.to_vec()));
            }
        }

        let input = "https://a.com/%41tail mid https://b.com/plain https://c.com/%41%20tail";
        let expected = "https://a.com/Atail mid https://b.com/plain https://c.com/A tail";
        let opts = DecodeOptions::new();

        let mut observer = Collect::default();
        assert_eq!(
            decode_str_with_observer(input, &opts, &mut observer).unwrap(),
            expected
        );
        let writer_pairs = std::mem::take(&mut observer.0);

        let mut buf = input.as_bytes().to_vec();
        let outcome = decode_in_place_with_observer(&mut buf, &opts, &mut observer).unwrap();
        assert!(outcome.changed);
        assert_eq!(std::str::from_utf8(&buf[..outcome.len]).unwrap(), expected);
        assert_eq!(observer.0, writer_pairs);
        assert_eq!(writer_pairs.len(), 2);
        assert_eq!(writer_pairs[0].0, b"https://a.com/%41tail");
        assert_eq!(writer_pairs[0].1, b"https://a.com/Atail");
        assert_eq!(writer_pairs[1].0, b"https://c.com/%41%20tail");
        assert_eq!(writer_pairs[1].1, b"https://c.com/A tail");
    }

    #[test]
    fn test_strict_offset_after_previous_url() {
        let input = b"http://a.com/%41 plus http://b.com/%ZZ";
        let expected_offset = input.windows(3).position(|w| w == b"%ZZ").unwrap();
        let opts = DecodeOptions::new().with_strict(true);

        let mut buf = input.to_vec();
        let err = decode_in_place(&mut buf, &opts).unwrap_err();
        assert!(matches!(err, Error::InvalidEscape { offset } if offset == expected_offset));

        let mut out = Vec::new();
        let err = decode_to_writer(input, &mut out, &opts).unwrap_err();
        assert!(matches!(err, Error::InvalidEscape { offset } if offset == expected_offset));
    }

    #[test]
    fn test_custom_url_rule() {
        let opts = DecodeOptions::new().with_url(UrlRule::http().with_prefixes(["ftp://"]));
        assert_eq!(
            decode_str("ftp://a.com/%E5%A4%A9 and http://b.com/%E5%A4%A9", &opts).unwrap(),
            "ftp://a.com/天 and http://b.com/%E5%A4%A9"
        );

        let opts =
            DecodeOptions::new().with_url(UrlRule::http().with_prefixes(Vec::<String>::new()));
        assert!(matches!(
            decode_str("http://a.com/%E5%A4%A9", &opts).unwrap(),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn test_observer() {
        #[derive(Default)]
        struct Collect(Vec<(Vec<u8>, Vec<u8>)>);
        impl Observer for Collect {
            fn on_change(&mut self, original: &[u8], decoded: &[u8]) {
                self.0.push((original.to_vec(), decoded.to_vec()));
            }
        }

        let opts = DecodeOptions::new();
        let mut observer = Collect::default();
        let input = "x https://a.com/%E5%A4%A9 y https://b.com/%20 z";
        decode_str_with_observer(input, &opts, &mut observer).unwrap();
        assert_eq!(observer.0, vec![
            (
                b"https://a.com/%E5%A4%A9".to_vec(),
                "https://a.com/天".as_bytes().to_vec()
            ),
            (b"https://b.com/%20".to_vec(), b"https://b.com/ ".to_vec()),
        ]);

        let mut buf = input.as_bytes().to_vec();
        let mut observer = Collect::default();
        let out = decode_in_place_with_observer(&mut buf, &opts, &mut observer).unwrap();
        assert_eq!(
            &buf[..out.len],
            "x https://a.com/天 y https://b.com/  z".as_bytes()
        );
        assert_eq!(observer.0.len(), 2);
    }

    #[test]
    fn test_writer() {
        let input = b"x https://a.com/%E5%A4%A9 y";
        let mut out = Vec::new();
        let changed = decode_to_writer(input, &mut out, &DecodeOptions::new()).unwrap();
        assert!(changed);
        assert_eq!(out, "x https://a.com/天 y".as_bytes());

        let mut out = Vec::new();
        let changed = decode_to_writer(b"nothing here", &mut out, &DecodeOptions::new()).unwrap();
        assert!(!changed);
        assert_eq!(out, b"nothing here");
    }

    #[test]
    fn test_long_url() {
        let opts = default_options();
        let mut url = "https://www.baidu.com/s?ie=UTF-8&wd=%E5%A4%A9%E6%B0%94".to_string();
        for _ in 0..10000 {
            url.push_str("%20");
        }
        assert_eq!(
            decode_str(&url, &opts).unwrap(),
            "https://www.baidu.com/s?ie=UTF-8&wd=天气".to_string() + " ".repeat(10000).as_str()
        );

        let base = "a".repeat(60000);
        assert_eq!(
            decode_str(&(base.clone() + &url), &opts).unwrap(),
            (base + "https://www.baidu.com/s?ie=UTF-8&wd=天气") + " ".repeat(10000).as_str()
        );
    }

    #[test]
    fn test_decode_file() {
        let temp = NamedTempFile::new().unwrap();
        let t1 = temp.into_temp_path();
        let test_str = "xxxxhttps://www.baidu.com/s?ie=UTF-8&wd=%E5%A4%A9%E6%B0%94xxxx";
        fs::write(&t1, test_str).unwrap();

        let outcome = decode_file(&t1, &FileOptions::new()).unwrap();
        assert!(outcome.changed);
        assert_eq!(
            fs::read_to_string(t1).unwrap(),
            "xxxxhttps://www.baidu.com/s?ie=UTF-8&wd=天气xxxx"
        );
    }

    #[test]
    fn test_decode_file_strategies() {
        for strategy in [WriteStrategy::Atomic, WriteStrategy::InPlace] {
            let temp = NamedTempFile::new().unwrap();
            let t1 = temp.into_temp_path();
            let test_str = "prefix https://a.com/%E5%A4%A9%E6%B0%94 suffix";
            fs::write(&t1, test_str).unwrap();

            let opts = FileOptions::new().with_strategy(strategy);
            let outcome = decode_file(&t1, &opts).unwrap();
            assert!(outcome.changed);
            assert_eq!(
                fs::read_to_string(&t1).unwrap(),
                "prefix https://a.com/天气 suffix"
            );

            // second run is a no-op
            let outcome = decode_file(&t1, &opts).unwrap();
            assert!(!outcome.changed);
        }
    }

    #[test]
    fn test_decode_file_dry_run() {
        let temp = NamedTempFile::new().unwrap();
        let t1 = temp.into_temp_path();
        let test_str = "https://www.baidu.com/s?ie=UTF-8&wd=%E5%A4%A9%E6%B0%94";
        fs::write(&t1, test_str).unwrap();

        let opts = FileOptions::new().with_dry_run(true);
        let outcome = decode_file(&t1, &opts).unwrap();
        assert!(outcome.changed);
        assert_eq!(fs::read_to_string(&t1).unwrap(), test_str);
    }

    #[test]
    fn test_decode_file_large() {
        for strategy in [WriteStrategy::Atomic, WriteStrategy::InPlace] {
            let temp = NamedTempFile::new().unwrap();
            let t1 = temp.into_temp_path();
            let chunk = "prefix text https://a.com/%E5%A4%A9%E6%B0%94 suffix\n";
            let content = chunk.repeat(12000);
            assert!(content.len() as u64 > SMALL_FILE_THRESHOLD);
            fs::write(&t1, &content).unwrap();

            let opts = FileOptions::new().with_strategy(strategy);
            let outcome = decode_file(&t1, &opts).unwrap();
            assert!(outcome.changed);

            let expected = "prefix text https://a.com/天气 suffix\n".repeat(12000);
            assert_eq!(fs::read_to_string(t1).unwrap(), expected);
        }
    }

    #[test]
    fn test_decode_file_large_dry_run() {
        let temp = NamedTempFile::new().unwrap();
        let t1 = temp.into_temp_path();
        let chunk = "prefix text https://a.com/%E5%A4%A9%E6%B0%94 suffix\n";
        let content = chunk.repeat(12000);
        assert!(content.len() as u64 > SMALL_FILE_THRESHOLD);
        fs::write(&t1, &content).unwrap();

        let opts = FileOptions::new().with_dry_run(true);
        let outcome = decode_file(&t1, &opts).unwrap();
        assert!(outcome.changed);
        assert_eq!(fs::read_to_string(t1).unwrap(), content);
    }

    #[test]
    fn test_decode_file_equal_length_change() {
        let input = "https://a.com/?q=hello+world";
        let expected = "https://a.com/?q=hello world";
        assert_eq!(input.len(), expected.len());
        let base = FileOptions::new().with_decode(DecodeOptions::new().with_plus_as_space(true));

        let temp = NamedTempFile::new().unwrap();
        let t1 = temp.into_temp_path();
        fs::write(&t1, input).unwrap();
        let outcome = decode_file(&t1, &base.clone().with_dry_run(true)).unwrap();
        assert!(outcome.changed);
        assert_eq!(fs::read_to_string(&t1).unwrap(), input);

        for strategy in [WriteStrategy::Atomic, WriteStrategy::InPlace] {
            let temp = NamedTempFile::new().unwrap();
            let t1 = temp.into_temp_path();
            fs::write(&t1, input).unwrap();
            let options = base.clone().with_strategy(strategy);
            let outcome = decode_file(&t1, &options).unwrap();
            assert!(outcome.changed);
            assert_eq!(fs::read_to_string(&t1).unwrap(), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_decode_file_atomic_preserves_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let temp = NamedTempFile::new().unwrap();
        let t1 = temp.into_temp_path();
        fs::write(&t1, "https://a.com/%E5%A4%A9").unwrap();
        fs::set_permissions(&t1, fs::Permissions::from_mode(0o640)).unwrap();

        let outcome = decode_file(&t1, &FileOptions::new()).unwrap();
        assert!(outcome.changed);
        assert_eq!(
            fs::metadata(&t1).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[test]
    fn test_decode_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, "https://a.com/%E5%A4%A9").unwrap();
        fs::write(&b, "https://b.com/%E5%A4%A9").unwrap();

        let results = decode_files(&[a.clone(), b.clone()], &FileOptions::new());
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| r.as_ref().unwrap().changed));
        assert_eq!(fs::read_to_string(&a).unwrap(), "https://a.com/天");
        assert_eq!(fs::read_to_string(&b).unwrap(), "https://b.com/天");
    }
}
