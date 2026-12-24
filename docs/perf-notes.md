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
- Default http/https scheme discovery finds the colon with `memchr(':')` and verifies the preceding scheme bytes. It suits URL-sparse text: `decode_slice/slice_to_sink` reaches 15.06 GiB/s. On 1 MiB of colon-dense text (15.3% colons, false `http:`/`https:` prefixes, 10% URLs) `colon_dense/slice_to_sink/http_default` reaches 1.57 GiB/s (622 µs), about 9.6x slower. The equivalent custom-prefix rule (`colon_dense/slice_to_sink/custom_prefixes`) takes 160.5 ms (6.23 MiB/s) on the same input because the custom scanner reruns every prefix's finder over the remaining tail per URL match, so a configured prefix that never occurs is rescanned from every match onward.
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

- The in-place 128 MB benchmark is dominated by the harness input clone, estimated at 75-85% of measured time. `bench_with_setup_mut` clones the input on every timed iteration.
- The `multi_files` real-run benchmark recreates its input files inside the timed body.
- The default http/https matcher scans for `:` and verifies the preceding scheme bytes; the `decode_slice` benches use URL-sparse text and `colon_dense/*` covers dense colon candidates with false scheme prefixes at 1 MiB.

## Clone timing in tourbillon

- `bench_with_setup_mut` clones the shared input inside the timed body (`SharedInput::get` calls `clone`). The attached clone probe measures one clone and drop per call; `attach_clone_share` records `clone_share = clone cost / estimate mean` and the table prints `clone N%`, but the estimate intentionally stays work+clone because subtracting clone time is not additive with cache interference.
- `decode_slice/clone_vs_decode` is an `ab_pair_mut` pair where both arms clone the same 128 MiB input per execution: `clone_only` (candidate, empty body) against `decode_in_place` (baseline). Interleaved pairing gives a drift-free diff, so the gap between the arms is the decode work with clone cancelled. Candidate is the clone-only arm so the expected verdict is `improved` and the bench exits 0. `.layout_copies(0)` keeps runtime short.
- Measured: `clone_only` 53.88 ms, `decode_in_place` 66.3 ms on the pair arms, pair delta `-18.64% [±0.184%]` improved; decode work is about 12 ms for 128 MiB (~10 GiB/s), matching the solo bench's `clone 81%` note.

## File I/O trade-offs

- `open_input` opens each input once and derives metadata from the handle. A non-regular path with zero reported length, such as a FIFO with no writer, can block in `open`; the previous metadata-first path returned unchanged immediately. The CLI filters inputs with `Path::is_file`, so this affects direct library calls on such paths.
- `WriteStrategy::Atomic` resolves symlink chains (bounded by 40 hops) and renames over the final target, preserving links and target permissions; non-symlink paths pay one `symlink_metadata` check per atomic write, which stays within run-to-run noise on small files.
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
- CLI `process_directory` counts per-file failures, keeps processing remaining files, reports the failure count in the summary, and returns an error so the process exits non-zero when any file fails.

## Fuzz findings

- Fuzz reference regex required at least two URL body bytes after `://`; the library also matches single-byte bodies such as `http://+`, which surfaced under `plus_as_space`. The reference pattern now uses `*` for the body class.
- Fuzz found a `CowWriter` correctness bug: decoding `http/https://p6//%25` (or `%25` alone) produces a strict prefix of the input, and positional prefix matching returned `Cow::Borrowed` instead of `Owned`. `finish` now checks that the whole input was matched.
- Fuzz exposed quadratic custom-prefix scanning: a configured prefix that never occurs was rescanned over the entire remaining input for every URL match, making a 16 MB input appear to hang. Custom prefixes now share one first-byte search (`memchr`/`memchr2`/`memchr3`, or a `CharSet` scan for many first bytes) and validate prefixes at each candidate.
- After these fixes an 8-worker, 61-second fuzz run completed about 1.07 million executions with no crashes or artifacts. The 1 MiB `colon_dense` custom-prefix bench dropped from 160.5 ms before the shared first-byte scan to 955.8 µs after it.
- A 1-hour fuzz run in six 10-minute waves (8 workers per wave, 48 jobs total) completed about 59.8 million executions with no crashes, leaks, timeouts or artifacts.

## Open follow-ups

- `decode_files` atomic concurrency for many small files sharing one directory could be capped adaptively, but size-aware scheduling is needed to avoid mixed-size load imbalance.
- `DECODED_BUF_SIZE` and the 128 KiB `HEX_PAIR_MAP` cache behavior should be revisited on diverse real-world corpora.
- Default http/https scanner still dominates `slice_to_sink` samples and is about 9.6x slower on colon-dense text than on URL-sparse text (619 µs / 1.58 GiB/s on `colon_dense/slice_to_sink/http_default` against 8.36 ms / 14.95 GiB/s on the sparse 128 MiB bench); the `colon_dense/*` benches now cover that distribution.
