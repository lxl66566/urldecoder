#![no_main]
use std::{borrow::Cow, sync::LazyLock};

use libfuzzer_sys::fuzz_target;
use memchr::memmem::Finder;
use regex::Regex;
use urldecoder::{DecodeOptions, SpaceMode, decode_in_place, decode_str};
use urlencoding::decode;

static REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"https?://[-A-Za-z0-9+&@#/%?=~_|!:,.;]+[-A-Za-z0-9+&@#/%=~_|]"#).unwrap()
});
static HTTP_FINDER: LazyLock<Finder<'static>> = LazyLock::new(|| Finder::new(b"http"));

#[allow(clippy::result_unit_err)]
pub fn decode_url_strict(code: &str, escape_space: bool) -> Result<(Cow<'_, str>, bool), ()> {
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
        if url.rfind('%').is_none() {
            return Cow::Owned(url.to_owned());
        }

        match decode(url) {
            Ok(decoded_cow) => {
                let result = if escape_space {
                    decoded_cow.replace(' ', "%20")
                } else {
                    decoded_cow.into_owned()
                };

                if url != result {
                    replaced = true;
                }
                Cow::Owned(result)
            }
            Err(_) => {
                decode_error = true;
                Cow::Borrowed("")
            }
        }
    });

    if decode_error {
        Err(())
    } else {
        Ok((result_cow, replaced))
    }
}

fn options(escape_space: bool) -> DecodeOptions {
    let options = DecodeOptions::new();
    if escape_space {
        options.with_space(SpaceMode::KeepEncoded)
    } else {
        options
    }
}

fn test_basic(input_str: &str, ref_res: Result<&(Cow<str>, bool), &()>, escape_space: bool) {
    let my_res = decode_str(input_str, &options(escape_space));

    match (ref_res, my_res.as_ref()) {
        // Reference rejects the encoding while this implementation decoded it.
        (Err(_), Ok(res)) => {
            panic!(
                "\n[Safety Violation]\nInput: {:?}\nRef Impl: Error (Invalid encoding)\nMy Impl: Ok({:?})\nExpectation: My Impl should also return Err.",
                input_str, res
            );
        }

        // Reference decoded successfully while this implementation errored.
        (Ok(ref_val), Err(e)) => {
            panic!(
                "\n[False Negative]\nInput: {:?}\nRef Impl: Ok({:?})\nMy Impl: Error({:?})\n",
                input_str, ref_val, e
            );
        }

        (Err(_), Err(_)) => {}

        (Ok((ref_out, ref_changed)), Ok(my_out)) => {
            let my_changed = matches!(my_out, Cow::Owned(_));
            assert_eq!(
                my_out.as_ref(),
                ref_out.as_ref(),
                "\n[Output Mismatch escape_space={}]\nInput: {:?}\nMy Output: {:?}\nRef Output: {:?}",
                escape_space,
                input_str,
                my_out,
                ref_out
            );
            assert_eq!(
                my_changed, *ref_changed,
                "\n[Changed Flag Mismatch escape_space={}]\nInput: {:?}",
                escape_space, input_str
            );
        }
    }
}

fn test_in_place(mut input: Vec<u8>, ref_res: (Cow<str>, bool), escape_space: bool) {
    let outcome = decode_in_place(&mut input, &options(escape_space)).unwrap();
    let (my_res, my_changed) = (&input[..outcome.len], outcome.changed);

    assert_eq!(
        my_res,
        ref_res.0.as_bytes(),
        "\n[Output Mismatch escape_space={}]\nInput: {:?}\nMy Output: {:?}\nRef Output: {:?}",
        escape_space,
        input,
        my_res,
        ref_res.0
    );
    assert_eq!(
        my_changed, ref_res.1,
        "\n[Changed Flag Mismatch escape_space={}]\nInput: {:?}",
        escape_space, input
    );
}

fuzz_target!(|data: &[u8]| {
    if let Ok(input_str) = std::str::from_utf8(data) {
        let expected = decode_url_strict(input_str, false);
        let expected_escape_space = decode_url_strict(input_str, true);
        test_basic(input_str, expected.as_ref(), false);
        test_basic(input_str, expected_escape_space.as_ref(), true);
        if let Ok(expected) = expected {
            test_in_place(data.to_vec(), expected, false);
            test_in_place(data.to_vec(), expected_escape_space.unwrap(), true);
        }
    }
});
