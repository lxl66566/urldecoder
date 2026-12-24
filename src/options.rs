use std::{fmt, sync::Arc};

use memchr::{memchr, memmem::Finder};

/// ASCII character bitmap used for fast URL scanning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharSet([u32; 8]);

const fn alnum_set() -> CharSet {
    let mut set = CharSet::empty();
    let mut c = b'0';
    while c <= b'9' {
        let idx = c as usize;
        set.0[idx >> 5] |= 1u32 << (idx & 31);
        c += 1;
    }
    let mut c = b'A';
    while c <= b'Z' {
        let idx = c as usize;
        set.0[idx >> 5] |= 1u32 << (idx & 31);
        c += 1;
    }
    let mut c = b'a';
    while c <= b'z' {
        let idx = c as usize;
        set.0[idx >> 5] |= 1u32 << (idx & 31);
        c += 1;
    }
    set
}

impl CharSet {
    /// ASCII digits, uppercase and lowercase letters.
    pub const ALNUM: Self = alnum_set();
    /// Default characters allowed inside a URL body: alphanumerics plus `-+&@#/%?=~_|!:,.;`.
    pub const DEFAULT_URL: Self = Self::ALNUM.union(Self::from_bytes(b"-+&@#/%?=~_|!:,.;"));
    /// Default characters allowed as the last byte of a URL: alphanumerics plus `-+&@#/%=~_|`.
    pub const DEFAULT_URL_END: Self = Self::ALNUM.union(Self::from_bytes(b"-+&@#/%=~_|"));

    /// Empty set.
    #[must_use]
    pub const fn empty() -> Self {
        Self([0; 8])
    }

    /// Set containing the given bytes.
    #[must_use]
    pub const fn from_bytes(symbols: &[u8]) -> Self {
        let mut set = Self::empty();
        let mut i = 0;
        while i < symbols.len() {
            let idx = symbols[i] as usize;
            set.0[idx >> 5] |= 1u32 << (idx & 31);
            i += 1;
        }
        set
    }

    /// Set union.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        let mut out = [0u32; 8];
        let mut i = 0;
        while i < 8 {
            out[i] = self.0[i] | other.0[i];
            i += 1;
        }
        Self(out)
    }

    /// Insert `byte` into the set.
    pub fn insert(&mut self, byte: u8) {
        let idx = byte as usize;
        self.0[idx >> 5] |= 1u32 << (idx & 31);
    }

    /// Whether `byte` is in the set.
    #[inline(always)]
    #[must_use]
    pub fn contains(&self, byte: u8) -> bool {
        let idx = byte as usize;
        // SAFETY: `byte` is a u8, so `idx >> 5` is at most 7.
        (unsafe { *self.0.get_unchecked(idx >> 5) } >> (idx & 31)) & 1 == 1
    }

    const fn bit(&self, byte: u8) -> bool {
        let idx = byte as usize;
        (self.0[idx >> 5] >> (idx & 31)) & 1 == 1
    }
}

const fn scan_table(set: CharSet) -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut i = 0;
    let mut byte = 0u8;
    loop {
        table[i] = set.bit(byte) as u8;
        if byte == u8::MAX {
            break;
        }
        byte += 1;
        i += 1;
    }
    table
}

const DEFAULT_URL_TABLE: [u8; 256] = scan_table(CharSet::DEFAULT_URL);
const DEFAULT_URL_END_TABLE: [u8; 256] = scan_table(CharSet::DEFAULT_URL_END);

#[inline(always)]
fn table_entry(table: &[u8; 256], byte: u8) -> u8 {
    // SAFETY: `byte` is a u8, so its index is below 256.
    unsafe { *table.get_unchecked(byte as usize) }
}

