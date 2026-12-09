//! Evaluate grammar actions, which are C expressions, closely enough to reproduce what
//! matters to acceptance and errors: the AST node kinds and positions that `invalid_*`
//! rules inspect, the helpers that raise, and the ones that return NULL.
//!
//! Functions this file does not know build a generic node named after the function,
//! which is never NULL, as almost all of CPython's AST constructors are.

use std::rc::Rc;
use std::sync::OnceLock;

use super::grammar::ACTIONS;
use super::peg::{Parser, Pos, V};
use super::strings;

#[derive(Debug, Clone)]
enum C {
    Ident(String),
    Int(i64),
    Str(String),
    Type,
    Call(String, Vec<C>),
    Field(Box<C>, String),
    Index(Box<C>, Box<C>),
    Not(Box<C>),
    Neg(Box<C>),
    Bin(&'static str, Box<C>, Box<C>),
    Cond(Box<C>, Box<C>, Box<C>),
}

fn lex(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'"' {
            let start = i;
            i += 1;
            while bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            out.push(text[start..i].to_string());
        } else if c.is_ascii_alphanumeric() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(text[start..i].to_string());
        } else {
            let two = &text[i..(i + 2).min(text.len())];
            if ["->", "==", "!=", "&&", "||", "<=", ">="].contains(&two) {
                out.push(two.to_string());
                i += 2;
            } else {
                out.push((c as char).to_string());
                i += 1;
            }
        }
    }
    out
}

fn is_type_name(name: &str) -> bool {
    name.ends_with("_ty")
        || name.ends_with("_seq")
        || name.starts_with("asdl_")
        || matches!(
            name,
            "void"
                | "int"
                | "Token"
                | "char"
                | "KeywordOrStarred"
                | "CmpopExprPair"
                | "NameDefaultPair"
                | "SlashWithDefault"
                | "StarEtc"
                | "AugOperator"
                | "KeyValuePair"
                | "KeyPatternPair"
                | "ResultTokenWithMetadata"
                | "PyObject"
        )
}

struct CParser {
    toks: Vec<String>,
    i: usize,
}

impl CParser {
    fn peek(&self) -> &str {
        self.toks.get(self.i).map_or("", String::as_str)
    }

    fn peek_at(&self, k: usize) -> &str {
        self.toks.get(self.i + k).map_or("", String::as_str)
    }

    fn next(&mut self) -> String {
        self.i += 1;
        self.toks[self.i - 1].clone()
    }

    fn eat(&mut self, s: &str) {
        let got = self.next();
        assert_eq!(got, s, "action parse: expected {s} in {:?}", self.toks);
    }

    fn expr(&mut self) -> C {
        let cond = self.binary(0);
        if self.peek() == "?" {
            self.next();
            let then = self.expr();
            self.eat(":");
            let otherwise = self.expr();
            return C::Cond(Box::new(cond), Box::new(then), Box::new(otherwise));
        }
        cond
    }

    fn binary(&mut self, level: usize) -> C {
        const LEVELS: &[&[&str]] = &[
            &["||"],
            &["&&"],
            &["==", "!="],
            &["<", ">", "<=", ">="],
            &["+", "-"],
        ];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut left = self.binary(level + 1);
        while let Some(op) = LEVELS[level].iter().find(|op| **op == self.peek()) {
            self.next();
            let right = self.binary(level + 1);
            left = C::Bin(op, Box::new(left), Box::new(right));
        }
        left
    }

