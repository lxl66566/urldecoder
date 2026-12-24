mod common;

use std::{hint::black_box, io};

use tourbillon::{RegistryBuilder, Throughput};
use urldecoder::{DecodeOptions, SpaceMode, UrlRule, decode_in_place, decode_to_writer};

use crate::common::{generate_data, repeat_with_url};

const STREAM_SIZE: usize = 128 * 1024 * 1024;
// 1 MiB covers thousands of URL matches while keeping the colon-dense benches within seconds.
const COLON_DENSE_SIZE: usize = 1024 * 1024;
/// Colon-dense text with false scheme prefixes: bare colons, `http:`/`https:` without `//`,
/// single-slash forms, and `://` behind non-scheme halves.
const COLON_DENSE_TEXT: &str =
    "k:v http:a https:b htp://c htt://d htps://e http:/f https:/g ::: x:y ";

fn bench_options() -> DecodeOptions {
    DecodeOptions::new().with_space(SpaceMode::KeepEncoded)
}

/// Custom-prefix rule that forces the generic custom-prefix scanner. The colon-dense workload
/// contains no `ftp://`, so matched URL spans equal those of the default http/https matcher.
fn custom_prefix_options() -> DecodeOptions {
    bench_options().with_url(UrlRule::http().with_prefixes(["http://", "https://", "ftp://"]))
}

fn main() {
    let mut builder = RegistryBuilder::new()
        .bench(
            tourbillon::bench_with_setup(
                "decode_slice/slice_to_sink",
                || generate_data(STREAM_SIZE),
                |data: &Vec<u8>| {
                    let options = bench_options();
                    let mut sink = io::sink();
                    let changed = decode_to_writer(
                        black_box(data),
                        black_box(&mut sink),
                        black_box(&options),
                    )
                    .unwrap();
                    black_box(changed);
                },
            )
            .throughput(Throughput::Bytes(STREAM_SIZE as u64)),
        )
        .bench(
            tourbillon::bench_with_setup_mut(
                "decode_slice/in_place",
                || generate_data(STREAM_SIZE),
                |mut data: Vec<u8>| {
                    let options = bench_options();
                    let outcome =
                        decode_in_place(black_box(&mut data), black_box(&options)).unwrap();
                    black_box(outcome);
                },
            )
            .throughput(Throughput::Bytes(STREAM_SIZE as u64)),
        )
        // Both arms clone the same shared input per execution, so the interleaved ratio between
        // the clone-only baseline and the decode arm isolates decode cost from the harness clone.
        // Candidate is the clone-only arm so the expected verdict is `improved` and `cargo bench`
        // keeps exit code 0.
        .ab_pair(
            tourbillon::ab_pair_mut(
                "decode_slice/clone_vs_decode",
                || generate_data(STREAM_SIZE),
                |_: Vec<u8>| {},
                |mut data: Vec<u8>| {
                    let options = bench_options();
                    let outcome =
                        decode_in_place(black_box(&mut data), black_box(&options)).unwrap();
                    black_box(outcome);
                },
            )
            .with_arm_names("clone_only", "decode_in_place")
            .layout_copies(0)
            .throughput(Throughput::Bytes(STREAM_SIZE as u64)),
        );

    for (name, options) in [
        (
            "colon_dense/slice_to_sink/http_default",
            bench_options as fn() -> DecodeOptions,
        ),
        (
            "colon_dense/slice_to_sink/custom_prefixes",
            custom_prefix_options,
        ),
    ] {
        builder = builder.bench(
            tourbillon::bench_with_setup(
                name,
                || repeat_with_url(COLON_DENSE_TEXT, COLON_DENSE_SIZE),
                move |data: &Vec<u8>| {
                    let options = options();
                    let mut sink = io::sink();
                    let changed = decode_to_writer(
                        black_box(data),
                        black_box(&mut sink),
                        black_box(&options),
                    )
                    .unwrap();
                    assert!(changed);
                    black_box(changed);
                },
            )
            .throughput(Throughput::Bytes(COLON_DENSE_SIZE as u64)),
        );
    }
    tourbillon::main_with(builder);
}
