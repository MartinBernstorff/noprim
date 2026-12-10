//! The SyntaxWarnings `ast.parse` emits, and what Python's `warnings` machinery in the
//! noprim CLI process does with them: the filters `PYTHONWARNINGS` installs, the
//! per-process "once" registry, and `warnings.formatwarning`'s two-line output with the
//! source line `linecache` re-reads from disk.
//!
//! `ast.parse` warns through `PyErr_WarnExplicitObject` with no registry, so the
//! "default" and "module" actions print every occurrence; only "once" deduplicates.

use std::collections::HashSet;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Default,
    Always,
    Ignore,
    Module,
    Once,
    Error,
}

/// One warning as `ast.parse` raised it, with the action the filters chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxWarning {
    pub lineno: u32,
    pub msg: String,
    pub action: Action,
}

#[derive(Debug)]
struct Filter {
    action: Action,
    /// Lowercased literal the message must start with (`re.escape`, `re.I`, `match`).
    message: Option<String>,
    /// Whether the category is SyntaxWarning or one of its bases.
    category_matches: bool,
    /// The module (the filename without `.py`) must equal this.
    module: Option<String>,
    lineno: u64,
}

static FILTERS: OnceLock<Vec<Filter>> = OnceLock::new();
static ONCE: Mutex<Option<HashSet<String>>> = Mutex::new(None);

thread_local! {
    static FILENAME: std::cell::RefCell<String> = std::cell::RefCell::new("<unknown>".into());
}

/// Run `work` with `filename` as the name `ast.parse` is given, which warnings carry.
pub fn with_filename<T>(filename: &str, work: impl FnOnce() -> T) -> T {
    let previous = FILENAME.with(|f| std::mem::replace(&mut *f.borrow_mut(), filename.into()));
    let result = work();
    FILENAME.with(|f| *f.borrow_mut() = previous);
    result
}

pub(super) fn current_filename() -> String {
    FILENAME.with(|f| f.borrow().clone())
}

/// Whether any filter could turn a SyntaxWarning into an error.
pub(super) fn errors_possible() -> bool {
    FILTERS.get().is_some_and(|filters| {
        filters
            .iter()
            .any(|f| f.action == Action::Error && f.category_matches)
    })
}

/// What the filters decide for one warning, as `warn_explicit` would.
#[derive(Clone, Debug)]
pub(super) struct Policy {
    module: String,
    /// Overrides the filters, for tests.
    force: Option<Action>,
}

impl Policy {
    pub fn for_filename(filename: &str) -> Policy {
        // `normalize_module`: the filename minus a `.py` suffix.
        let module = match filename.strip_suffix(".py") {
            Some(stem) if filename.chars().count() >= 3 => stem.to_string(),
            _ if filename.is_empty() => "<unknown>".to_string(),
            _ => filename.to_string(),
        };
        Policy {
            module,
            force: None,
        }
    }

    #[cfg(test)]
    pub fn forcing(action: Action) -> Policy {
        Policy {
            module: "<unknown>".into(),
            force: Some(action),
        }
    }

    pub fn action(&self, msg: &str, lineno: u32) -> Action {
        if let Some(action) = self.force {
            return action;
        }
        let filters = FILTERS.get().map_or(&[][..], Vec::as_slice);
        for filter in filters {
            let message_ok = filter
                .message
                .as_ref()
                .is_none_or(|prefix| msg.to_lowercase().starts_with(prefix.as_str()));
            let module_ok = filter.module.as_ref().is_none_or(|m| *m == self.module);
            let lineno_ok = filter.lineno == 0 || filter.lineno == u64::from(lineno);
            if message_ok && module_ok && filter.category_matches && lineno_ok {
                return filter.action;
            }
        }
        Action::Default
    }
}

const WARNING_CLASSES: &[&str] = &[
    "BytesWarning",
    "DeprecationWarning",
    "EncodingWarning",
    "FutureWarning",
    "ImportWarning",
    "PendingDeprecationWarning",
    "ResourceWarning",
    "RuntimeWarning",
    "SyntaxWarning",
    "UnicodeWarning",
    "UserWarning",
    "Warning",
];

