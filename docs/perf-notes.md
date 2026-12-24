# Performance Notes

Findings, rejected attempts, and audit notes from rounds 1 and 2.

## Findings and rejected attempts

- Short-slice `find_special` SWAR and scalar variants measured slower than `memchr` on the benchmark workload and were reverted.
- Splitting `copy_within` in the in-place engine into non-overlapping `copy_from_slice` calls showed no gain and was reverted.
- Constructing `Finder::new("http")` per URL match and rescanning with `memchr` after every decoded escape caused large regressions, about 5.9 GiB/s against 9.4 GiB/s. The current design hoists one `UrlScanner` per call and checks the current byte before scanning for the next special byte.
- 2-pair SWAR and unrolled escape loops had fewer branches but consistently slower codegen than the tight single-pair loop with the pair table.
- A custom 16/64-byte forward copy for overlapping in-place `flush_literal` was 15-20% slower than `memmove` in isolation and about 2.5 ms slower in the in-place bench.
- Changing `DECODED_BUF_SIZE` from 128 to 256 or 512 showed no reliable gain in an interleaved harness; 128 stays.
- `read_byte` plus raw `ptr::copy` in the in-place engine reduced instructions slightly but showed no reliable wall-time gain in an isolated fresh-buffer harness.
- Rejected: duplicating the URL decode loop inside `StreamDecoder`. It would duplicate the decode semantics owned by `lib.rs`.
- Rejected: replacing the public `CharSet` bitmap storage with a global 256-byte lookup table. The bitmap keeps options compact and preserves the public API. Default character sets use internal compile-time lookup tables on the fast path, and custom sets use the bitmap path.
- Default http/https scheme discovery finds the colon with `memchr(':')` and verifies the preceding scheme bytes. This improves URL-sparse text. Colon-dense text may pay verification cost for candidate colons, and no committed benchmark covers that distribution.
- Streaming has no committed benchmark target. Measurements for `StreamDecoder` and `decode_reader` are ad-hoc only.

## File I/O experiments (all rejected)

- `IO_BUF_SIZE` at 256 KiB, 1 MiB, or 112 KiB for the large atomic path: 8.38 ms / ~8.18 ms / 8.07 ms against 8.01 ms baseline; 64 KiB stays.
- `MmapMut` output temp for large atomic: 10 MB temp mmap write took 5.0-5.4 ms against ~3.0-3.2 ms for buffered `write_all`; `MAP_POPULATE` on the temp mapping took 4.98 ms.
- Temp file preallocation with `set_len` or `fallocate`: no gain (create+write 3.23 ms, `set_len`+write 3.08 ms, `fallocate`+write+truncate 3.14 ms); `fallocate`+truncate regresses.
- `MAP_POPULATE` on input mappings: large atomic/in-place/dry 8.33/4.66/1.31 ms against 8.04/4.44/1.19 ms.
- Small-file `MmapMut` for in-place: 29.38 µs against ~26.3 µs; also a strict-mode error would mutate the file before returning.
- Small-file mmap read for dry run: open+fstat+mmap+munmap 7.45 µs against open+fstat+read 3.87 µs.
- Zeroed-buffer manual read loop in `read_small_file`: 32 KB micro improved (3.80 vs 3.89 µs) but 64 KB+ regressed (261 KB: 15.10 vs 13.81 µs) because of zero-init cost; `BorrowedBuf` is unstable at MSRV 1.85.1.
- `decode_files` Rayon `with_min_len` chunking: dry run gets worse (min_len 4: 80.9 µs vs 34.2 µs default); equal-size 32 KB atomic files improved about 25% in the decode phase at min_len 4 due to directory-lock contention, but static chunking risks mixed-size load imbalance and serializes short lists. Rejected as benchmark-shape-specific.
- `copy_file_range`/`sendfile` for 10 MB: 3.12 ms each against ~2.9-3.2 ms for write, and a transform is still needed.
- Dropping `msync` in large in-place: no measurable gain on tmpfs (2.37 vs 2.39 ms micro) and it changes durability semantics.
- Skipping `fchmod` when permissions already match: needs an extra fstat and regresses normal 0644 files for a benchmark-only temp-file win.
- Temp file creation overhead for atomic small decode: measured ~22 µs total versus raw create-new+write+rename (~17 µs) plus read/decode (~6 µs); no meaningful headroom.

