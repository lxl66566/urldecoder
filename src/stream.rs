use std::io::{Read, Write};

use snafu::ResultExt;

use crate::{
    error::{ReadInputSnafu, Result},
    options::{DecodeOptions, UrlScanner},
};

const READ_BUF_SIZE: usize = 64 * 1024;

#[derive(Clone, Copy)]
enum Carry {
    /// `pending` is empty or ends in a partial URL prefix; rescan it from the start on the next
    /// push.
    Scan,
    /// `pending` starts with an open URL; all bytes after its prefix are valid URL body bytes.
    OpenUrl,
}

enum ScanResult {
    /// An open URL starts at `cut`.
    Open { cut: usize },
    /// All bytes before `cut` are safe; the tail is empty or a partial URL prefix.
    Partial { cut: usize },
}

/// Incremental decoder for URL-containing byte streams.
///
/// Bytes that may still belong to a URL (an open URL body or a partial URL prefix) stay buffered
/// until the next chunk or [`finish`](Self::finish), so URLs split across reads decode exactly as
/// they do in one piece. Memory is bounded by the longest single URL in the stream.
pub struct StreamDecoder {
    options: DecodeOptions,
    pending: Vec<u8>,
    changed: bool,
    carry: Carry,
}

impl StreamDecoder {
    /// Create a decoder using `options`.
    #[must_use]
    pub fn new(options: DecodeOptions) -> Self {
        Self {
            options,
            pending: Vec::new(),
            changed: false,
            carry: Carry::Scan,
        }
    }

    /// Feed one chunk and write output that further input cannot change.
    pub fn push<W: Write + ?Sized>(&mut self, chunk: &[u8], writer: &mut W) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let old_len = self.pending.len();
        self.pending.extend_from_slice(chunk);
        let new_len = self.pending.len();
        let scanner = self.options.url.scanner();
        let (cut, next_carry) = match self.carry {
            Carry::OpenUrl => {
                let raw_end = scanner.scan_url_body(&self.pending, old_len);
                if raw_end == new_len {
                    return Ok(());
                }
                match scan_from(&scanner, &self.pending, raw_end) {
                    ScanResult::Open { cut } => (cut, Carry::OpenUrl),
                    ScanResult::Partial { cut } => (cut, Carry::Scan),
                }
            },
            Carry::Scan => match scan_from(&scanner, &self.pending, 0) {
                ScanResult::Open { cut } => (cut, Carry::OpenUrl),
                ScanResult::Partial { cut } => (cut, Carry::Scan),
            },
        };
        if cut == 0 {
            self.carry = next_carry;
            return Ok(());
        }
        match crate::decode_to_writer(&self.pending[..cut], writer, &self.options) {
            Ok(changed) => {
                self.changed |= changed;
                self.consume_prefix(cut);
                self.carry = if cut == new_len { Carry::Scan } else { next_carry };
                Ok(())
            },
            Err(err) => {
                self.carry = Carry::Scan;
                Err(err)
            },
        }
    }

    /// Flush remaining bytes and report whether the whole stream changed.
    pub fn finish<W: Write + ?Sized>(mut self, writer: &mut W) -> Result<bool> {
        if !self.pending.is_empty() {
            self.changed |= crate::decode_to_writer(&self.pending, writer, &self.options)?;
            self.pending.clear();
        }
        Ok(self.changed)
    }

    fn consume_prefix(&mut self, cut: usize) {
        let len = self.pending.len();
        if cut == len {
            self.pending.clear();
        } else {
            self.pending.copy_within(cut.., 0);
            self.pending.truncate(len - cut);
        }
    }
}

fn scan_from(scanner: &UrlScanner<'_>, pending: &[u8], mut pos: usize) -> ScanResult {
    while pos < pending.len() {
        match scanner.next_match(pending, pos) {
            Some(m) => {
                // An open URL may still grow or pull trailing bytes into its suffix.
                if m.raw_end == pending.len() {
                    return ScanResult::Open { cut: m.start };
                }
                pos = m.raw_end;
            },
            None => break,
        }
    }
    let hold = scanner.partial_prefix_len(&pending[pos..]);
    ScanResult::Partial {
        cut: pending.len() - hold,
    }
}