/// Builtins that exist but are not Warning subclasses.
const OTHER_BUILTINS: &str = "ArithmeticError AssertionError AttributeError BaseException \
    BaseExceptionGroup BlockingIOError BrokenPipeError BufferError ChildProcessError \
    ConnectionAbortedError ConnectionError ConnectionRefusedError ConnectionResetError EOFError \
    Ellipsis EnvironmentError Exception ExceptionGroup False FileExistsError FileNotFoundError \
    FloatingPointError GeneratorExit IOError ImportError IndentationError IndexError \
    InterruptedError IsADirectoryError KeyError KeyboardInterrupt LookupError MemoryError \
    ModuleNotFoundError NameError None NotADirectoryError NotImplemented NotImplementedError \
    OSError OverflowError PermissionError ProcessLookupError PythonFinalizationError \
    RecursionError ReferenceError RuntimeError StopAsyncIteration StopIteration SyntaxError \
    SystemError SystemExit TabError TimeoutError True TypeError UnboundLocalError \
    UnicodeDecodeError UnicodeEncodeError UnicodeError UnicodeTranslateError ValueError \
    ZeroDivisionError _IncompleteInputError __build_class__ __debug__ __doc__ __import__ \
    __loader__ __name__ __package__ __spec__ abs aiter all anext any ascii bin bool \
    breakpoint bytearray bytes callable chr classmethod compile complex copyright credits \
    delattr dict dir divmod enumerate eval exec exit filter float format frozenset getattr \
    globals hasattr hash help hex id input int isinstance issubclass iter len license list \
    locals map max memoryview min next object oct open ord pow print property quit range \
    repr reversed round set setattr slice sorted staticmethod str sum super tuple type vars zip";