#[inline(always)]
fn scan_chars(table: &[u8; 256], input: &[u8], mut i: usize) -> usize {
    let len = input.len();
    while i + 8 <= len {
        let bytes = &input[i..i + 8];
        let lo = table_entry(table, bytes[0]) & table_entry(table, bytes[1]);
        let mid = table_entry(table, bytes[2]) & table_entry(table, bytes[3]);
        let hi = table_entry(table, bytes[4]) & table_entry(table, bytes[5]);
        let top = table_entry(table, bytes[6]) & table_entry(table, bytes[7]);
        if (lo & mid & hi & top) == 0 {
            break;
        }
        i += 8;
    }
    while i < len && table_entry(table, input[i]) != 0 {
        i += 1;
    }
    i
}

/// How to recognize URLs inside text.
#[derive(Clone)]
pub struct UrlRule {
    prefixes: Prefixes,
    /// Bytes allowed inside a URL body.
    pub url_chars: CharSet,
    /// Bytes allowed as the last byte of a URL; trailing bytes outside this set are kept as
    /// suffix.
    pub url_end_chars: CharSet,
}

#[derive(Clone)]
enum Prefixes {
    Http { http: bool, https: bool },
    Custom(Arc<[CustomPrefix]>),
}

#[derive(Clone)]
struct CustomPrefix {
    bytes: Arc<[u8]>,
    finder: Finder<'static>,
}

impl fmt::Debug for UrlRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UrlRule")
            .field("prefixes", &self.prefix_bytes())
            .field("url_chars", &self.url_chars)
            .field("url_end_chars", &self.url_end_chars)
            .finish()
    }
}

pub(crate) struct UrlMatch {
    pub(crate) start: usize,
    pub(crate) valid_end: usize,
    pub(crate) raw_end: usize,
}

impl Default for UrlRule {
    fn default() -> Self {
        Self::http()
    }
}

impl UrlRule {
    /// Match `http://` and `https://` URLs with the default character sets.
    #[must_use]
    pub const fn http() -> Self {
        Self {
            prefixes: Prefixes::Http {
                http: true,
                https: true,
            },
            url_chars: CharSet::DEFAULT_URL,
            url_end_chars: CharSet::DEFAULT_URL_END,
        }
    }

    /// Match URLs starting with the given prefixes, e.g. `["ftp://", "mailto:"]`.
    ///
    /// Any combination of `http://` and `https://` keeps the built-in fast scan; an empty list matches nothing.
    #[must_use]
    pub fn with_prefixes<I, P>(mut self, prefixes: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: AsRef<[u8]>,
    {
        let list: Vec<Vec<u8>> = prefixes
            .into_iter()
            .map(|p| p.as_ref().to_vec())
            .filter(|p| !p.is_empty())
            .collect();

        let builtin = !list.is_empty()
            && list
                .iter()
                .all(|p| p.as_slice() == b"http://" || p.as_slice() == b"https://");
        if builtin {
            let http = list.iter().any(|p| p.as_slice() == b"http://");
            let https = list.iter().any(|p| p.as_slice() == b"https://");
            self.prefixes = Prefixes::Http { http, https };
        } else {
            let custom: Vec<CustomPrefix> = list
                .into_iter()
                .map(|bytes| {
                    let finder = Finder::new(&bytes).into_owned();
                    CustomPrefix {
                        bytes: bytes.into(),
                        finder,
                    }
                })
                .collect();
            self.prefixes = Prefixes::Custom(custom.into());
        }
        self
    }

    /// Override the characters allowed inside a URL body.
    #[must_use]
    pub fn with_url_chars(mut self, url_chars: CharSet) -> Self {
        self.url_chars = url_chars;
        self
    }

    /// Override the characters allowed as the last byte of a URL.
    #[must_use]
    pub fn with_url_end_chars(mut self, url_end_chars: CharSet) -> Self {
        self.url_end_chars = url_end_chars;
        self
    }

    fn prefix_bytes(&self) -> Vec<Vec<u8>> {
        match &self.prefixes {
            Prefixes::Http { http, https } => {
                let mut out = Vec::new();
                if *http {
                    out.push(b"http://".to_vec());
                }
                if *https {
                    out.push(b"https://".to_vec());
                }
                out
            },
            Prefixes::Custom(prefixes) => prefixes.iter().map(|p| p.bytes.to_vec()).collect(),
        }
    }

    pub(crate) fn scanner(&self) -> UrlScanner<'_> {
        UrlScanner {
            rule: self,
            default_chars: self.url_chars == CharSet::DEFAULT_URL
                && self.url_end_chars == CharSet::DEFAULT_URL_END,
        }
    }