    fn is_type_at(&self, k: usize) -> bool {
        let name = self.peek_at(k);
        let mut j = k + 1;
        while self.peek_at(j) == "*" {
            j += 1;
        }
        is_type_name(name) || (j > k + 1 && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
    }

    fn unary(&mut self) -> C {
        match self.peek() {
            "!" => {
                self.next();
                C::Not(Box::new(self.unary()))
            }
            "-" => {
                self.next();
                C::Neg(Box::new(self.unary()))
            }
            "&" | "*" => {
                self.next();
                self.unary()
            }
            "(" if self.is_type_at(1) => {
                self.next();
                self.next();
                while self.peek() == "*" {
                    self.next();
                }
                self.eat(")");
                self.unary()
            }
            _ => self.postfix(),
        }
    }

    fn postfix(&mut self) -> C {
        let mut value = self.primary();
        loop {
            match self.peek() {
                "(" => {
                    let C::Ident(name) = value else {
                        panic!("call on non-identifier")
                    };
                    self.next();
                    let mut args = Vec::new();
                    while self.peek() != ")" {
                        if self.is_type_at(0) && matches!(self.peek_at(1), "," | ")" | "*") {
                            self.next();
                            while self.peek() == "*" {
                                self.next();
                            }
                            args.push(C::Type);
                        } else {
                            args.push(self.expr());
                        }
                        if self.peek() == "," {
                            self.next();
                        }
                    }
                    self.eat(")");
                    value = C::Call(name, args);
                }
                "->" | "." => {
                    self.next();
                    let field = self.next();
                    value = C::Field(Box::new(value), field);
                }
                "[" => {
                    self.next();
                    let index = self.expr();
                    self.eat("]");
                    value = C::Index(Box::new(value), Box::new(index));
                }
                _ => return value,
            }
        }
    }

    fn primary(&mut self) -> C {
        let tok = self.next();
        if tok == "(" {
            let inner = self.expr();
            self.eat(")");
            return inner;
        }
        if tok.starts_with('"') {
            let mut text = unescape(&tok);
            while self.peek().starts_with('"') {
                let more = self.next();
                text.push_str(&unescape(&more));
            }
            return C::Str(text);
        }
        if let Ok(n) = tok.parse::<i64>() {
            return C::Int(n);
        }
        C::Ident(tok)
    }
}

fn unescape(quoted: &str) -> String {
    let inner = &quoted[1..quoted.len() - 1];
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parsed(action: usize) -> &'static C {
    static PARSED: OnceLock<Vec<C>> = OnceLock::new();
    let all = PARSED.get_or_init(|| {
        ACTIONS
            .iter()
            .map(|text| {
                let mut parser = CParser {
                    toks: lex(text),
                    i: 0,
                };
                let expr = parser.expr();
                assert!(
                    parser.i == parser.toks.len(),
                    "trailing tokens in action {text}"
                );
                expr
            })
            .collect()
    });
    &all[action]
}

/// Run action `action` for an alternative that started at token `start`.
pub(super) fn run(
    p: &mut Parser,
    action: usize,
    vars: &[(Option<&'static str>, V)],
    start: usize,
) -> V {
    let mut env = Env { vars, start };
    eval(p, &mut env, parsed(action))
}

struct Env<'v> {
    vars: &'v [(Option<&'static str>, V)],
    start: usize,
}

fn truthy(v: &V) -> bool {
    match v {
        V::Null => false,
        V::Int(n) => *n != 0,
        _ => true,
    }
}

fn int(v: &V) -> i64 {
    match v {
        V::Int(n) => *n,
        _ => 0,
    }
}

fn seq(v: &V) -> Vec<V> {
    match v {
        V::Seq(items) => items.as_ref().clone(),
        V::Null => Vec::new(),
        other => vec![other.clone()],
    }
}

fn kind_of(v: &V) -> &str {
    match v {
        V::Node(n) => n.kind,
        _ => "",
    }
}

fn arg(v: &V, i: usize) -> V {
    match v {
        V::Node(n) => n.args.get(i).cloned().unwrap_or(V::Null),
        _ => V::Null,
    }
}

fn str_of(p: &Parser, v: &V) -> String {
    match v {
        V::Str(s) => s.to_string(),
        V::Ident(s) => (*s).to_string(),
        V::Int(n) => n.to_string(),
        V::Tok(i) => String::from_utf8_lossy(p.text(*i)).into_owned(),
        V::Node(n) if n.kind == "Name" => str_of(p, &n.args[0]),
        _ => String::new(),
    }
}

/// `lineno`, `col_offset`, `end_lineno`, `end_col_offset` of a token or node.
pub(super) fn pos_of(p: &Parser, v: &V) -> Option<Pos> {
    match v {
        V::Tok(i) => Some(p.tok_pos(*i)),
        V::Node(n) => n.pos,
        _ => None,
    }
}

