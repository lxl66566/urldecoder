use std::{
    fmt,
    sync::{Arc, LazyLock},
};

use memchr::memmem::Finder;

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

static HTTP_FINDER: LazyLock<Finder<'static>> = LazyLock::new(|| Finder::new(b"http"));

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
            http_finder: &HTTP_FINDER,
        }
    }

    #[inline(always)]
    fn finish_match(&self, input: &[u8], start: usize, prefix_len: usize) -> UrlMatch {
        let len = input.len();
        let min_end = start + prefix_len;
        let mut raw_end = min_end;
        while raw_end < len && self.url_chars.contains(input[raw_end]) {
            raw_end += 1;
        }
        let mut valid_end = raw_end;
        while valid_end > min_end && !self.url_end_chars.contains(input[valid_end - 1]) {
            valid_end -= 1;
        }
        UrlMatch {
            start,
            valid_end,
            raw_end,
        }
    }

    /// Length of the longest suffix of `tail` that is a proper prefix of a configured URL prefix.
    pub(crate) fn partial_prefix_len(&self, tail: &[u8]) -> usize {
        match &self.prefixes {
            Prefixes::Http { http, https } => {
                let max = 7.min(tail.len());
                for k in (1..=max).rev() {
                    let suffix = &tail[tail.len() - k..];
                    if (*http && b"http://".starts_with(suffix))
                        || (*https && b"https://".starts_with(suffix))
                    {
                        return k;
                    }
                }
                0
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
    http_finder: &'static Finder<'static>,
}

impl UrlScanner<'_> {
    pub(crate) fn next_match(&self, input: &[u8], from: usize) -> Option<UrlMatch> {
        match &self.rule.prefixes {
            Prefixes::Http { http, https } => self.next_http(input, from, *http, *https),
            Prefixes::Custom(prefixes) => self.next_custom(input, from, prefixes),
        }
    }

    fn next_http(
        &self,
        input: &[u8],
        mut from: usize,
        allow_http: bool,
        allow_https: bool,
    ) -> Option<UrlMatch> {
        let len = input.len();
        while from < len {
            let off = self.http_finder.find(&input[from..])?;
            let start = from + off;
            let rest = &input[start..];
            let https = allow_https && rest.starts_with(b"https://");
            let http = allow_http && !https && rest.starts_with(b"http://");
            if https || http {
                return Some(
                    self.rule
                        .finish_match(input, start, if https { 8 } else { 7 }),
                );
            }
            from = start + 4;
        }
        None
    }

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
        Some(self.rule.finish_match(input, start, prefix_len))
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