    /// Length of the longest suffix of `tail` that is a proper prefix of a configured URL prefix.
    pub(crate) fn partial_prefix_len(&self, tail: &[u8]) -> usize {
        match &self.prefixes {
            Prefixes::Http { http, https } => {
                if !*http && !*https {
                    return 0;
                }
                match tail.last().copied() {
                    Some(b'h') => 1,
                    Some(b't') => {
                        if tail.ends_with(b"htt") {
                            3
                        } else if tail.ends_with(b"ht") {
                            2
                        } else {
                            0
                        }
                    },
                    Some(b'p') => {
                        if tail.ends_with(b"http") {
                            4
                        } else {
                            0
                        }
                    },
                    Some(b's') => {
                        if *https && tail.ends_with(b"https") {
                            5
                        } else {
                            0
                        }
                    },
                    Some(b':') => {
                        if *https && tail.ends_with(b"https:") {
                            6
                        } else if *http && tail.ends_with(b"http:") {
                            5
                        } else {
                            0
                        }
                    },
                    Some(b'/') => {
                        if (*http && tail.ends_with(b"http://"))
                            || (*https && tail.ends_with(b"https:/"))
                        {
                            7
                        } else if *http && tail.ends_with(b"http:/") {
                            6
                        } else {
                            0
                        }
                    },
                    _ => 0,
                }
            },
            Prefixes::Custom(prefixes) => {
                let max = prefixes
                    .iter()
                    .map(|p| p.bytes.len().saturating_sub(1))
                    .max()
                    .unwrap_or(0)
                    .min(tail.len());
                for k in (1..=max).rev() {
                    let suffix = &tail[tail.len() - k..];
                    if prefixes.iter().any(|p| p.bytes.starts_with(suffix)) {
                        return k;
                    }
                }
                0
            },
        }
    }
}

pub(crate) struct UrlScanner<'r> {
    rule: &'r UrlRule,
    default_chars: bool,
}

