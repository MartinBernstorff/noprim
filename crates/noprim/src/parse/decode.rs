use core::str;

pub fn source(bytes: &[u8]) -> Result<String, String> {
    match str::from_utf8(bytes) {
        Ok(text) => Ok(universal_newlines(text)),
        Err(error) => {
            let first = bytes.get(error.valid_up_to()).copied().unwrap_or_default();
            Err(reason(first, error.error_len()).to_owned())
        }
    }
}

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
        return text.to_owned();
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}
