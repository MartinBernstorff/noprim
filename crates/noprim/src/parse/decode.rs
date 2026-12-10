//! `Path.read_text()` under a UTF-8 locale: strict UTF-8, then universal newlines.

/// Decode `bytes` as `Path.read_text()` would, or return `UnicodeDecodeError.reason`.
pub fn decode_source(bytes: &[u8]) -> Result<String, String> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(universal_newlines(text)),
        Err(error) => Err(reason(bytes[error.valid_up_to()], error.error_len()).to_string()),
    }
}

/// CPython's UTF-8 decoder names the first bad byte the way it was rejected: a byte
/// that can never start a sequence, a sequence cut short by the end of input, or a
/// sequence broken by a byte that cannot continue it (which covers overlongs and
/// surrogates, since those are rejected at their second byte).
fn reason(first: u8, error_len: Option<usize>) -> &'static str {
    if (0x80..=0xC1).contains(&first) || first >= 0xF5 {
        "invalid start byte"
    } else if error_len.is_none() {
        "unexpected end of data"
    } else {
        "invalid continuation byte"
    }
}

fn universal_newlines(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}
