//! The `SyntaxWarnings` `ast.parse` emits, and what the CLI's `warnings` machinery does.
//!
//! That machinery is the filters `PYTHONWARNINGS` installs, the per-process "once"
//! registry, and `warnings.formatwarning`'s two-line output with the source line
//! `linecache` re-reads from disk.
//!
//! `ast.parse` warns through `PyErr_WarnExplicitObject` with no registry, so the
//! "default" and "module" actions print every occurrence; only "once" deduplicates.

use core::array;
use core::cell::RefCell;
use core::fmt::Write as _;
use core::mem;
use std::collections::BTreeSet;
use std::fs::read as read_file;
use std::io::{Write as _, stderr};
use std::sync::{Mutex, OnceLock, PoisonError};

/// What a warnings filter does with a matching warning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// `"default"`: print every occurrence (`ast.parse` keeps no registry).
    Default,
    /// `"always"`: print every occurrence.
    Always,
    /// `"ignore"`: print nothing.
    Ignore,
    /// `"module"`: print every occurrence (`ast.parse` keeps no registry).
    Module,
    /// `"once"`: print the first occurrence of each message in the process.
    Once,
    /// `"error"`: raise the warning as a `SyntaxError`.
    Error,
}

/// One warning as `ast.parse` raised it, with the action the filters chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxWarning {
    /// The line the warning is reported on.
    pub lineno: u32,
    /// The warning's message.
    pub msg: String,
    /// What the filters decided to do with it.
    pub action: Action,
}

#[derive(Debug)]
struct Filter {
    action: Action,
    /// Lowercased literal the message must start with (`re.escape`, `re.I`, `match`).
    message: Option<String>,
    /// Whether the category is `SyntaxWarning` or one of its bases.
    category_matches: bool,
    /// The module (the filename without `.py`) must equal this.
    module: Option<String>,
    /// The line the warning must be on; 0 matches every line.
    lineno: u64,
}

static FILTERS: OnceLock<Vec<Filter>> = OnceLock::new();
static ONCE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

thread_local! {
    static FILENAME: RefCell<String> = RefCell::new("<unknown>".into());
}

/// Run `work` with `filename` as the name `ast.parse` is given, which warnings carry.
pub fn with_filename<T, W>(filename: &str, work: W) -> T
where
    W: FnOnce() -> T,
{
    let previous = FILENAME.with(|cell| mem::replace(&mut *cell.borrow_mut(), filename.into()));
    let result = work();
    FILENAME.with(|cell| *cell.borrow_mut() = previous);
    result
}

/// The filename `with_filename` set on this thread, or `<unknown>`.
#[must_use]
pub fn current_filename() -> String {
    FILENAME.with(|cell| cell.borrow().clone())
}

/// Whether any filter could turn a `SyntaxWarning` into an error.
pub fn errors_possible() -> bool {
    FILTERS.get().is_some_and(|filters| {
        filters
            .iter()
            .any(|filter| filter.action == Action::Error && filter.category_matches)
    })
}

/// What the filters decide for one warning, as `warn_explicit` would.
#[derive(Clone, Debug)]
pub struct Policy {
    module: String,
    /// Overrides the filters, for tests.
    force: Option<Action>,
}

impl Policy {
    /// The policy for warnings raised while parsing `filename`.
    #[must_use]
    pub fn for_filename(filename: &str) -> Self {
        // `normalize_module`: the filename minus a `.py` suffix.
        let module = match filename.strip_suffix(".py") {
            Some(stem) if filename.chars().count() >= 3 => stem.to_owned(),
            _ if filename.is_empty() => "<unknown>".to_owned(),
            _ => filename.to_owned(),
        };
        Self {
            module,
            force: None,
        }
    }

    /// A policy that applies `action` to every warning, whatever the filters say.
    #[cfg(test)]
    #[must_use]
    pub fn forcing(action: Action) -> Self {
        Self {
            module: "<unknown>".into(),
            force: Some(action),
        }
    }

    /// The action the first matching filter chooses for `msg` on `lineno`.
    #[must_use]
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
            let module_ok = filter
                .module
                .as_ref()
                .is_none_or(|module| *module == self.module);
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
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if character == quote => {
                out.push('\\');
                out.push(character);
            }
            _ if !super::tokenizer::is_printable(u32::from(character)) => {
                push_escape(&mut out, character);
            }
            _ => out.push(character),
        }
    }
    out.push(quote);
    out
}

/// `repr`'s escape for the non-printable `character`: `\xNN`, `\uNNNN` or `\UNNNNNNNN`.
fn push_escape(out: &mut String, character: char) {
    let n = u32::from(character);
    if n < 0x100 {
        write!(out, "\\x{n:02x}").unwrap_or_default();
    } else if n < 0x1_0000 {
        write!(out, "\\u{n:04x}").unwrap_or_default();
    } else {
        write!(out, "\\U{n:08x}").unwrap_or_default();
    }
}

