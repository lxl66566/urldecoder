use std::{fmt, sync::Arc};

use memchr::{memchr, memchr2, memchr3};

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
    pub const fn insert(&mut self, byte: u8) {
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
    Custom(Arc<CustomPrefixes>),
}

#[derive(Clone)]
struct CustomPrefixes {
    prefixes: Box<[Box<[u8]>]>,
    first: FirstBytes,
}

/// Distinct first bytes of custom prefixes, dispatching to memchr for up to three.
#[derive(Clone)]
enum FirstBytes {
    Empty,
    One(u8),
    Two(u8, u8),
    Three(u8, u8, u8),
    Many(CharSet),
}

impl CustomPrefixes {
    fn new(prefixes: Vec<Vec<u8>>) -> Self {
        let mut seen = [false; 256];
        let mut unique: Vec<u8> = Vec::with_capacity(prefixes.len());
        for prefix in &prefixes {
            let byte = prefix[0];
            if !seen[byte as usize] {
                seen[byte as usize] = true;
                unique.push(byte);
            }
        }
        let first = match unique.as_slice() {
            [] => FirstBytes::Empty,
            [a] => FirstBytes::One(*a),
            [a, b] => FirstBytes::Two(*a, *b),
            [a, b, c] => FirstBytes::Three(*a, *b, *c),
            _ => {
                let mut set = CharSet::empty();
                for byte in unique {
                    set.insert(byte);
                }
                FirstBytes::Many(set)
            },
        };
        Self {
            prefixes: prefixes.into_iter().map(Vec::into_boxed_slice).collect(),
            first,
        }
    }

