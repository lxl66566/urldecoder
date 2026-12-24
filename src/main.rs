#![cfg(feature = "bin")]
use std::{
    io::{self, Write as _},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use clap::{ArgAction, Parser};
use glob::glob;
use rayon::prelude::*;
use snafu::{ResultExt, whatever};
use urldecoder::{
    DecodeOptions, FileOptions, Observer, SpaceMode, decode_file, decode_file_with_observer,
};

#[derive(Parser)]
#[command(author, version, about, long_about = None, after_help = r#"Examples:
urldecoder test/t.md        # decode test/t.md
urldecoder *.md -e my.md    # decode all markdown files in current folder except `my.md`
urldecoder **/*             # decode all files recursively in current folder
"#)]
struct Cli {
    /// Files to process, allows wildcard pattern
    #[clap(required = true)]
    files: Vec<String>,

    /// Show result only, without overwrite
    #[arg(short, long)]
    dry_run: bool,

    /// Do not print decode result to console
    #[arg(short, long)]
    no_output: bool,

    /// Exclude file or folder by relative path prefix
    #[arg(short, long, action = ArgAction::Append)]
    exclude: Vec<PathBuf>,

    /// Do not decode `%20` to space
    #[arg(long)]
    escape_space: bool,
}

#[inline]
fn in_exclude(exclude: &[PathBuf], path: &Path) -> bool {
    let comps: Vec<_> = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    exclude.iter().any(|p| {
        let pat: Vec<_> = p
            .components()
            .filter(|c| !matches!(c, Component::CurDir))
            .collect();
        if pat.is_empty() {
            return false;
        }
        if !p.is_relative() {
            return comps.starts_with(&pat);
        }
        // A relative exclude entry matches when it appears as a contiguous
        // component sequence anywhere inside the path, so that e.g.
        // "node_modules" excludes nested directories and works even when the
        // glob pattern yields absolute paths.
        comps.windows(pat.len()).any(|w| w == pat.as_slice())
    })
}

const DIFF_ORIG_LIMIT: usize = 768;
const DIFF_RES_LIMIT: usize = 256;
const ELLIPSIS: &[u8] = b"...";

struct DiffObserver;

impl Observer for DiffObserver {
    fn on_change(&mut self, original: &[u8], decoded: &[u8]) {
        let stdout = io::stdout();
        let mut out = io::BufWriter::new(stdout.lock());
        let _ = write_diff(&mut out, original, decoded);
        let _ = out.flush();
    }
}

fn write_diff<W: io::Write>(out: &mut W, original: &[u8], decoded: &[u8]) -> io::Result<()> {
    out.write_all(b"\x1b[31m- ")?;
    write_truncated(out, original, DIFF_ORIG_LIMIT)?;
    out.write_all(b"\x1b[0m\n\x1b[32m+ ")?;
    write_truncated(out, decoded, DIFF_RES_LIMIT)?;
    out.write_all(b"\x1b[0m\n")
}

fn write_truncated<W: io::Write>(out: &mut W, bytes: &[u8], limit: usize) -> io::Result<()> {
    if bytes.len() > limit {
        out.write_all(&bytes[..limit])?;
        out.write_all(ELLIPSIS)
    } else {
        out.write_all(bytes)
    }
}

fn main() -> Result<(), snafu::Whatever> {
    let mut cli = Cli::parse();

    cli.exclude.push("node_modules".into());

    let decode = DecodeOptions::new().with_space(if cli.escape_space {
        SpaceMode::KeepEncoded
    } else {
        SpaceMode::Decode
    });
    let options = FileOptions::new()
        .with_decode(decode)
        .with_dry_run(cli.dry_run);

    process_directory(&cli.files, &cli.exclude, &options, cli.no_output)?;

    Ok(())
}

fn process_directory(
    files: &[String],
    exclude: &[PathBuf],
    options: &FileOptions,
    quiet: bool,
) -> Result<(), snafu::Whatever> {
    let mut paths = Vec::new();
    for pattern in files {
        for entry in glob(pattern).with_whatever_context(|e| format!("Glob pattern error: {e}"))? {
            let path = entry.with_whatever_context(|e| format!("Glob traversal error: {e}"))?;
            if path.is_file() && !in_exclude(exclude, &path) {
                paths.push(path);
            }
        }
    }

    paths.sort_unstable();
    paths.dedup();

    if paths.is_empty() {
        println!("No files found.");
        return Ok(());
    }

    let processed_count = AtomicUsize::new(0);
    let changed_count = AtomicUsize::new(0);
    let failed_count = AtomicUsize::new(0);

    paths.par_iter().for_each(|path| {
        let result = if quiet {
            decode_file(path, options)
        } else {
            let mut observer = DiffObserver;
            decode_file_with_observer(path, options, &mut observer)
        };
        match result {
            Ok(outcome) => {
                processed_count.fetch_add(1, Ordering::Relaxed);
                if outcome.changed {
                    changed_count.fetch_add(1, Ordering::Relaxed);
                    if !quiet {
                        println!("Processed File: {}", path.display());
                    }
                }
            },
            Err(e) => {
                failed_count.fetch_add(1, Ordering::Relaxed);
                eprintln!("ERROR processing {}: {}", path.display(), e);
            },
        }
    });

    let processed = processed_count.load(Ordering::Relaxed);
    let changed = changed_count.load(Ordering::Relaxed);
    let failed = failed_count.load(Ordering::Relaxed);
    if failed == 0 {
        println!("Processed {processed} files, {changed} files changed.");
        return Ok(());
    }
    println!("Processed {processed} files, {changed} files changed, {failed} files failed.");
    whatever!("Failed to process {failed} file(s)")
}

#[cfg(all(test, feature = "bin"))]
mod tests {
    use std::fs;

    use tempfile::TempDir;
    use urldecoder::decode_str;

    use super::*;

    #[test]
    fn test_in_exclude() {
        let pattern = PathBuf::from("path/to/file.txt");

        let exclude: Vec<PathBuf> = Vec::new();
        assert!(!in_exclude(&exclude, &pattern));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("path/to")];
        assert!(in_exclude(&exclude, &pattern));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("other/path")];
        assert!(!in_exclude(&exclude, &pattern));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("path/to"), PathBuf::from("some/other")];
        assert!(in_exclude(&exclude, &pattern));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("/other/path"), PathBuf::from("some/other")];
        assert!(!in_exclude(&exclude, &pattern));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("fi")];
        let pattern = PathBuf::from("file.txt");
        assert!(!in_exclude(&exclude, &pattern));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("node_modules")];
        assert!(in_exclude(
            &exclude,
            Path::new("/tmp/project/node_modules/pkg/a.js")
        ));
        assert!(!in_exclude(
            &exclude,
            Path::new("/tmp/project/node_modules_extra/a.js")
        ));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("./path/to")];
        assert!(in_exclude(&exclude, Path::new("path/to/file.txt")));
        assert!(in_exclude(&exclude, Path::new("./path/to/file.txt")));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("path/to/")];
        assert!(in_exclude(&exclude, Path::new("path/to/file.txt")));

        let exclude: Vec<PathBuf> = vec![PathBuf::from("")];
        assert!(!in_exclude(&exclude, Path::new("file.txt")));
    }

    #[test]
    fn exclude_and_recursive_test() {
        let test_str = "https://www.baidu.com/s?ie=UTF-8&wd=%E5%A4%A9%E6%B0%94";
        let temp = TempDir::new().unwrap();
        let test_path = PathBuf::from(temp.as_ref());
        let t1 = test_path.join("test1.txt");
        let mut t2 = test_path.join("test2");
        fs::create_dir(&t2).unwrap();
        t2 = t2.join("test2.txt");
        let t3 = test_path.join("exclude.txt");
        fs::write(&t1, test_str).unwrap();
        fs::write(&t2, test_str).unwrap();
        fs::write(&t3, test_str).unwrap();

        process_directory(
            &[test_path.join("**/*").to_string_lossy().to_string()],
            &[test_path.join("exclude.txt")],
            &FileOptions::new(),
            true,
        )
        .unwrap();

        let expected = decode_str(test_str, &DecodeOptions::new()).unwrap();
        assert_eq!(fs::read_to_string(t1).unwrap(), expected);
        assert_eq!(fs::read_to_string(t2).unwrap(), expected);
        assert_eq!(fs::read_to_string(t3).unwrap(), test_str);
    }

    #[test]
    fn duplicate_pattern_dedup_test() {
        let test_str = "https://www.baidu.com/s?ie=UTF-8&wd=%E5%A4%A9%E6%B0%94";
        let temp = TempDir::new().unwrap();
        let t1 = temp.path().join("test1.txt");
        fs::write(&t1, test_str).unwrap();

        let pattern = t1.to_string_lossy().to_string();
        process_directory(&[pattern.clone(), pattern], &[], &FileOptions::new(), true).unwrap();

        let expected = decode_str(test_str, &DecodeOptions::new()).unwrap();
        assert_eq!(fs::read_to_string(&t1).unwrap(), expected);
    }

    #[test]
    fn failing_file_reports_error_and_continues_processing() {
        let temp = TempDir::new().unwrap();
        let good = temp.path().join("good.txt");
        let bad = temp.path().join("bad.txt");
        fs::write(&good, "https://a.com/%41").unwrap();
        fs::write(&bad, "https://a.com/%ZZ").unwrap();

        let options = FileOptions::new().with_decode(DecodeOptions::new().with_strict(true));
        let err = process_directory(
            &[temp.path().join("**/*").to_string_lossy().to_string()],
            &[],
            &options,
            true,
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "Failed to process 1 file(s)");
        assert_eq!(fs::read_to_string(&good).unwrap(), "https://a.com/A");
        assert_eq!(fs::read_to_string(&bad).unwrap(), "https://a.com/%ZZ");
    }

    #[test]
    fn escape_space_dry_run_leaves_file_unchanged() {
        let input = "https://a.com/%20%41";
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("a.txt");
        fs::write(&path, input).unwrap();
        let pattern = path.to_string_lossy().to_string();
        let decode = DecodeOptions::new().with_space(SpaceMode::KeepEncoded);

        process_directory(
            std::slice::from_ref(&pattern),
            &[],
            &FileOptions::new()
                .with_decode(decode.clone())
                .with_dry_run(true),
            true,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), input);

        process_directory(
            &[pattern],
            &[],
            &FileOptions::new().with_decode(decode),
            true,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "https://a.com/%20A");
    }
}
