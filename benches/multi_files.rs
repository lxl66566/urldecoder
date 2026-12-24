mod common;

use std::{
    fs::File,
    io::{BufWriter, Write},
    path::PathBuf,
    sync::LazyLock,
};

use tempfile::TempDir;
use tourbillon::{RegistryBuilder, Throughput};
use urldecoder::{FileOptions, decode_files};

use crate::common::generate_data;

const FILE_COUNT: usize = 32;
const MIN_FILE_SIZE: usize = 32 * 1024; // 32 KB

static FILE_CONTENT: LazyLock<Vec<u8>> = LazyLock::new(|| generate_data(MIN_FILE_SIZE));

fn total_bytes() -> u64 {
    FILE_CONTENT.len() as u64 * FILE_COUNT as u64
}

fn prepare_test_env() -> (TempDir, Vec<PathBuf>) {
    let dir = tempfile::tempdir().expect("failed to create temp dir");

    let paths: Vec<PathBuf> = (0..FILE_COUNT)
        .map(|i| {
            let file_path = dir.path().join(format!("test_file_{i}.txt"));
            let mut f = BufWriter::new(File::create(&file_path).unwrap());
            f.write_all(&FILE_CONTENT).unwrap();
            f.flush().unwrap();
            file_path
        })
        .collect();

    (dir, paths)
}

fn main() {
    let builder = RegistryBuilder::new()
        // dry run: read-only, files can be reused across iterations
        .bench(
            tourbillon::bench_with_setup(
                "decode_throughput/rayon_dry_run",
                prepare_test_env,
                |env: &(TempDir, Vec<PathBuf>)| {
                    let options = FileOptions::new().with_dry_run(true);
                    for result in decode_files(&env.1, &options) {
                        assert!(result.unwrap().changed);
                    }
                },
            )
            .throughput(Throughput::Bytes(total_bytes())),
        )
        // real run: files are mutated, so each iteration needs a fresh directory
        .bench(
            tourbillon::bench_fn("decode_throughput/rayon", || {
                let (_dir, paths) = prepare_test_env();
                for result in decode_files(&paths, &FileOptions::new()) {
                    assert!(result.unwrap().changed);
                }
            })
            .throughput(Throughput::Bytes(total_bytes())),
        );
    tourbillon::main_with(builder);
}