impl UrlScanner<'_> {
    #[inline(always)]
    pub(crate) fn next_match(&self, input: &[u8], from: usize) -> Option<UrlMatch> {
        match &self.rule.prefixes {
            Prefixes::Http { http, https } => self.next_http(input, from, *http, *https),
            Prefixes::Custom(prefixes) => self.next_custom(input, from, prefixes),
        }
    }

    pub(crate) fn partial_prefix_len(&self, tail: &[u8]) -> usize {
        self.rule.partial_prefix_len(tail)
    }

    #[inline(always)]
    fn finish_match(&self, input: &[u8], start: usize, prefix_len: usize) -> UrlMatch {
        let min_end = start + prefix_len;
        let raw_end = self.scan_url_body(input, min_end);
        let valid_end = self.trim_valid_end(input, raw_end, min_end);
        UrlMatch {
            start,
            valid_end,
            raw_end,
        }
    }

    /// Index of the first byte at or after `from` that is not allowed in a URL body.
    #[inline(always)]
    pub(crate) fn scan_url_body(&self, input: &[u8], from: usize) -> usize {
        if self.default_chars {
            scan_chars(&DEFAULT_URL_TABLE, input, from)
        } else {
            let mut end = from;
            while end < input.len() && self.rule.url_chars.contains(input[end]) {
                end += 1;
            }
            end
        }
    }

    /// Trim trailing bytes that are not allowed as the last URL byte.
    #[inline(always)]
    pub(crate) fn trim_valid_end(
        &self,
        input: &[u8],
        mut valid_end: usize,
        min_end: usize,
    ) -> usize {
        if self.default_chars {
            while valid_end > min_end
                && table_entry(&DEFAULT_URL_END_TABLE, input[valid_end - 1]) == 0
            {
                valid_end -= 1;
            }
        } else {
            while valid_end > min_end && !self.rule.url_end_chars.contains(input[valid_end - 1]) {
                valid_end -= 1;
            }
        }
        valid_end
    }

    fn next_http(
        &self,
        input: &[u8],
        from: usize,
        allow_http: bool,
        allow_https: bool,
    ) -> Option<UrlMatch> {
        let len = input.len();
        let mut search = from + if allow_http { 4 } else { 5 };
        while search < len {
            let colon = search + memchr(b':', &input[search..])?;
            if colon + 3 <= len && input[colon + 1] == b'/' && input[colon + 2] == b'/' {
                let https =
                    allow_https && colon >= from + 5 && &input[colon - 5..colon] == b"https";
                let http = !https
                    && allow_http
                    && colon >= from + 4
                    && &input[colon - 4..colon] == b"http";
                if https || http {
                    let (start, prefix_len) = if https { (colon - 5, 8) } else { (colon - 4, 7) };
                    return Some(self.finish_match(input, start, prefix_len));
                }
            }
            search = colon + 1;
        }
        None
    }

    #[cold]
    #[inline(never)]
    fn next_custom(
        &self,
        input: &[u8],
        from: usize,
        prefixes: &[CustomPrefix],
    ) -> Option<UrlMatch> {
        let mut best: Option<(usize, usize)> = None;
        for prefix in prefixes {
            if let Some(off) = prefix.finder.find(&input[from..]) {
                let start = from + off;
                if best.is_none_or(|(best_start, _)| start < best_start) {
                    best = Some((start, prefix.bytes.len()));
                }
            }
        }
        let (start, prefix_len) = best?;
        Some(self.finish_match(input, start, prefix_len))
    }
}

/// Treatment of `%20`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpaceMode {
    /// Decode `%20` into a space.
    #[default]
    Decode,
    /// Keep `%20` encoded (Markdown-friendly).
    KeepEncoded,
}

/// Options for all decode functions.
#[derive(Debug, Clone, Default)]
pub struct DecodeOptions {
    /// How to handle `%20`.
    pub space: SpaceMode,
    /// Decode `+` into a space, as used by `application/x-www-form-urlencoded`.
    pub plus_as_space: bool,
    /// Return [`Error::InvalidEscape`](crate::Error::InvalidEscape) on malformed percent escapes.
    pub strict: bool,
    /// Which URLs to recognize inside text.
    pub url: UrlRule,
}

impl DecodeOptions {
    /// Default options: decode `%20`, pass malformed escapes through, `http://`/`https://` URLs.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            space: SpaceMode::Decode,
            plus_as_space: false,
            strict: false,
            url: UrlRule::http(),
        }
    }

    /// Set [`SpaceMode`].
    #[must_use]
    pub fn with_space(mut self, space: SpaceMode) -> Self {
        self.space = space;
        self
    }

    /// Set `plus_as_space`.
    #[must_use]
    pub fn with_plus_as_space(mut self, plus_as_space: bool) -> Self {
        self.plus_as_space = plus_as_space;
        self
    }

    /// Set `strict`.
    #[must_use]
    pub fn with_strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Set the URL matching rule.
    #[must_use]
    pub fn with_url(mut self, url: UrlRule) -> Self {
        self.url = url;
        self
    }
}

/// How [`decode_file`](crate::decode_file) writes decoded content back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WriteStrategy {
    /// Write a temporary file in the same directory, then atomically rename it over the original.
    #[default]
    Atomic,
    /// Modify the file in place (mmap for large files, read+write for small ones).
    InPlace,
}