fn field(p: &Parser, v: &V, name: &str) -> V {
    match name {
        "lineno" | "col_offset" | "end_lineno" | "end_col_offset" => {
            let Some(pos) = pos_of(p, v) else {
                return V::Int(0);
            };
            V::Int(match name {
                "lineno" => pos.lineno,
                "col_offset" => pos.col,
                "end_lineno" => pos.end_lineno,
                _ => pos.end_col,
            })
        }
        "level" => match v {
            V::Tok(i) => V::Int(p.token(*i).level as i64),
            _ => V::Int(0),
        },
        "mark" => V::Int(p.mark as i64),
        "tokens" => V::Ident("tokens"),
        "bytes" => V::Str(str_of(p, v).into()),
        "kind" => V::Str(format!("{}_kind", kind_of(v)).into()),
        "id" => arg(v, 0),
        "key" => arg(v, 0),
        "value" => {
            if kind_of(v) == "KeyValuePair" {
                arg(v, 1)
            } else {
                arg(v, 0)
            }
        }
        "args" => arg(v, 1),
        "keywords" => arg(v, 2),
        "arena" => V::Null,
        // `->v`, `.Name`, `.Call`: views of the same node.
        _ => v.clone(),
    }
}

fn format_msg(p: &Parser, fmt: &str, args: &[V]) -> String {
    let mut out = String::new();
    let mut args = args.iter();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some('R') => out.push_str(&format!(
                "'{}'",
                args.next().map(|a| str_of(p, a)).unwrap_or_default()
            )),
            Some('c') => {
                let v = args.next().map(int).unwrap_or(0);
                out.push(char::from_u32(v as u32).unwrap_or('?'));
            }
            Some(_) => out.push_str(&args.next().map(|a| str_of(p, a)).unwrap_or_default()),
            None => {}
        }
    }
    out
}

/// `RAISE_ERROR_KNOWN_LOCATION` at the start of `at`.
fn raise_known(p: &mut Parser, at: &V, msg: String) -> V {
    match pos_of(p, at) {
        Some(pos) => p.raise_at(pos.lineno, pos.col + 1, msg),
        None => p.raise_error(false, msg),
    }
    V::Null
}

fn expr_name(v: &V) -> &'static str {
    match kind_of(v) {
        "Attribute" => "attribute",
        "Subscript" => "subscript",
        "Starred" => "starred",
        "Name" => "name",
        "List" => "list",
        "Tuple" => "tuple",
        "Lambda" => "lambda",
        "Call" => "function call",
        "BoolOp" | "BinOp" | "UnaryOp" => "expression",
        "GeneratorExp" => "generator expression",
        "Yield" | "YieldFrom" => "yield expression",
        "Await" => "await expression",
        "ListComp" => "list comprehension",
        "SetComp" => "set comprehension",
        "DictComp" => "dict comprehension",
        "Dict" => "dict literal",
        "Set" => "set display",
        "JoinedStr" | "FormattedValue" => "f-string expression",
        "Constant" => match &arg(v, 0) {
            V::Ident(id) if *id == "Py_None" => "None",
            V::Ident(id) if *id == "Py_False" => "False",
            V::Ident(id) if *id == "Py_True" => "True",
            V::Ident(id) if *id == "Py_Ellipsis" => "ellipsis",
            _ => "literal",
        },
        "Compare" => "comparison",
        "IfExp" => "conditional expression",
        "NamedExpr" => "named expression",
        _ => "expression",
    }
}

fn invalid_target(v: &V, targets: &str) -> Option<V> {
    match kind_of(v) {
        "List" | "Tuple" => seq(&arg(v, 0))
            .iter()
            .find_map(|e| invalid_target(e, targets)),
        "Starred" => {
            if targets == "DEL_TARGETS" {
                Some(v.clone())
            } else {
                invalid_target(&arg(v, 0), targets)
            }
        }
        "Compare" => {
            if targets == "FOR_TARGETS" {
                let ops = seq(&arg(v, 1));
                if matches!(ops.first(), Some(V::Ident("In"))) {
                    return invalid_target(&arg(v, 0), targets);
                }
                return None;
            }
            Some(v.clone())
        }
        "Name" | "Subscript" | "Attribute" => None,
        _ if v.is_null() => None,
        _ => Some(v.clone()),
    }
}

fn last_comprehension_item(comprehension: &V) -> V {
    let ifs = seq(&arg(comprehension, 2));
    ifs.last().cloned().unwrap_or_else(|| arg(comprehension, 1))
}

