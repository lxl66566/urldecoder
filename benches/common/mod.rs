const URL: &str = "https://2.com/1?q=%E5%A4%A9%E6%B0%94";
const RAW_TEXT: &str = "This is a standard chunk of text used to simulate the payload which acts \
                        as the ninety percent of the content stream. It contains spaces and \
                        normal sentences. ";

/// Build one pattern of 90% `filler` + 10% URL, repeated until at least `min_len` bytes.
pub fn repeat_with_url(filler: &str, min_len: usize) -> Vec<u8> {
    let url_len = URL.len();
    // Total = URL / 0.1
    let total_len = url_len * 10;
    let text_len = total_len - url_len;

    let mut pattern = String::with_capacity(total_len);
    while pattern.len() < text_len {
        let needed = text_len - pattern.len();
        if needed >= filler.len() {
            pattern.push_str(filler);
        } else {
            pattern.push_str(&filler[..needed]);
        }
    }
    pattern.push_str(URL);
    let pattern = pattern.into_bytes();

    let mut data = Vec::with_capacity(min_len.max(pattern.len()));
    while data.len() < min_len {
        let remain = min_len - data.len();
        let to_copy = remain.min(pattern.len());
        data.extend_from_slice(&pattern[..to_copy]);
    }
    data
}

/// Build one pattern of 90% plain text + 10% URL, repeated until at least `min_len` bytes.
pub fn generate_data(min_len: usize) -> Vec<u8> {
    repeat_with_url(RAW_TEXT, min_len)
}
