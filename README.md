# urldecoder

English | [简体中文](./docs/README.zh-CN.md)

A CLI tool for batch finding and decoding URLs in text/files, also usable as a Rust library. Highly performance-optimized.

Decoding can shorten string length and improve source code readability, making it ideal for use in blogs, articles, and documentation. For example:

```diff
- https://github.com/lxl66566/my-college-files/tree/main/%E4%BF%A1%E6%81%AF%E7%A7%91%E5%AD%A6%E4%B8%8E%E5%B7%A5%E7%A8%8B%E5%AD%A6%E9%99%A2/%E5%B5%8C%E5%85%A5%E5%BC%8F%E7%B3%BB%E7%BB%9F
+ https://github.com/lxl66566/my-college-files/tree/main/信息科学与工程学院/嵌入式系统
```

## Usage

### Command Line

You can download the corresponding executable for your platform from the [Releases](https://github.com/lxl66566/urldecoder/releases) page.

```sh
Usage: urldecoder [OPTIONS] <FILES>...

Arguments:
  <FILES>...  Input files, supports wildcard globbing

Options:
  -d, --dry-run            Only simulate the operation, do not modify files
  -n, --no-output          Do not print decoded results to the console
  -e, --exclude <EXCLUDE>  Exclude files or directories; prefix matching on relative paths, does not support wildcards
      --escape-space       Do not decode `%20` into spaces; Markdown-friendly
  -h, --help               Print help
  -V, --version            Print version

Examples:
urldecoder test/t.md        # Decode test/t.md
urldecoder *.md -e my.md    # Decode all `.md` files in the current directory, except `my.md`
urldecoder **/*             # Decode all files in the current directory and its subdirectories
```

- By default, the `node_modules` folder is excluded.

My typical usage:

```sh
urldecoder -e src/.vuepress/.cache -e src/.vuepress/.temp -e src/.vuepress/dist --escape-space 'src/**/*.md' 'src/.vuepress/components/*' 'src/.vuepress/data/*'
```

### Rust Library

See the documentation at [docs.rs](https://docs.rs/urldecoder).

```rust
use std::borrow::Cow;
use urldecoder::{DecodeOptions, SpaceMode, decode_str, decode_percent};

// Unchanged input stays borrowed, no allocation.
let decoded: Cow<str> = decode_str("https://a.com/%E5%A4%A9%E6%B0%94", &DecodeOptions::new()).unwrap();
assert_eq!(decoded, "https://a.com/天气");

// Keep `%20` encoded; decode a bare percent-encoded value without URL scanning.
let options = DecodeOptions::new().with_space(SpaceMode::KeepEncoded);
assert_eq!(decode_percent(b"a%20b%21", &options).unwrap().as_ref(), b"a%20b!");
```

Entry points:

- `decode_str` / `decode_bytes`: decode URLs in a buffer; returns `Cow`, borrows when unchanged.
- `decode_percent`: decode percent escapes in the whole input without URL scanning.
- `decode_to_writer`: stream decoded output into any `Write`.
- `decode_in_place`: zero-allocation decoding on `&mut [u8]`.
- `decode_file` / `decode_files`: decode one file or many in parallel, with `WriteStrategy::Atomic` (temp file + rename) or `WriteStrategy::InPlace`, and optional `dry_run`.
- `StreamDecoder` / `decode_reader`: decode `Read` streams across chunk boundaries.
- `Observer`: receives every changed URL; `NoOpObserver` compiles the observer hooks away.

Options:

- `DecodeOptions`: `SpaceMode`, `plus_as_space`, `strict` (reject malformed escapes), and `UrlRule` (custom URL prefixes and character sets).
- `FileOptions`: `decode`, `dry_run`, `strategy`.

Features:

- `bin`: Used for compiling the CLI; enables clap + glob dependencies.

## Benchmark

Test environment: Ryzen 7950x, NixOS

String/text content: 90% ordinary ASCII text + 10% URL-encoded strings.

<!-- prettier-ignore -->
| Use Case                                                    | throughput          |
|-------------------------------------------------------------|---------------------|
| Single-threaded `decode_to_writer` into `io::sink`          | 9.378 GiB/s         |
| Single-threaded `decode_in_place` (includes harness clone)  | 1.759 GiB/s         |
| Single-file 32 KB dry run (read only)                       | 3.901 GiB/s         |
| Single-file 32 KB decode, atomic write                      | 743.1 MiB/s         |
| Single-file 32 KB decode, in place                          | 1.035 GiB/s         |
| Single-file 10 MB dry run (read only)                       | 6.416 GiB/s         |
| Single-file 10 MB decode, atomic write                      | 1.206 GiB/s         |
| Single-file 10 MB decode, in place                          | 2.059 GiB/s         |
| 32 × 32 KB files parallel dry run (`decode_files`)          | 26.61 GiB/s         |
| 32 × 32 KB files parallel decode (`decode_files`)           | 1.04 GiB/s          |

```sh
cargo bench --bench single_thread
cargo bench --bench single_file
cargo bench --bench multi_files
```

## Fuzz

```sh
cargo fuzz run fuzz_target_unsafe -- -max_len=131072 -jobs=32
```