/// `str.strip()`: Python's whitespace also covers the four separators U+001C..U+001F.
#[must_use]
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(|character: char| {
        character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
    })
}

/// `warnings._setoption` for one `-W`/`PYTHONWARNINGS` item.
fn parse_option(arg: &str) -> Result<Filter, String> {
    if arg.split(':').count() > 5 {
        return Err(format!("too many fields (max 5): {}", py_repr(arg)));
    }
    let mut parts = arg.split(':').map(py_strip);
    let [action_name, message, category, module, lineno_text]: [&str; 5] =
        array::from_fn(|_| parts.next().unwrap_or(""));
    let action = parse_action(action_name)?;
    let category_matches = parse_category(category)?;
    let lineno = parse_lineno(lineno_text)?;
    Ok(Filter {
        action,
        message: (!message.is_empty()).then(|| message.to_lowercase()),
        category_matches,
        module: (!module.is_empty()).then(|| module.to_owned()),
        lineno,
    })
}

/// The action field: any prefix of an action's name, empty meaning "default".
fn parse_action(name: &str) -> Result<Action, String> {
    if name.is_empty() {
        return Ok(Action::Default);
    }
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
    .find(|(candidate, _)| candidate.starts_with(name))
    .map(|&(_, chosen)| chosen)
    .ok_or_else(|| format!("invalid action: {}", py_repr(name)))
}

/// The category field: whether it names `SyntaxWarning` or one of its bases.
fn parse_category(category: &str) -> Result<bool, String> {
    if category.is_empty() {
        return Ok(true);
    }
    let (module_name, class) = match category.rsplit_once('.') {
        Some((module_path, class_name)) => (Some(module_path), class_name),
        None => (None, category),
    };
    match module_name {
        // Anything outside builtins would need an import; treat it as a category
        // that exists and is not SyntaxWarning's.
        Some(module_path) if module_path != "builtins" => Ok(false),
        _ if WARNING_CLASSES.contains(&class) => Ok(matches!(class, "SyntaxWarning" | "Warning")),
        _ if OTHER_BUILTINS
            .split_whitespace()
            .any(|builtin| builtin == class) =>
        {
            Err(format!("invalid warning category: {}", py_repr(category)))
        }
        _ => Err(format!("unknown warning category: {}", py_repr(category))),
    }
}

/// The lineno field: a non-negative integer, empty meaning 0.
fn parse_lineno(text: &str) -> Result<u64, String> {
    if text.is_empty() {
        return Ok(0);
    }
    text.replace('_', "")
        .trim_start_matches('+')
        .parse::<u64>()
        .map_err(|_parse_error| format!("invalid lineno {}", py_repr(text)))
}

/// Install the filters `PYTHONWARNINGS` asks for, as the interpreter does at startup.
/// Returns the lines Python prints for options it rejects, in order.
pub fn configure(pythonwarnings: Option<&str>) -> Vec<String> {
    let mut filters = Vec::new();
    let mut complaints = Vec::new();
    for item in pythonwarnings
        .unwrap_or("")
        .split(',')
        .filter(|item| !item.is_empty())
    {
        match parse_option(item) {
            // Each option is inserted at the front, so later ones win.
            Ok(filter) => filters.insert(0, filter),
            Err(message) => complaints.push(format!("Invalid -W option ignored: {message}")),
        }
    }
    // Only the first call installs filters, as only the interpreter's startup does.
    FILTERS.set(filters).unwrap_or_default();
    complaints
}

/// `tokenize.open` + `readlines`, as `linecache.updatecache` reads a file.
fn linecache_lines(filename: &str) -> Vec<String> {
    if filename.is_empty() || (filename.starts_with('<') && filename.ends_with('>')) {
        return Vec::new();
    }
    let Ok(bytes) = read_file(filename) else {
        return Vec::new();
    };
    let Some(text) = decode_for_linecache(&bytes) else {
        return Vec::new();
    };
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = normalized
        .split_inclusive('\n')
        .map(str::to_owned)
        .collect();
    match lines.last_mut() {
        None => lines.push("\n".into()),
        Some(last) if !last.ends_with('\n') => last.push('\n'),
        _ => {}
    }
    lines
}

