mod common;

use std::{hint::black_box, io::Write};

use tempfile::NamedTempFile;
use tourbillon::{RegistryBuilder, Throughput};
use urldecoder::{DecodeOptions, FileOptions, SpaceMode, WriteStrategy, decode_file};

use crate::common::generate_data;

const SMALL_FILE_SIZE: usize = 32 * 1024; // 32 KB
const LARGE_FILE_SIZE: usize = 10 * 1024 * 1024; // 10 MB

fn file_options() -> FileOptions {
    FileOptions::new().with_decode(DecodeOptions::new().with_space(SpaceMode::KeepEncoded))
}

fn main() {
    let mut builder = RegistryBuilder::new();

    for (prefix, size) in [("small", SMALL_FILE_SIZE), ("large", LARGE_FILE_SIZE)] {
        // dry run: read-only, the same file serves every iteration
        builder = builder.bench(
            tourbillon::bench_with_setup(
                &format!("decode_file_{prefix}_dry_run"),
                move || {
                    let mut temp = NamedTempFile::new().unwrap();
                    temp.write_all(&generate_data(size)).unwrap();
                    temp.into_temp_path()
                },
                |path: &tempfile::TempPath| {
                    let options = file_options().with_dry_run(true);
                    let outcome = decode_file(path, &options).unwrap();
                    assert!(outcome.changed);
                },
            )
            .throughput(Throughput::Bytes(size as u64)),
        );

        for (strategy_name, strategy) in [
            ("atomic", WriteStrategy::Atomic),
            ("in_place", WriteStrategy::InPlace),
        ] {
            // real run: the file is rewritten each iteration, so each one gets a fresh file
            builder = builder.bench(
                tourbillon::bench_with_setup(
                    &format!("decode_file_{prefix}/{strategy_name}"),
                    move || generate_data(size),
                    move |data: &Vec<u8>| {
                        let options = file_options().with_strategy(strategy);
                        let mut temp = NamedTempFile::new().unwrap();
                        temp.write_all(data).unwrap();
                        let outcome = decode_file(temp.path(), &options).unwrap();
                        black_box(outcome);
                    },
                )
                .throughput(Throughput::Bytes(size as u64)),
            );
        }
    }

    tourbillon::main_with(builder);
}