fn keyword_or_starred(items: &V, keywords: bool) -> V {
    let picked: Vec<V> = seq(items)
        .iter()
        .filter(|item| (int(&arg(item, 1)) != 0) == keywords)
        .map(|item| arg(item, 0))
        .collect();
    if picked.is_empty() {
        V::Null
    } else {
        V::Seq(Rc::new(picked))
    }
}

/// Decimal integer literals longer than `sys.get_int_max_str_digits()` (4300).
pub(super) fn too_many_digits(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("0x") || lower.starts_with("0o") || lower.starts_with("0b") {
        return None;
    }
    if lower.contains(['.', 'e', 'j']) {
        return None;
    }
    let digits = lower.chars().filter(char::is_ascii_digit).count();
    (digits > 4300).then_some(digits)
}

fn eval(p: &mut Parser, env: &mut Env, c: &'static C) -> V {
    match c {
        C::Int(n) => V::Int(*n),
        C::Str(s) => V::Str(s.as_str().into()),
        C::Type => V::Null,
        C::Ident(name) => match name.as_str() {
            "NULL" => V::Null,
            "EXTRA" => V::Extra(p.extra(env.start)),
            "p" => V::Ident("p"),
            _ => env
                .vars
                .iter()
                .find(|(var, _)| *var == Some(name.as_str()))
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| V::Ident(name.as_str())),
        },
        C::Field(base, name) => {
            let base = eval(p, env, base);
            field(p, &base, name)
        }
        C::Index(base, index) => {
            let _ = eval(p, env, base);
            let index = int(&eval(p, env, index));
            V::Tok(index.max(0) as usize)
        }
        C::Not(inner) => V::Int(i64::from(!truthy(&eval(p, env, inner)))),
        C::Neg(inner) => V::Int(-int(&eval(p, env, inner))),
        C::Bin(op, left, right) => {
            let l = eval(p, env, left);
            let r = eval(p, env, right);
            let value = match *op {
                "+" => int(&l) + int(&r),
                "-" => int(&l) - int(&r),
                "==" | "!=" => {
                    let equal = match (&l, &r) {
                        (V::Int(a), V::Int(b)) => a == b,
                        (V::Null, V::Null) => true,
                        (V::Str(_) | V::Ident(_), V::Str(_) | V::Ident(_)) => {
                            str_of(p, &l) == str_of(p, &r)
                        }
                        _ => false,
                    };
                    i64::from(equal == (*op == "=="))
                }
                "&&" => i64::from(truthy(&l) && truthy(&r)),
                "||" => i64::from(truthy(&l) || truthy(&r)),
                "<" => i64::from(int(&l) < int(&r)),
                ">" => i64::from(int(&l) > int(&r)),
                "<=" => i64::from(int(&l) <= int(&r)),
                _ => i64::from(int(&l) >= int(&r)),
            };
            V::Int(value)
        }
        C::Cond(cond, then, otherwise) => {
            if truthy(&eval(p, env, cond)) {
                eval(p, env, then)
            } else {
                eval(p, env, otherwise)
            }
        }
        C::Call(name, args) => call(p, env, name, args),
    }
}