    fn find_next_first(&self, input: &[u8], from: usize) -> Option<usize> {
        if from >= input.len() {
            return None;
        }
        let hay = &input[from..];
        let off = match &self.first {
            FirstBytes::Empty => return None,
            FirstBytes::One(a) => memchr(*a, hay)?,
            FirstBytes::Two(a, b) => memchr2(*a, *b, hay)?,
            FirstBytes::Three(a, b, c) => memchr3(*a, *b, *c, hay)?,
            FirstBytes::Many(set) => hay.iter().position(|&b| set.contains(b))?,
        };
        Some(from + off)
    }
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
            self.prefixes = Prefixes::Custom(Arc::new(CustomPrefixes::new(list)));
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
            Prefixes::Custom(prefixes) => prefixes.prefixes.iter().map(|p| p.to_vec()).collect(),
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
                        if *https && tail.ends_with(b"https:/") {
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
                    .prefixes
                    .iter()
                    .map(|p| p.len().saturating_sub(1))
                    .max()
                    .unwrap_or(0)
                    .min(tail.len());
                for k in (1..=max).rev() {
                    let suffix = &tail[tail.len() - k..];
                    if prefixes.prefixes.iter().any(|p| p.starts_with(suffix)) {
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

    fn next_custom(
        &self,
        input: &[u8],
        from: usize,
        prefixes: &CustomPrefixes,
    ) -> Option<UrlMatch> {
        let mut pos = from;
        while let Some(start) = prefixes.find_next_first(input, pos) {
            let rest = &input[start..];
            // Prefix list order breaks ties when several prefixes match at the same position.
            if let Some(prefix) = prefixes.prefixes.iter().find(|p| rest.starts_with(p)) {
                return Some(self.finish_match(input, start, prefix.len()));
            }
            pos = start + 1;
        }
        None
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
            (b"http://", 0),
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

    fn naive_partial_http(http: bool, https: bool, tail: &[u8]) -> usize {
        (1..=tail.len())
            .rev()
            .find(|&k| {
                let suffix = &tail[tail.len() - k..];
                (http && suffix.len() < 7 && b"http://".starts_with(suffix))
                    || (https && suffix.len() < 8 && b"https://".starts_with(suffix))
            })
            .unwrap_or(0)
    }

    fn assert_partial_http_matches_naive(rule: &UrlRule, http: bool, https: bool) {
        let alphabet = b"htps:/";
        let mut buf = Vec::new();
        for len in 0..=6 {
            let mut indices = vec![0usize; len];
            loop {
                buf.clear();
                buf.extend(indices.iter().map(|&i| alphabet[i]));
                assert_eq!(
                    rule.partial_prefix_len(&buf),
                    naive_partial_http(http, https, &buf),
                    "{buf:?}"
                );
                let mut advanced = false;
                for slot in indices.iter_mut().rev() {
                    *slot += 1;
                    if *slot < alphabet.len() {
                        advanced = true;
                        break;
                    }
                    *slot = 0;
                }
                if len == 0 || !advanced {
                    break;
                }
            }
        }
        for tail in [
            b"xhttp://".as_slice(),
            b"xhttps://",
            b"xxhttp:/",
            b"xxhttps:/",
            b"http://x",
            b"https://x",
            b"xhttps:x",
            b"xhttp:/",
            b"xhttps:/",
            b"http://",
            b"https://",
        ] {
            assert_eq!(
                rule.partial_prefix_len(tail),
                naive_partial_http(http, https, tail),
                "{tail:?}"
            );
        }
    }

    #[test]
    fn partial_prefix_len_matches_naive_reference() {
        assert_partial_http_matches_naive(&UrlRule::http(), true, true);
        assert_partial_http_matches_naive(&UrlRule::http().with_prefixes(["http://"]), true, false);
        assert_partial_http_matches_naive(
            &UrlRule::http().with_prefixes(["https://"]),
            false,
            true,
        );
    }

    fn custom_http(http: bool, https: bool) -> UrlRule {
        let mut prefixes = Vec::new();
        if http {
            prefixes.push(b"http://".to_vec());
        }
        if https {
            prefixes.push(b"https://".to_vec());
        }
        UrlRule {
            prefixes: Prefixes::Custom(Arc::new(CustomPrefixes::new(prefixes))),
            url_chars: CharSet::DEFAULT_URL,
            url_end_chars: CharSet::DEFAULT_URL_END,
        }
    }

    fn naive_next_match(
        prefixes: &[&[u8]],
        url_chars: CharSet,
        url_end_chars: CharSet,
        input: &[u8],
        from: usize,
    ) -> Option<UrlMatch> {
        let mut best: Option<(usize, usize)> = None;
        for prefix in prefixes {
            let Some(off) = input[from..]
                .windows(prefix.len())
                .position(|w| w == *prefix)
            else {
                continue;
            };
            let start = from + off;
            if best.is_none_or(|(best_start, _)| start < best_start) {
                best = Some((start, prefix.len()));
            }
        }
        let (start, prefix_len) = best?;
        let min_end = start + prefix_len;
        let mut raw_end = min_end;
        while raw_end < input.len() && url_chars.contains(input[raw_end]) {
            raw_end += 1;
        }
        let mut valid_end = raw_end;
        while valid_end > min_end && !url_end_chars.contains(input[valid_end - 1]) {
            valid_end -= 1;
        }
        Some(UrlMatch {
            start,
            valid_end,
            raw_end,
        })
    }

    fn naive_collect(
        prefixes: &[&[u8]],
        url_chars: CharSet,
        url_end_chars: CharSet,
        input: &[u8],
    ) -> Vec<(usize, usize, usize)> {
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < input.len() {
            let Some(m) = naive_next_match(prefixes, url_chars, url_end_chars, input, pos) else {
                break;
            };
            out.push((m.start, m.valid_end, m.raw_end));
            pos = m.raw_end;
        }
        out
    }

    fn collect(rule: &UrlRule, input: &[u8]) -> Vec<(usize, usize, usize)> {
        let scanner = rule.scanner();
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < input.len() {
            let Some(m) = scanner.next_match(input, pos) else {
                break;
            };
            out.push((m.start, m.valid_end, m.raw_end));
            pos = m.raw_end;
        }
        out
    }

    fn check_http_rules_equivalent(http: bool, https: bool) {
        let fast = if http && https {
            UrlRule::http()
        } else if http {
            UrlRule::http().with_prefixes(["http://"])
        } else {
            UrlRule::http().with_prefixes(["https://"])
        };
        let slow = custom_http(http, https);
        let mut prefixes: Vec<&[u8]> = Vec::new();
        if http {
            prefixes.push(b"http://");
        }
        if https {
            prefixes.push(b"https://");
        }

        let alphabet = b"htps:/a";
        let mut buf = Vec::new();
        for len in 0..=5 {
            let mut indices = vec![0usize; len];
            loop {
                buf.clear();
                buf.extend(indices.iter().map(|&i| alphabet[i]));
                let expected = naive_collect(
                    &prefixes,
                    CharSet::DEFAULT_URL,
                    CharSet::DEFAULT_URL_END,
                    &buf,
                );
                assert_eq!(collect(&fast, &buf), expected, "fast {buf:?}");
                assert_eq!(collect(&slow, &buf), expected, "slow {buf:?}");

                let mut advanced = false;
                for slot in indices.iter_mut().rev() {
                    *slot += 1;
                    if *slot < alphabet.len() {
                        advanced = true;
                        break;
                    }
                    *slot = 0;
                }
                if len == 0 || !advanced {
                    break;
                }
            }
        }
        for input in [
            b"xhttps://a.com/1)".as_slice(),
            b"hhttp://a",
            b"httphttp://a",
            b"http://a.com/x, y",
            b"https://a.com/x",
            b"xhttp://",
            b"xhttp:/",
            b"HTTP://a",
            b"http://a https://b/c, https://d! e",
        ] {
            let expected = naive_collect(
                &prefixes,
                CharSet::DEFAULT_URL,
                CharSet::DEFAULT_URL_END,
                input,
            );
            assert_eq!(collect(&fast, input), expected, "fast {input:?}");
            assert_eq!(collect(&slow, input), expected, "slow {input:?}");
        }
    }

    #[test]
    fn http_fast_path_matches_custom_prefix_slow_path() {
        check_http_rules_equivalent(true, true);
        check_http_rules_equivalent(true, false);
        check_http_rules_equivalent(false, true);
    }

    #[test]
    fn custom_prefixes_mixed_and_many_first_bytes() {
        let mixed = DecodeOptions::new()
            .with_url(UrlRule::http().with_prefixes(["ftp://", "http://", "https://"]));
        let input = b"k:v http:a https:b ftp://x/%E5%A4%A9 http://y/%E5%A4%A9 ftp://";
        let decoded = crate::decode_bytes(input, &mixed).unwrap();
        assert_eq!(
            decoded.as_ref(),
            "k:v http:a https:b ftp://x/天 http://y/天 ftp://".as_bytes()
        );

        let many = DecodeOptions::new()
            .with_url(UrlRule::http().with_prefixes(["aa://", "bb://", "cc://", "dd://"]));
        let input = b"aa://x/%E5%A4%A9 bb://y/%E5%A4%A9 cc://z/%E5%A4%A9 dd://w/%E5%A4%A9";
        let decoded = crate::decode_bytes(input, &many).unwrap();
        assert_eq!(
            decoded.as_ref(),
            "aa://x/天 bb://y/天 cc://z/天 dd://w/天".as_bytes()
        );
    }

    #[test]
    fn default_char_tables_match_charset_membership() {
        for byte in 0..=u8::MAX {
            assert_eq!(
                DEFAULT_URL_TABLE[byte as usize] != 0,
                CharSet::DEFAULT_URL.contains(byte),
                "url byte {byte}"
            );
            assert_eq!(
                DEFAULT_URL_END_TABLE[byte as usize] != 0,
                CharSet::DEFAULT_URL_END.contains(byte),
                "url end byte {byte}"
            );
        }
        let input = b"https://a.com/x%E5%A4%A9?q=1, y]";
        assert_eq!(
            scan_chars(&DEFAULT_URL_TABLE, input, 8),
            (8..input.len())
                .find(|&i| !CharSet::DEFAULT_URL.contains(input[i]))
                .unwrap_or(input.len())
        );
    }

    #[test]
    fn custom_charset_slow_path_matches_naive_reference() {
        let url_chars = CharSet::DEFAULT_URL.union(CharSet::from_bytes(b"[]"));
        let url_end_chars = CharSet::DEFAULT_URL_END.union(CharSet::from_bytes(b"]"));
        let rule = UrlRule::http()
            .with_url_chars(url_chars)
            .with_url_end_chars(url_end_chars);
        for input in [
            b"https://a.com/[%E5%A4%A9] tail".as_slice(),
            b"https://a.com/x]",
            b"https://a.com/[",
            b"x https://a.com/y] z",
            b"https://a.com/",
        ] {
            assert_eq!(
                collect(&rule, input),
                naive_collect(
                    &[&b"http://"[..], &b"https://"[..]],
                    url_chars,
                    url_end_chars,
                    input
                ),
                "{input:?}"
            );
        }
    }

    #[test]
    fn charset_boundaries_consts_and_defaults() {
        const INSERTED: CharSet = {
            let mut set = CharSet::empty();
            set.insert(b'a');
            set.insert(u8::MAX);
            set
        };
        assert!(INSERTED.contains(b'a'));
        assert!(INSERTED.contains(u8::MAX));
        assert!(!INSERTED.contains(b'b'));
        assert!(!INSERTED.contains(0));

        let mut set = CharSet::from_bytes(&[0, 31, 32, 127, 128]);
        set.insert(200);
        for byte in 0..=u8::MAX {
            let want = matches!(byte, 0 | 31 | 32 | 127 | 128 | 200);
            assert_eq!(set.contains(byte), want, "byte {byte}");
        }

        let allowed = b"-+&@#/%?=~_|!:,.;";
        let end_allowed = b"-+&@#/%=~_|";
        for byte in 0..=u8::MAX {
            let alnum = byte.is_ascii_alphanumeric();
            assert_eq!(
                CharSet::DEFAULT_URL.contains(byte),
                alnum || allowed.contains(&byte),
                "default url byte {byte}"
            );
            assert_eq!(
                CharSet::DEFAULT_URL_END.contains(byte),
                alnum || end_allowed.contains(&byte),
                "default url end byte {byte}"
            );
        }
    }
}
