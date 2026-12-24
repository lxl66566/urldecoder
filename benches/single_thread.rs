mod common;

use std::{hint::black_box, io};

use tourbillon::{RegistryBuilder, Throughput};
use urldecoder::{DecodeOptions, SpaceMode, decode_in_place, decode_to_writer};

use crate::common::generate_data;

const STREAM_SIZE: usize = 128 * 1024 * 1024;

fn bench_options() -> DecodeOptions {
    DecodeOptions::new().with_space(SpaceMode::KeepEncoded)
}

fn main() {
    let builder = RegistryBuilder::new()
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
        );
    tourbillon::main_with(builder);
}