fn call(p: &mut Parser, env: &mut Env, name: &'static str, args: &'static [C]) -> V {
    // Only the taken branch of a conditional is evaluated, so arguments are evaluated
    // eagerly here: none of the helpers below has side effects in its arguments.
    let values: Vec<V> = args.iter().map(|a| eval(p, env, a)).collect();
    let a = |i: usize| values.get(i).cloned().unwrap_or(V::Null);
    match name {
        "CHECK" | "CHECK_NULL_ALLOWED" => a(1),
        "CHECK_VERSION" => a(3),
        "PyErr_Occurred" => V::Int(i64::from(p.error.is_some())),
        "PyBytes_AS_STRING" | "U" => a(0),
        "RAISE_SYNTAX_ERROR" | "RAISE_INDENTATION_ERROR" | "RAISE_SYNTAX_ERROR_ON_NEXT_TOKEN" => {
            let msg = format_msg(p, &str_of(p, &a(0)), &values[1..]);
            p.raise_error(name == "RAISE_SYNTAX_ERROR_ON_NEXT_TOKEN", msg);
            V::Null
        }
        "RAISE_SYNTAX_ERROR_KNOWN_LOCATION" | "RAISE_SYNTAX_ERROR_STARTING_FROM" => {
            let msg = format_msg(p, &str_of(p, &a(1)), &values[2..]);
            raise_known(p, &a(0), msg)
        }
        "RAISE_SYNTAX_ERROR_KNOWN_RANGE" => {
            let msg = format_msg(p, &str_of(p, &a(2)), &values[3..]);
            raise_known(p, &a(0), msg)
        }
        "RAISE_ERROR_KNOWN_LOCATION" => {
            let msg = format_msg(p, &str_of(p, &a(6)), &values[7..]);
            p.raise_at(int(&a(2)), int(&a(3)) + 1, msg);
            V::Null
        }
        "RAISE_SYNTAX_ERROR_INVALID_TARGET" => {
            let targets = str_of(p, &a(0));
            match invalid_target(&a(1), &targets) {
                Some(target) => {
                    let verb = if targets == "DEL_TARGETS" {
                        "delete"
                    } else {
                        "assign to"
                    };
                    let msg = format!("cannot {verb} {}", expr_name(&target));
                    raise_known(p, &target, msg)
                }
                None => V::Null,
            }
        }
        "_PyPegen_get_expr_name" => V::Str(expr_name(&a(0)).into()),
        "_PyPegen_check_legacy_stmt" => {
            let legacy =
                kind_of(&a(1)) == "Name" && matches!(str_of(p, &a(1)).as_str(), "print" | "exec");
            V::Int(i64::from(legacy))
        }
        "_PyPegen_arguments_parsing_error" => {
            let unpacking = seq(&arg(&a(1), 2)).iter().any(|k| arg(k, 0).is_null());
            let msg = if unpacking {
                "positional argument follows keyword argument unpacking"
            } else {
                "positional argument follows keyword argument"
            };
            p.raise_error(false, msg.into());
            V::Null
        }
        "_PyPegen_nonparen_genexp_in_call" => {
            let call_args = seq(&arg(&a(1), 1));
            if call_args.len() <= 1 {
                return V::Null;
            }
            let last = call_args.last().cloned().unwrap_or(V::Null);
            raise_known(
                p,
                &last,
                "Generator expression must be parenthesized".into(),
            )
        }
        "_PyPegen_get_last_comprehension_item" => last_comprehension_item(&a(0)),
        "PyPegen_last_item" => seq(&a(0)).last().cloned().unwrap_or(V::Null),
        "PyPegen_first_item" => seq(&a(0)).first().cloned().unwrap_or(V::Null),
        "asdl_seq_LEN" => V::Int(seq(&a(0)).len() as i64),
        "asdl_seq_GET" => seq(&a(0))
            .get(int(&a(1)) as usize)
            .cloned()
            .unwrap_or(V::Null),
        "_PyPegen_check_barry_as_flufl" => {
            let index = match a(1) {
                V::Tok(i) => i,
                _ => return V::Int(0),
            };
            let text = p.text(index).to_vec();
            if p.barry && text != b"<>" {
                p.raise_error(false, "with Barry as BDFL, use '<>' instead of '!='".into());
                return V::Int(-1);
            }
            if !p.barry {
                return V::Int(i64::from(text != b"!="));
            }
            V::Int(0)
        }
        "_PyPegen_checked_future_import" => {
            let module = str_of(p, &a(1));
            if int(&a(3)) == 0
                && module == "__future__"
                && seq(&a(2))
                    .iter()
                    .any(|alias| str_of(p, &arg(alias, 0)) == "barry_as_FLUFL")
            {
                p.barry = true;
            }
            V::node("ImportFrom", vec![], extra_of(&values))
        }
        "_PyPegen_ensure_real" | "_PyPegen_ensure_imaginary" => {
            let e = a(1);
            let complex = kind_of(&e) == "Constant" && matches!(arg(&e, 0), V::Ident("complex"));
            let real = name == "_PyPegen_ensure_real";
            if kind_of(&e) != "Constant" || complex == real {
                let msg = if real {
                    "real number required in complex literal"
                } else {
                    "imaginary number required in complex literal"
                };
                return raise_known(p, &e, msg.into());
            }
            e
        }
        "_PyPegen_singleton_seq" => V::Seq(Rc::new(vec![a(1)])),
        "_PyPegen_seq_insert_in_front" => {
            let mut items = vec![a(1)];
            items.extend(seq(&a(2)));
            V::Seq(Rc::new(items))
        }
        "_PyPegen_seq_append_to_end" => {
            let mut items = seq(&a(1));
            items.push(a(2));
            V::Seq(Rc::new(items))
        }
        "_PyPegen_seq_flatten" => V::Seq(Rc::new(seq(&a(1)).iter().flat_map(seq).collect())),
        "_PyPegen_join_sequences" => {
            let mut items = seq(&a(1));
            items.extend(seq(&a(2)));
            V::Seq(Rc::new(items))
        }
        "_PyPegen_cmpop_expr_pair" => V::node("CmpopExprPair", vec![a(1), a(2)], None),
        "_PyPegen_get_cmpops" => V::Seq(Rc::new(
            seq(&a(1)).iter().map(|pair| arg(pair, 0)).collect(),
        )),
        "_PyPegen_get_exprs" => V::Seq(Rc::new(
            seq(&a(1)).iter().map(|pair| arg(pair, 1)).collect(),
        )),
        "_PyPegen_keyword_or_starred" => V::node("KeywordOrStarred", vec![a(1), a(2)], None),
        "_PyPegen_key_value_pair" => V::node("KeyValuePair", vec![a(1), a(2)], None),
        "_PyPegen_seq_extract_starred_exprs" => keyword_or_starred(&a(1), false),
        "_PyPegen_seq_delete_starred_exprs" => keyword_or_starred(&a(1), true),
        "_PyPegen_collect_call_seqs" => {
            let mut call_args = seq(&a(1));
            call_args.extend(seq(&keyword_or_starred(&a(2), false)));
            let keywords = keyword_or_starred(&a(2), true);
            V::node(
                "Call",
                vec![V::Null, V::Seq(Rc::new(call_args)), keywords],
                extra_of(&values),
            )
        }
        "_PyPegen_set_expr_context" | "_PyPegen_add_type_comment_to_arg" => a(1),
        "_PyPegen_dummy_name" => V::node("Name", vec![V::Str("dummy".into())], None),
        "_PyPegen_join_names_with_dot" => {
            let joined = format!("{}.{}", str_of(p, &a(1)), str_of(p, &a(2)));
            let pos = match (pos_of(p, &a(1)), pos_of(p, &a(2))) {
                (Some(first), Some(last)) => Some(Pos {
                    end_lineno: last.end_lineno,
                    end_col: last.end_col,
                    ..first
                }),
                _ => None,
            };
            V::node("Name", vec![V::Str(joined.into())], pos)
        }
        "_PyPegen_constant_from_string" => strings::constant_from_string(p, &a(1)),
        "_PyPegen_concatenate_strings" => strings::concatenate(p, &a(1), extra_of(&values)),
        "_PyPegen_joined_str" => strings::joined_str(p, &a(1), &a(2), &a(3)),
        "_PyPegen_decoded_constant_from_token" => strings::decoded_constant(p, &a(1)),
        "_PyPegen_constant_from_token" => {
            let pos = pos_of(p, &a(1));
            V::node("Constant", vec![V::Ident("fstring_part"), a(1)], pos)
        }
        "_PyPegen_formatted_value" => strings::formatted_value(p, &values, extra_of(&values)),
        "_PyPegen_check_fstring_conversion" => {
            let (token, conv) = (a(1), a(2));
            let (Some(t), Some(c)) = (pos_of(p, &token), pos_of(p, &conv)) else {
                return V::node("Result", vec![conv], None);
            };
            if t.lineno != c.lineno || t.end_col != c.col {
                return raise_known(
                    p,
                    &token,
                    "f-string: conversion type must come right after the exclamanation mark".into(),
                );
            }
            V::node("Result", vec![conv], None)
        }
        "_PyPegen_setup_full_format_spec" => {
            if a(2).is_null() {
                return V::Null;
            }
            let joined = V::node("JoinedStr", vec![a(2)], extra_of(&values));
            V::node("Result", vec![joined], None)
        }
        "_PyPegen_interactive_exit" => V::Null,
        _ => {
            let kind = name.strip_prefix("_PyAST_").unwrap_or(name);
            let pos = extra_of(&values);
            let args = values
                .into_iter()
                .filter(|v| !matches!(v, V::Extra(_)))
                .collect();
            V::node(kind, args, pos)
        }
    }
}

fn extra_of(values: &[V]) -> Option<Pos> {
    values.iter().find_map(|v| match v {
        V::Extra(pos) => Some(*pos),
        _ => None,
    })
}
