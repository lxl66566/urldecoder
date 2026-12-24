use std::io::{Read, Write};

use snafu::ResultExt;

use crate::{
    error::{ReadInputSnafu, Result},
    options::DecodeOptions,
};

const READ_BUF_SIZE: usize = 64 * 1024;

/// Incremental decoder for URL-containing byte streams.
///
/// Bytes that may still belong to a URL (an open URL body or a partial URL prefix) stay buffered
/// until the next chunk or [`finish`](Self::finish), so URLs split across reads decode exactly as
/// they do in one piece. Memory is bounded by the longest single URL in the stream.
pub struct StreamDecoder {
    options: DecodeOptions,
    pending: Vec<u8>,
    changed: bool,
}

impl StreamDecoder {
    /// Create a decoder using `options`.
    #[must_use]
    pub fn new(options: DecodeOptions) -> Self {
        Self {
            options,
            pending: Vec::new(),
            changed: false,
        }
    }

    /// Feed one chunk and write output that further input cannot change.
    pub fn push<W: Write + ?Sized>(&mut self, chunk: &[u8], writer: &mut W) -> Result<()> {
        self.pending.extend_from_slice(chunk);
        let cut = self.safe_cut();
        if cut > 0 {
            self.changed |= crate::decode_to_writer(&self.pending[..cut], writer, &self.options)?;
            self.pending.drain(..cut);
        }
        Ok(())
    }

    /// Flush remaining bytes and report whether the whole stream changed.
    pub fn finish<W: Write + ?Sized>(mut self, writer: &mut W) -> Result<bool> {
        if !self.pending.is_empty() {
            self.changed |= crate::decode_to_writer(&self.pending, writer, &self.options)?;
            self.pending.clear();
        }
        Ok(self.changed)
    }

    /// Length of the prefix of `pending` that no future byte can change.
    fn safe_cut(&self) -> usize {
        let pending = &self.pending;
        let scanner = self.options.url.scanner();
        let mut pos = 0;
        while pos < pending.len() {
            match scanner.next_match(pending, pos) {
                Some(m) => {
                    // An open URL may still grow or pull trailing bytes into its suffix.
                    if m.raw_end == pending.len() {
                        return m.start;
                    }
                    pos = m.raw_end;
                },
                None => break,
            }
        }
        let hold = self.options.url.partial_prefix_len(&pending[pos..]);
        pending.len() - hold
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
    use crate::decode_bytes;

    const SAMPLE: &[u8] =
        b"a http://a.com/%E5%A4%A9 b https://b.com/%20%21) tail https://c.com/x%25y http no url";

    #[test]
    fn chunked_matches_whole() {
        let options = DecodeOptions::new();
        let expected = decode_bytes(SAMPLE, &options).unwrap();
        assert_eq!(
            expected.as_ref(),
            "a http://a.com/天 b https://b.com/ !) tail https://c.com/x%y http no url".as_bytes()
        );

        for chunk_size in [1, 2, 3, 5, 7, 13, 64] {
            let mut decoder = StreamDecoder::new(options.clone());
            let mut out = Vec::new();
            let mut changed = false;
            for chunk in SAMPLE.chunks(chunk_size) {
                decoder.push(chunk, &mut out).unwrap();
            }
            changed |= decoder.finish(&mut out).unwrap();
            assert_eq!(out, expected.as_ref(), "chunk size {chunk_size}");
            assert!(changed);
        }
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