/// `tokenize.detect_encoding`, then a strict decode.
fn decode_for_linecache(bytes: &[u8]) -> Option<String> {
    let (bom, body) = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .map_or((false, bytes), |rest| (true, rest));
    let mut lines = body.split_inclusive(|&byte| byte == b'\n');
    let first = lines.next();
    let mut cookie = first.map_or(Cookie::Absent, |line| find_cookie(line, bom));
    if matches!(cookie, Cookie::Absent)
        && first.is_some_and(is_blank)
        && let Some(second) = lines.next()
    {
        cookie = find_cookie(second, bom);
    }
    let encoding = match cookie {
        Cookie::Invalid => return None,
        Cookie::Absent => None,
        Cookie::Found(name) => Some(name),
    };
    match encoding.as_deref().unwrap_or("utf-8") {
        "utf-8" => String::from_utf8(body.to_vec()).ok(),
        "iso-8859-1" => Some(body.iter().copied().map(char::from).collect()),
        // Other ASCII-compatible codecs agree with this when the file is ASCII; the
        // rest cannot be told apart from a failed read here.
        name if ascii_compatible(name) => body
            .is_ascii()
            .then(|| String::from_utf8_lossy(body).into_owned()),
        _ => None,
    }
}

/// Codec names `codecs.lookup` knows (`CPython` 3.13's `encodings` package).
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
    for character in name.to_lowercase().chars() {
        if character.is_ascii_alphanumeric() || character == '.' {
            if punct && !norm.is_empty() {
                norm.push('_');
            }
            norm.push(character);
            punct = false;
        } else {
            punct = true;
        }
    }
    let known = |candidate: &str| CODECS.split_whitespace().any(|codec| codec == candidate);
    let found = [norm.clone(), norm.replace('.', "_")]
        .into_iter()
        .find(|candidate| known(candidate));
    found.is_some_and(|codec| !NOT_ASCII.split_whitespace().any(|other| other == codec))
}

fn is_blank(line: &[u8]) -> bool {
    let first = line
        .iter()
        .find(|byte| !matches!(byte, b' ' | b'\t' | b'\x0c'));
    matches!(first, None | Some(b'#' | b'\r' | b'\n'))
}

/// What `find_cookie` makes of one line.
enum Cookie {
    /// The line declares no encoding.
    Absent,
    /// The line declares this encoding, normalised.
    Found(String),
    /// Detection raises `SyntaxError`.
    Invalid,
}

/// `find_cookie` on one line.
fn find_cookie(line: &[u8], bom: bool) -> Cookie {
    let Ok(text) = str::from_utf8(line) else {
        return Cookie::Invalid;
    };
    let rest = text.trim_start_matches([' ', '\t', '\x0c']);
    if !rest.starts_with('#') {
        return Cookie::Absent;
    }
    // `#.*?coding[:=][ \t]*([-\w.]+)`: the first "coding" that leads to a name.
    let found = rest.match_indices("coding").find_map(|(index, needle)| {
        let name: String = rest
            .get(index..)?
            .strip_prefix(needle)?
            .strip_prefix([':', '='])?
            .trim_start_matches([' ', '\t'])
            .chars()
            .take_while(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
            })
            .collect();
        (!name.is_empty()).then_some(name)
    });
    let Some(name) = found else {
        return Cookie::Absent;
    };
    let lowered = name
        .chars()
        .take(12)
        .collect::<String>()
        .to_lowercase()
        .replace('_', "-");
    let normal = if lowered == "utf-8" || lowered.starts_with("utf-8-") {
        "utf-8".to_owned()
    } else if ["latin-1", "iso-8859-1", "iso-latin-1"].contains(&lowered.as_str())
        || ["latin-1-", "iso-8859-1-", "iso-latin-1-"]
            .iter()
            .any(|prefix| lowered.starts_with(prefix))
    {
        "iso-8859-1".to_owned()
    } else {
        name
    };
    if bom && normal != "utf-8" {
        return Cookie::Invalid;
    }
    Cookie::Found(normal)
}

/// Print `warnings` the way the noprim CLI process would, as `ast.parse` raised them
/// for `filename`.
pub fn print(filename: &str, warnings: &[SyntaxWarning]) {
    if warnings.is_empty() {
        return;
    }
    let mut out = String::new();
    let mut cached_lines: Option<Vec<String>> = None;
    for warning in warnings {
        if warning.action == Action::Once
            && !ONCE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(warning.msg.clone())
        {
            continue;
        }
        writeln!(
            out,
            "{filename}:{}: SyntaxWarning: {}",
            warning.lineno, warning.msg
        )
        .unwrap_or_default();
        let lines = cached_lines.get_or_insert_with(|| linecache_lines(filename));
        let line = usize::try_from(warning.lineno)
            .ok()
            .and_then(|lineno| lineno.checked_sub(1))
            .and_then(|index| lines.get(index));
        if let Some(text) = line
            && !text.is_empty()
        {
            writeln!(out, "  {}", py_strip(text)).unwrap_or_default();
        }
    }
    let mut stderr = stderr().lock();
    // Python's `warnings` writes to a stderr it cannot report failures on.
    stderr.write_all(out.as_bytes()).unwrap_or_default();
    stderr.flush().unwrap_or_default();
}