/// Python's `repr` of a str, enough for option error messages.
fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if !super::tokenizer::is_printable(c as u32) => {
                let n = c as u32;
                if n < 0x100 {
                    out.push_str(&format!("\\x{n:02x}"));
                } else if n < 0x10000 {
                    out.push_str(&format!("\\u{n:04x}"));
                } else {
                    out.push_str(&format!("\\U{n:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `str.strip()`: Python's whitespace also covers the four separators U+001C..U+001F.
pub(super) fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// `warnings._setoption` for one `-W`/`PYTHONWARNINGS` item.
fn parse_option(arg: &str) -> Result<Filter, String> {
    let mut parts: Vec<&str> = arg.split(':').collect();
    if parts.len() > 5 {
        return Err(format!("too many fields (max 5): {}", py_repr(arg)));
    }
    parts.resize(5, "");
    let [action, message, category, module, lineno] = [0, 1, 2, 3, 4].map(|i| py_strip(parts[i]));
    let action = if action.is_empty() {
        Action::Default
    } else {
        [
            ("default", Action::Default),
            ("always", Action::Always),
            ("all", Action::Always),
            ("ignore", Action::Ignore),
            ("module", Action::Module),
            ("once", Action::Once),
            ("error", Action::Error),
        ]
        .iter()
        .find(|(name, _)| name.starts_with(action))
        .map(|(_, a)| *a)
        .ok_or_else(|| format!("invalid action: {}", py_repr(action)))?
    };
    let category_matches = if category.is_empty() {
        true
    } else {
        let (module_name, class) = match category.rsplit_once('.') {
            Some((m, c)) => (Some(m), c),
            None => (None, category),
        };
        match module_name {
            // Anything outside builtins would need an import; treat it as a category
            // that exists and is not SyntaxWarning's.
            Some(m) if m != "builtins" => false,
            _ => {
                if WARNING_CLASSES.contains(&class) {
                    matches!(class, "SyntaxWarning" | "Warning")
                } else if OTHER_BUILTINS.split_whitespace().any(|b| b == class) {
                    return Err(format!("invalid warning category: {}", py_repr(category)));
                } else {
                    return Err(format!("unknown warning category: {}", py_repr(category)));
                }
            }
        }
    };
    let lineno = if lineno.is_empty() {
        0
    } else {
        lineno
            .replace('_', "")
            .trim_start_matches('+')
            .parse::<u64>()
            .map_err(|_| format!("invalid lineno {}", py_repr(lineno)))?
    };
    Ok(Filter {
        action,
        message: (!message.is_empty()).then(|| message.to_lowercase()),
        category_matches,
        module: (!module.is_empty()).then(|| module.to_string()),
        lineno,
    })
}

/// Install the filters `PYTHONWARNINGS` asks for, as the interpreter does at startup.
/// Returns the lines Python prints for options it rejects, in order.
pub fn configure(pythonwarnings: Option<&str>) -> Vec<String> {
    let mut filters = Vec::new();
    let mut complaints = Vec::new();
    for item in pythonwarnings
        .unwrap_or("")
        .split(',')
        .filter(|i| !i.is_empty())
    {
        match parse_option(item) {
            // Each option is inserted at the front, so later ones win.
            Ok(filter) => filters.insert(0, filter),
            Err(message) => complaints.push(format!("Invalid -W option ignored: {message}")),
        }
    }
    let _ = FILTERS.set(filters);
    complaints
}

/// `tokenize.open` + `readlines`, as `linecache.updatecache` reads a file.
fn linecache_lines(filename: &str) -> Vec<String> {
    if filename.is_empty() || (filename.starts_with('<') && filename.ends_with('>')) {
        return Vec::new();
    }
    let Ok(bytes) = std::fs::read(filename) else {
        return Vec::new();
    };
    let Some(text) = decode_for_linecache(&bytes) else {
        return Vec::new();
    };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    match lines.last_mut() {
        None => lines.push("\n".into()),
        Some(last) if !last.ends_with('\n') => last.push('\n'),
        _ => {}
    }
    lines
}

/// `tokenize.detect_encoding`, then a strict decode.
fn decode_for_linecache(bytes: &[u8]) -> Option<String> {
    let (bom, body) = match bytes.strip_prefix(b"\xef\xbb\xbf") {
        Some(rest) => (true, rest),
        None => (false, bytes),
    };
    let mut lines = body.split_inclusive(|&b| b == b'\n');
    let mut encoding = None;
    if let Some(first) = lines.next() {
        encoding = find_cookie(first, bom)?;
        if encoding.is_none() && is_blank(first) {
            if let Some(second) = lines.next() {
                encoding = find_cookie(second, bom)?;
            }
        }
    }
    match encoding.as_deref().unwrap_or("utf-8") {
        "utf-8" => String::from_utf8(body.to_vec()).ok(),
        "iso-8859-1" => Some(body.iter().map(|&b| char::from(b)).collect()),
        // Other ASCII-compatible codecs agree with this when the file is ASCII; the
        // rest cannot be told apart from a failed read here.
        name if ascii_compatible(name) => body
            .is_ascii()
            .then(|| String::from_utf8_lossy(body).into_owned()),
        _ => None,
    }
}

/// Codec names `codecs.lookup` knows (CPython 3.13's `encodings` package).
const CODECS: &str = "037 1026 1125 1140 1250 1251 1252 1253 1254 1255 1256 1257 1258 273 424 \
    437 500 646 775 850 852 855 857 858 860 861 862 863 864 865 866 869 8859 932 936 949 950 \
    ansi_x3.4_1968 ansi_x3.4_1986 ansi_x3_4_1968 arabic ascii asmo_708 base64 base64_codec \
    base_64 big5 big5_hkscs big5_tw big5hkscs bz2 bz2_codec charmap chinese cp037 cp1006 \
    cp1026 cp1051 cp1125 cp1140 cp1250 cp1251 cp1252 cp1253 cp1254 cp1255 cp1256 cp1257 \
    cp1258 cp1361 cp154 cp273 cp367 cp424 cp437 cp500 cp65001 cp720 cp737 cp775 cp819 cp850 \
    cp852 cp855 cp856 cp857 cp858 cp860 cp861 cp862 cp863 cp864 cp865 cp866 cp866u cp869 \
    cp874 cp875 cp932 cp936 cp949 cp950 cp_gr cp_is csascii csbig5 csibm037 csibm1026 \
    csibm273 csibm424 csibm500 csibm855 csibm857 csibm858 csibm860 csibm861 csibm863 \
    csibm864 csibm865 csibm866 csibm869 csiso2022jp csiso2022kr csiso58gb231280 csisolatin1 \
    csisolatin2 csisolatin3 csisolatin4 csisolatin5 csisolatin6 csisolatinarabic \
    csisolatincyrillic csisolatingreek csisolatinhebrew cskoi8r cspc775baltic \
    cspc850multilingual cspc862latinhebrew cspc8codepage437 cspcp852 csptcp154 csshiftjis \
    cyrillic cyrillic_asian ebcdic_cp_be ebcdic_cp_ca ebcdic_cp_ch ebcdic_cp_he ebcdic_cp_nl \
    ebcdic_cp_us ebcdic_cp_wt ecma_114 ecma_118 elot_928 euc_cn euc_jis2004 euc_jis_2004 \
    euc_jisx0213 euc_jp euc_kr euccn eucgb2312_cn eucjis2004 eucjisx0213 eucjp euckr gb18030 \
    gb18030_2000 gb2312 gb2312_1980 gb2312_80 gbk greek greek8 hebrew hex hex_codec hkscs \
    hp_roman8 hz hz_gb hz_gb_2312 hzgb ibm037 ibm039 ibm1026 ibm1051 ibm1125 ibm1140 ibm273 \
    ibm367 ibm424 ibm437 ibm500 ibm775 ibm819 ibm850 ibm852 ibm855 ibm857 ibm858 ibm860 \
    ibm861 ibm862 ibm863 ibm864 ibm865 ibm866 ibm869 idna iso2022_jp iso2022_jp_1 \
    iso2022_jp_2 iso2022_jp_2004 iso2022_jp_3 iso2022_jp_ext iso2022_kr iso2022jp \
    iso2022jp_1 iso2022jp_2 iso2022jp_2004 iso2022jp_3 iso2022jp_ext iso2022kr iso646_us \
    iso8859 iso8859_1 iso8859_10 iso8859_11 iso8859_13 iso8859_14 iso8859_15 iso8859_16 \
    iso8859_2 iso8859_3 iso8859_4 iso8859_5 iso8859_6 iso8859_7 iso8859_8 iso8859_9 \
    iso_2022_jp iso_2022_jp_1 iso_2022_jp_2 iso_2022_jp_2004 iso_2022_jp_3 iso_2022_jp_ext \
    iso_2022_kr iso_646.irv_1991 iso_8859_1 iso_8859_10 iso_8859_10_1992 iso_8859_11 \
    iso_8859_11_2001 iso_8859_13 iso_8859_14 iso_8859_14_1998 iso_8859_15 iso_8859_16 \
    iso_8859_16_2001 iso_8859_1_1987 iso_8859_2 iso_8859_2_1987 iso_8859_3 iso_8859_3_1988 \
    iso_8859_4 iso_8859_4_1988 iso_8859_5 iso_8859_5_1988 iso_8859_6 iso_8859_6_1987 \
    iso_8859_7 iso_8859_7_1987 iso_8859_8 iso_8859_8_1988 iso_8859_9 iso_8859_9_1989 \
    iso_celtic iso_ir_100 iso_ir_101 iso_ir_109 iso_ir_110 iso_ir_126 iso_ir_127 iso_ir_138 \
    iso_ir_144 iso_ir_148 iso_ir_157 iso_ir_166 iso_ir_199 iso_ir_226 iso_ir_58 iso_ir_6 \
    jisx0213 johab koi8_r koi8_t koi8_u korean ks_c_5601 ks_c_5601_1987 ks_x_1001 ksc5601 \
    ksx1001 kz1048 kz_1048 l1 l10 l2 l3 l4 l5 l6 l7 l8 l9 latin latin1 latin10 latin2 latin3 \
    latin4 latin5 latin6 latin7 latin8 latin9 latin_1 mac_arabic mac_centeuro mac_croatian \
    mac_cyrillic mac_farsi mac_greek mac_iceland mac_latin2 mac_roman mac_romanian \
    mac_turkish maccentraleurope maccyrillic macgreek maciceland macintosh maclatin2 \
    macroman macturkish ms1361 ms932 ms936 ms949 ms950 ms_kanji mskanji palmos pt154 ptcp154 \
    punycode quopri quopri_codec quoted_printable quotedprintable r8 raw_unicode_escape \
    rk1048 roman8 rot13 rot_13 ruscii s_jis s_jis_2004 s_jisx0213 shift_jis shift_jis_2004 \
    shift_jisx0213 shiftjis shiftjis2004 shiftjisx0213 sjis sjis_2004 sjisx0213 \
    strk1048_2002 thai tis620 tis_620 tis_620_0 tis_620_2529_0 tis_620_2529_1 u16 u32 u7 u8 \
    u_jis uhc ujis undefined unicode_1_1_utf_7 unicode_escape unicodebigunmarked \
    unicodelittleunmarked us us_ascii utf utf16 utf32 utf7 utf8 utf8_ucs2 utf8_ucs4 utf_16 \
    utf_16_be utf_16_le utf_16be utf_16le utf_32 utf_32_be utf_32_le utf_32be utf_32le utf_7 \
    utf_8 utf_8_sig uu uu_codec windows_1250 windows_1251 windows_1252 windows_1253 \
    windows_1254 windows_1255 windows_1256 windows_1257 windows_1258 windows_31j \
    x_mac_japanese x_mac_korean x_mac_simp_chinese x_mac_trad_chinese zip zlib zlib_codec";

/// Codecs that are not text encodings, or that do not decode ASCII as ASCII.
const NOT_ASCII: &str = "base64 base64_codec base_64 bz2 bz2_codec hex hex_codec quopri \
    quopri_codec quoted_printable quotedprintable rot13 rot_13 uu uu_codec zip zlib \
    zlib_codec undefined unicode_escape raw_unicode_escape idna punycode u16 u32 utf16 \
    utf32 utf_16 utf_16_be utf_16_le utf_16be utf_16le utf_32 utf_32_be utf_32_le \
    utf_32be utf_32le unicodebigunmarked unicodelittleunmarked u7 utf7 utf_7 \
    unicode_1_1_utf_7 037 1026 1140 273 424 500 cp037 cp1026 cp1140 cp273 cp424 cp500 \
    cp875 csibm037 csibm1026 csibm273 csibm424 csibm500 ebcdic_cp_be ebcdic_cp_ca \
    ebcdic_cp_ch ebcdic_cp_he ebcdic_cp_nl ebcdic_cp_us ebcdic_cp_wt ibm037 ibm039 \
    ibm1026 ibm1140 ibm273 ibm424 ibm500 hz hz_gb hz_gb_2312 hzgb";

/// `codecs.lookup(name)` succeeds and the codec decodes ASCII bytes as ASCII.
fn ascii_compatible(name: &str) -> bool {
    // `encodings.normalize_encoding`, after `codecs.lookup` lowercases.
    let mut norm = String::new();
    let mut punct = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '.' {
            if punct && !norm.is_empty() {
                norm.push('_');
            }
            norm.push(c);
            punct = false;
        } else {
            punct = true;
        }
    }
    let known = |n: &str| CODECS.split_whitespace().any(|c| c == n);
    let found = [norm.clone(), norm.replace('.', "_")]
        .into_iter()
        .find(|n| known(n));
    found.is_some_and(|n| !NOT_ASCII.split_whitespace().any(|c| c == n))
}

fn is_blank(line: &[u8]) -> bool {
    let rest: &[u8] = {
        let start = line
            .iter()
            .position(|b| !matches!(b, b' ' | b'\t' | b'\x0c'))
            .unwrap_or(line.len());
        &line[start..]
    };
    rest.is_empty() || matches!(rest[0], b'#' | b'\r' | b'\n')
}

/// `find_cookie`: `Some(None)` for no cookie, `None` when detection raises SyntaxError.
fn find_cookie(line: &[u8], bom: bool) -> Option<Option<String>> {
    let text = std::str::from_utf8(line).ok()?;
    let rest = text.trim_start_matches([' ', '\t', '\x0c']);
    if !rest.starts_with('#') {
        return Some(None);
    }
    // `#.*?coding[:=][ \t]*([-\w.]+)`: the first "coding" that leads to a name.
    let name = rest.match_indices("coding").find_map(|(i, _)| {
        let after = rest[i + 6..].strip_prefix([':', '='])?;
        let after = after.trim_start_matches([' ', '\t']);
        let name: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        (!name.is_empty()).then_some(name)
    });
    let Some(name) = name else {
        return Some(None);
    };
    let lowered = name
        .chars()
        .take(12)
        .collect::<String>()
        .to_lowercase()
        .replace('_', "-");
    let normal = if lowered == "utf-8" || lowered.starts_with("utf-8-") {
        "utf-8".to_string()
    } else if ["latin-1", "iso-8859-1", "iso-latin-1"].contains(&lowered.as_str())
        || ["latin-1-", "iso-8859-1-", "iso-latin-1-"]
            .iter()
            .any(|p| lowered.starts_with(p))
    {
        "iso-8859-1".to_string()
    } else {
        name
    };
    if bom && normal != "utf-8" {
        return None;
    }
    Some(Some(normal))
}

/// Print `warnings` the way the noprim CLI process would, as `ast.parse` raised them
/// for `filename`.
pub fn print(filename: &str, warnings: &[SyntaxWarning]) {
    if warnings.is_empty() {
        return;
    }
    let mut out = String::new();
    let mut lines: Option<Vec<String>> = None;
    for warning in warnings {
        if warning.action == Action::Once {
            let mut once = ONCE.lock().expect("once registry");
            if !once
                .get_or_insert_with(HashSet::new)
                .insert(warning.msg.clone())
            {
                continue;
            }
        }
        out.push_str(&format!(
            "{filename}:{}: SyntaxWarning: {}\n",
            warning.lineno, warning.msg
        ));
        let lines = lines.get_or_insert_with(|| linecache_lines(filename));
        let index = warning.lineno as usize;
        if let Some(line) = (index >= 1).then(|| lines.get(index - 1)).flatten() {
            if !line.is_empty() {
                out.push_str(&format!("  {}\n", py_strip(line)));
            }
        }
    }
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(out.as_bytes());
    let _ = stderr.flush();
}
