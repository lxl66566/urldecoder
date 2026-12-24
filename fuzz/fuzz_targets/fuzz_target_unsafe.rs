#![no_main]
use std::{borrow::Cow, sync::LazyLock};

use libfuzzer_sys::fuzz_target;
use memchr::memmem::Finder;
use regex::Regex;
use urldecoder::{
    DecodeOptions, SpaceMode, UrlRule, decode_bytes, decode_in_place, decode_str,
    stream::StreamDecoder,
};
use urlencoding::decode;

static REGEX: LazyLock<Regex> = LazyLock::new(|| {
    // Body may be empty before the final end-char; the library also matches a single-char body.
    Regex::new(r#"https?://[-A-Za-z0-9+&@#/%?=~_|!:,.;]*[-A-Za-z0-9+&@#/%=~_|]"#).unwrap()
});
static HTTP_FINDER: LazyLock<Finder<'static>> = LazyLock::new(|| Finder::new(b"http"));

#[allow(clippy::result_unit_err)]
fn decode_url_reference(
    code: &str,
    escape_space: bool,
    plus_as_space: bool,
) -> Result<(Cow<'_, str>, bool), ()> {
    if HTTP_FINDER.find(b"http").is_none() {
        return Ok((Cow::Borrowed(code), false));
    }

    let mut replaced = false;
    let mut decode_error = false;

    let result_cow = REGEX.replace_all(code, |caps: &regex::Captures| {
        if decode_error {
            return Cow::Borrowed("");
        }

        let url = &caps[0];
        let has_percent = url.rfind('%').is_some();
        let has_plus = plus_as_space && url.contains('+');
        if !has_percent && !has_plus {
            return Cow::Owned(url.to_owned());
        }

        let transform = |segment: &str| -> Option<String> {
            match decode(segment) {
                Ok(decoded_cow) => Some(if escape_space {
                    decoded_cow.replace(' ', "%20")
                } else {
                    decoded_cow.into_owned()
                }),
                Err(_) => None,
            }
        };

        let result = if plus_as_space {
            let mut parts = Vec::new();
            for segment in url.split('+') {
                let Some(decoded) = transform(segment) else {
                    decode_error = true;
                    return Cow::Borrowed("");
                };
                parts.push(decoded);
            }
            parts.join(" ")
        } else {
            let Some(decoded) = transform(url) else {
                decode_error = true;
                return Cow::Borrowed("");
            };
            decoded
        };

        if url != result {
            replaced = true;
        }
        Cow::Owned(result)
    });

    if decode_error { Err(()) } else { Ok((result_cow, replaced)) }
}

fn options(escape_space: bool) -> DecodeOptions {
    let options = DecodeOptions::new();
    if escape_space { options.with_space(SpaceMode::KeepEncoded) } else { options }
}

fn custom_options() -> DecodeOptions {
    DecodeOptions::new().with_url(UrlRule::http().with_prefixes(["ftp://", "https://"]))
}

fn test_basic(
    input_str: &str,
    ref_res: Result<&(Cow<str>, bool), &()>,
    options: &DecodeOptions,
    label: &str,
) {
    let my_res = decode_str(input_str, options);

    match (ref_res, my_res.as_ref()) {
        // Reference rejects the encoding while this implementation decoded it.
        (Err(_), Ok(res)) => {
            panic!(
                "\n[Safety Violation {label}]\nInput: {:?}\nRef Impl: Error (Invalid \
                 encoding)\nMy Impl: Ok({:?})\nExpectation: My Impl should also return Err.",
                input_str, res
            );
        },

        // Reference decoded successfully while this implementation errored.
        (Ok(ref_val), Err(e)) => {
            panic!(
                "\n[False Negative {label}]\nInput: {:?}\nRef Impl: Ok({:?})\nMy Impl: \
                 Error({:?})\n",
                input_str, ref_val, e
            );
        },

        (Err(_), Err(_)) => {},

        (Ok((ref_out, ref_changed)), Ok(my_out)) => {
            let my_changed = matches!(my_out, Cow::Owned(_));
            assert_eq!(
                my_out.as_ref(),
                ref_out.as_ref(),
                "\n[Output Mismatch {label}]\nInput: {:?}\nMy Output: {:?}\nRef Output: {:?}",
                input_str,
                my_out,
                ref_out
            );
            assert_eq!(
                my_changed, *ref_changed,
                "\n[Changed Flag Mismatch {label}]\nInput: {:?}",
                input_str
            );
        },
    }
}

fn test_in_place(
    mut input: Vec<u8>,
    ref_res: &(Cow<str>, bool),
    options: &DecodeOptions,
    label: &str,
) {
    let outcome = decode_in_place(&mut input, options).unwrap();
    let (my_res, my_changed) = (&input[..outcome.len], outcome.changed);

    assert_eq!(
        my_res,
        ref_res.0.as_bytes(),
        "\n[Output Mismatch {label}]\nInput: {:?}\nMy Output: {:?}\nRef Output: {:?}",
        input,
        my_res,
        ref_res.0
    );
    assert_eq!(
        my_changed, ref_res.1,
        "\n[Changed Flag Mismatch {label}]\nInput: {:?}",
        input
    );
}

fn test_stream(input_str: &str, options: &DecodeOptions, label: &str) {
    let bytes = input_str.as_bytes();
    let chunk_sizes: &[usize] = if bytes.len() <= 512 { &[1, 13, 64] } else { &[4096] };
    for &chunk_size in chunk_sizes {
        let whole = decode_bytes(bytes, options);
        let whole_changed = matches!(&whole, Ok(Cow::Owned(_)));
        let mut decoder = StreamDecoder::new(options.clone());
        let mut out = Vec::new();
        let mut push_error = None;
        for chunk in bytes.chunks(chunk_size) {
            if let Err(err) = decoder.push(chunk, &mut out) {
                push_error = Some(err);
                break;
            }
        }
        let streamed = match push_error {
            Some(err) => Err(err),
            None => decoder.finish(&mut out),
        };

        match (whole, streamed) {
            (Ok(whole), Ok(changed)) => {
                assert_eq!(
                    out,
                    whole.as_ref(),
                    "\n[Stream Output Mismatch {label} chunk={chunk_size}]\nInput: {:?}",
                    input_str
                );
                assert_eq!(
                    changed, whole_changed,
                    "\n[Stream Changed Flag Mismatch {label} chunk={chunk_size}]\nInput: {:?}",
                    input_str
                );
            },
            (Err(_), Err(_)) => {},
            (Ok(whole), Err(err)) => {
                panic!(
                    "\n[Stream False Negative {label} chunk={chunk_size}]\nInput: {:?}\nWhole: \
                     {:?}\nStream Error: {:?}",
                    input_str, whole, err
                );
            },
            (Err(err), Ok(changed)) => {
                panic!(
                    "\n[Stream Safety Violation {label} chunk={chunk_size}]\nInput: {:?}\nWhole \
                     Error: {:?}\nStream: Ok(changed={})",
                    input_str, err, changed
                );
            },
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(input_str) = std::str::from_utf8(data) {
        for (escape_space, plus_as_space, label) in [
            (false, false, "default"),
            (true, false, "keep-encoded"),
            (false, true, "plus-as-space"),
            (true, true, "keep-encoded-plus"),
        ] {
            let opts = options(escape_space).with_plus_as_space(plus_as_space);
            let reference = decode_url_reference(input_str, escape_space, plus_as_space);
            test_basic(input_str, reference.as_ref(), &opts, label);
            if let Ok(ref_val) = &reference {
                test_in_place(data.to_vec(), ref_val, &opts, label);
            }
            test_stream(input_str, &opts, label);
        }

        for escape_space in [false, true] {
            let strict_opts = options(escape_space).with_strict(true);
            let lenient_opts = options(escape_space);
            match (
                decode_str(input_str, &strict_opts),
                decode_str(input_str, &lenient_opts),
            ) {
                (Ok(strict_out), Ok(lenient_out)) => {
                    assert_eq!(
                        strict_out.as_ref(),
                        lenient_out.as_ref(),
                        "\n[Strict/Lenient Mismatch escape_space={escape_space}]\nInput: {:?}",
                        input_str
                    );
                    assert_eq!(
                        matches!(strict_out, Cow::Owned(_)),
                        matches!(lenient_out, Cow::Owned(_)),
                        "\n[Strict/Lenient Changed Flag Mismatch \
                         escape_space={escape_space}]\nInput: {:?}",
                        input_str
                    );
                },
                (Err(_), _) => {},
                (Ok(strict_out), Err(err)) => {
                    panic!(
                        "\n[Strict Accepted, Lenient Rejected \
                         escape_space={escape_space}]\nInput: {:?}\nStrict: {:?}\nLenient Error: \
                         {:?}",
                        input_str, strict_out, err
                    );
                },
            }
            test_stream(input_str, &strict_opts, "strict");
        }

        let custom = custom_options();
        test_stream(input_str, &custom, "custom-prefix");
        let custom_chars = DecodeOptions::new().with_url(
            UrlRule::http()
                .with_url_chars(
                    urldecoder::CharSet::DEFAULT_URL.union(urldecoder::CharSet::from_bytes(b"[]")),
                )
                .with_url_end_chars(
                    urldecoder::CharSet::DEFAULT_URL_END
                        .union(urldecoder::CharSet::from_bytes(b"]")),
                ),
        );
        test_stream(input_str, &custom_chars, "custom-chars");
    }
});