## Benchmark caveats

- The in-place 128 MB benchmark is dominated by the harness input clone, estimated at 75-80% of measured time. `bench_with_setup_mut` clones the input on every timed iteration.
- The `multi_files` real-run benchmark recreates its input files inside the timed body.
- The default http/https matcher scans for `:` and verifies the preceding scheme bytes; existing benches only cover URL-sparse text.

## File I/O trade-offs

- `open_input` opens each input once and derives metadata from the handle. A non-regular path with zero reported length, such as a FIFO with no writer, can block in `open`; the previous metadata-first path returned unchanged immediately. The CLI filters inputs with `Path::is_file`, so this affects direct library calls on such paths.
- `WriteStrategy::Atomic` renames a temporary file over the target path, so a symlink input path is replaced by a regular file.
- `read_small_file` uninitialized-spare reads are blocked on stable `BorrowedBuf` (MSRV 1.85.1).
- Large atomic output write (~3 ms per 10 MB on tmpfs) appears to sit at the kernel page-allocation and copy floor.

## Correctness fixes found while profiling

- Writer and in-place engines disagreed when `plus_as_space` followed a decoded escape: `decode_str("https://a.com/%41+%42", plus_as_space)` produced `"https://a.com/ AB"` while in-place produced `"A B"`. The writer engine now flushes pending decoded bytes before emitting the space.
- `StreamDecoder` reported strict-mode `InvalidEscape` offsets relative to its pending buffer. It now tracks consumed bytes and reports offsets relative to the stream start, matching `decode_to_writer` and `decode_reader`.
- `UrlRule::partial_prefix_len` returned 7 for a trailing complete `http://`, treating a complete prefix as a proper prefix. It now returns proper-prefix suffixes only.
- CLI exclude entries with a leading `./` did not match because `Path::components` keeps the leading `CurDir`; `in_exclude` now compares component lists with `CurDir` removed.
- Glob traversal errors were silently dropped through `flatten()`; they now surface as errors.
- Failed opens now report `Error::OpenInput` consistently instead of `Error::ReadInput` for missing or small unreadable files.
- `StreamDecoder` and `decode_reader` are re-exported at the crate root, matching the other entry points in the README.
- `CharSet::insert` is now `const fn`, matching the const constructors and `union`.
- Fuzz harness now checks `plus_as_space`, strict-versus-lenient agreement, custom prefix and charset rules, and chunked `StreamDecoder` agreement with whole-buffer decoding.

## Fuzz findings

- Fuzz reference regex required at least two URL body bytes after `://`; the library also matches single-byte bodies such as `http://+`, which surfaced under `plus_as_space`. The reference pattern now uses `*` for the body class.
- Fuzz found a `CowWriter` correctness bug: decoding `http/https://p6//%25` (or `%25` alone) produces a strict prefix of the input, and positional prefix matching returned `Cow::Borrowed` instead of `Owned`. `finish` now checks that the whole input was matched.
- Fuzz exposed quadratic custom-prefix scanning: a configured prefix that never occurs was rescanned over the entire remaining input for every URL match, making a 16 MB input appear to hang. Custom prefixes now share one first-byte search (`memchr`/`memchr2`/`memchr3`, or a `CharSet` scan for many first bytes) and validate prefixes at each candidate.

## Open follow-ups

- `decode_files` atomic concurrency for many small files sharing one directory could be capped adaptively, but size-aware scheduling is needed to avoid mixed-size load imbalance.
- `DECODED_BUF_SIZE` and the 128 KiB `HEX_PAIR_MAP` cache behavior should be revisited on diverse real-world corpora.
- Default http/https scanner still dominates `slice_to_sink` samples; colon-dense benchmark coverage is tracked separately.
- `process_directory` prints per-file decode errors to stderr and still returns `Ok(())`; decide whether any failure should change the exit status.