/// Decode URLs while streaming from `reader` into `writer`. Returns whether anything changed.
pub fn decode_reader<R: Read + ?Sized, W: Write + ?Sized>(
    reader: &mut R,
    writer: &mut W,
    options: &DecodeOptions,
) -> Result<bool> {
    let mut decoder = StreamDecoder::new(options.clone());
    let mut buf = vec![0u8; READ_BUF_SIZE];
    loop {
        let n = reader.read(&mut buf).context(ReadInputSnafu)?;
        if n == 0 {
            break;
        }
        decoder.push(&buf[..n], writer)?;
    }
    decoder.finish(writer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CharSet, UrlRule, decode_bytes};

    const SAMPLE: &[u8] =
        b"a http://a.com/%E5%A4%A9 b https://b.com/%20%21) tail https://c.com/x%25y http no url";

    fn decode_chunked(input: &[u8], options: &DecodeOptions, chunk_size: usize) -> (Vec<u8>, bool) {
        let mut decoder = StreamDecoder::new(options.clone());
        let mut out = Vec::new();
        let mut changed = false;
        for chunk in input.chunks(chunk_size) {
            decoder.push(chunk, &mut out).unwrap();
        }
        changed |= decoder.finish(&mut out).unwrap();
        (out, changed)
    }

    #[test]
    fn chunked_matches_whole() {
        let options = DecodeOptions::new();
        let expected = decode_bytes(SAMPLE, &options).unwrap();
        assert_eq!(
            expected.as_ref(),
            "a http://a.com/天 b https://b.com/ !) tail https://c.com/x%y http no url".as_bytes()
        );

        for chunk_size in [1, 2, 3, 5, 7, 13, 64] {
            let (out, changed) = decode_chunked(SAMPLE, &options, chunk_size);
            assert_eq!(out, expected.as_ref(), "chunk size {chunk_size}");
            assert!(changed);
        }
    }

    #[test]
    fn custom_rule_chunked_matches_whole() {
        let custom_prefix =
            DecodeOptions::new().with_url(UrlRule::http().with_prefixes(["ftp://"]));
        let input = b"a ftp://x.com/%E5%A4%A9 and https://y.com/%20) tail";
        let expected = decode_bytes(input, &custom_prefix).unwrap();
        for chunk_size in [1, 2, 3, 5, 7, 13, 64] {
            let (out, _) = decode_chunked(input, &custom_prefix, chunk_size);
            assert_eq!(out, expected.as_ref(), "chunk size {chunk_size}");
        }

        let custom_chars = DecodeOptions::new().with_url(
            UrlRule::http()
                .with_url_chars(CharSet::DEFAULT_URL.union(CharSet::from_bytes(b"[]")))
                .with_url_end_chars(CharSet::DEFAULT_URL_END.union(CharSet::from_bytes(b"]"))),
        );
        let input = b"https://a.com/[%E5%A4%A9] tail https://b.com/%20]";
        let expected = decode_bytes(input, &custom_chars).unwrap();
        for chunk_size in [1, 2, 3, 5, 7, 13, 64] {
            let (out, _) = decode_chunked(input, &custom_chars, chunk_size);
            assert_eq!(out, expected.as_ref(), "chunk size {chunk_size}");
        }
    }

    #[test]
    fn empty_chunks_keep_state() {
        let options = DecodeOptions::new();
        let mut decoder = StreamDecoder::new(options.clone());
        let mut out = Vec::new();
        for chunk in SAMPLE.chunks(7) {
            decoder.push(&[], &mut out).unwrap();
            decoder.push(chunk, &mut out).unwrap();
            decoder.push(&[], &mut out).unwrap();
        }
        assert!(decoder.finish(&mut out).unwrap());
        assert_eq!(out, decode_bytes(SAMPLE, &options).unwrap().as_ref());
    }

    #[test]
    fn unchunked_unchanged_is_not_changed() {
        let options = DecodeOptions::new();
        let mut decoder = StreamDecoder::new(options);
        let mut out = Vec::new();
        decoder.push(b"no urls here", &mut out).unwrap();
        assert!(!decoder.finish(&mut out).unwrap());
        assert_eq!(out, b"no urls here");
    }

    #[test]
    fn decode_reader_roundtrip() {
        let options = DecodeOptions::new();
        let mut reader = io::Cursor::new(SAMPLE);
        let mut out = Vec::new();
        let changed = decode_reader(&mut reader, &mut out, &options).unwrap();
        assert!(changed);
        assert_eq!(out, decode_bytes(SAMPLE, &options).unwrap().as_ref());
    }

    use std::io;
}