/// Options for file decoding.
#[derive(Debug, Clone, Default)]
pub struct FileOptions {
    /// Buffer decoding options.
    pub decode: DecodeOptions,
    /// Only detect changes, never write.
    pub dry_run: bool,
    /// How to write changes back.
    pub strategy: WriteStrategy,
}

impl FileOptions {
    /// Default options: atomic write, real run, default decode options.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            decode: DecodeOptions::new(),
            dry_run: false,
            strategy: WriteStrategy::Atomic,
        }
    }

    /// Set the decode options.
    #[must_use]
    pub fn with_decode(mut self, decode: DecodeOptions) -> Self {
        self.decode = decode;
        self
    }

    /// Set `dry_run`.
    #[must_use]
    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// Set the write strategy.
    #[must_use]
    pub fn with_strategy(mut self, strategy: WriteStrategy) -> Self {
        self.strategy = strategy;
        self
    }
}

/// Outcome of decoding one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileOutcome {
    /// Whether the file content changed.
    pub changed: bool,
}

/// Outcome of decoding a buffer in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPlaceOutcome {
    /// Length of the decoded data at the start of the buffer.
    pub len: usize,
    /// Whether any byte changed.
    pub changed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(rule: &UrlRule, input: &[u8]) -> Option<(usize, usize, usize)> {
        rule.scanner()
            .next_match(input, 0)
            .map(|m| (m.start, m.valid_end, m.raw_end))
    }

    #[test]
    fn http_scan_handles_scheme_overlaps_and_trailing_bytes() {
        let rule = UrlRule::http();
        assert_eq!(next(&rule, b"xhttps://a.com/1)"), Some((1, 16, 16)));
        assert_eq!(next(&rule, b"hhttp://a"), Some((1, 9, 9)));
        assert_eq!(next(&rule, b"httphttp://a"), Some((4, 12, 12)));
        assert_eq!(next(&rule, b"http://a.com/x, y"), Some((0, 14, 15)));
        assert_eq!(next(&rule, b"https://a.com/x"), Some((0, 15, 15)));
        assert_eq!(next(&rule, b"xhttp://"), Some((1, 8, 8)));
        assert_eq!(next(&rule, b"xhttp:/"), None);
        assert_eq!(next(&rule, b"HTTP://a"), None);

        let http_rule = UrlRule::http().with_prefixes(["http://"]);
        assert_eq!(
            next(&http_rule, b"https://a/x http://b/y"),
            Some((12, 22, 22))
        );
        let tls_rule = UrlRule::http().with_prefixes(["https://"]);
        assert_eq!(
            next(&tls_rule, b"http://a/x https://b/y"),
            Some((11, 22, 22))
        );
    }

    #[test]
    fn partial_prefix_len_matches_scheme_fragments() {
        let both = UrlRule::http();
        for (tail, want) in [
            (b"x".as_slice(), 0),
            (b"h", 1),
            (b"ht", 2),
            (b"htt", 3),
            (b"http", 4),
            (b"http:", 5),
            (b"http:/", 6),
            (b"http://", 7),
            (b"https", 5),
            (b"https:", 6),
            (b"https:/", 7),
            (b"https://", 0),
        ] {
            assert_eq!(both.partial_prefix_len(tail), want, "{tail:?}");
        }
        let http_rule = UrlRule::http().with_prefixes(["http://"]);
        assert_eq!(http_rule.partial_prefix_len(b"https:"), 0);
        assert_eq!(http_rule.partial_prefix_len(b"http:/"), 6);
        let tls_rule = UrlRule::http().with_prefixes(["https://"]);
        assert_eq!(tls_rule.partial_prefix_len(b"http:/"), 0);
        assert_eq!(tls_rule.partial_prefix_len(b"https:/"), 7);
        assert_eq!(tls_rule.partial_prefix_len(b"http"), 4);
    }
}
