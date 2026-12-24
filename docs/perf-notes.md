# Performance Notes

Findings, rejected attempts, and audit notes from rounds 1 and 2.

## Findings and rejected attempts

- Short-slice `find_special` SWAR and scalar variants measured slower than `memchr` on the benchmark workload and were reverted.
- Splitting `copy_within` in the in-place engine into non-overlapping `copy_from_slice` calls showed no gain and was reverted.
- Constructing `Finder::new("http")` per URL match and rescanning with `memchr` after every decoded escape caused large regressions, about 5.9 GiB/s against 9.4 GiB/s. The current design hoists one `UrlScanner` per call and checks the current byte before scanning for the next special byte.
- Rejected: duplicating the URL decode loop inside `StreamDecoder`. It would duplicate the decode semantics owned by `lib.rs`.
- Rejected: replacing the public `CharSet` bitmap storage with a global 256-byte lookup table. The bitmap keeps options compact and preserves the public API. Default character sets use internal compile-time lookup tables on the fast path, and custom sets use the bitmap path.
- Default http/https scheme discovery finds the colon with `memchr(':')` and verifies the preceding scheme bytes. This improves URL-sparse text. Colon-dense text may pay verification cost for candidate colons, and no committed benchmark covers that distribution.
- Streaming has no committed benchmark target. Measurements for `StreamDecoder` and `decode_reader` are ad-hoc only.

## Benchmark caveats

- The in-place 128 MB benchmark is dominated by the harness input clone, estimated at 75-80% of measured time. `bench_with_setup_mut` clones the input on every timed iteration.
- The `multi_files` real-run benchmark recreates its input files inside the timed body.

## File I/O trade-off

- `open_input` opens each input once and derives metadata from the handle. A non-regular path with zero reported length, such as a FIFO with no writer, can block in `open`; the previous metadata-first path returned unchanged immediately. The CLI filters inputs with `Path::is_file`, so this affects direct library calls on such paths.

## Audit notes (round 2 lane F)

- Fixed bug: `StreamDecoder` reported strict-mode `InvalidEscape` offsets relative to its pending buffer. It now tracks consumed stream bytes and reports offsets relative to the stream start, matching `decode_to_writer` and `decode_reader`.
- Fixed bug: `UrlRule::partial_prefix_len` returned 7 for a trailing full `http://` and 0 for `https://`, contradicting its proper-prefix contract. It now returns proper prefix suffixes consistently for both schemes.
- Fixed bug: CLI exclude entries with a leading `./` did not match because `Path::components` keeps the leading `CurDir`. `in_exclude` now compares component lists with `CurDir` removed.
- Fixed bug: glob traversal errors were silently dropped through `flatten()`. They now surface as errors.
- API note: `CharSet::insert` is now `const fn`, matching the const constructors and `union`.
- Fuzz harness: added reference checks for `plus_as_space`, strict-versus-lenient agreement, custom prefix and custom charset rules, and chunked `StreamDecoder` agreement with whole-buffer decoding. Removed an `unwrap` on the reference escape-space result.
- Open library finding: `StreamDecoder` and `decode_reader` live in `urldecoder::stream` without a crate-root re-export, while `DecodeOptions`, `UrlRule`, `Observer`, and `Error` are re-exported at the root. README lists streaming as an entry point without the module path.
- Open library finding: `open_error` reports a missing file as `Error::ReadInput` from the failed metadata probe, while an existing unreadable large file reports `Error::OpenInput`.
- Open CLI finding: `process_directory` prints per-file decode errors to stderr and still returns `Ok(())`, so the process exits 0 when some files fail.
- Design note: `WriteStrategy::Atomic` renames a temporary file over the target path, so a symlink input path is replaced by a regular file.
