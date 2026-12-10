//! Evaluate grammar actions, which are C expressions, closely enough for `pegen`.
//!
//! What matters to acceptance and errors is the AST node kinds and positions that
//! `invalid_*` rules inspect, the helpers that raise, and the ones that return NULL.
//!
//! Functions this file does not know build a generic node named after the function,
//! which is never NULL, as almost all of `CPython`'s AST constructors are.

use core::fmt::Write as _;
use std::sync::OnceLock;

use super::grammar::ACTIONS;
use super::peg::{Parser, Pos, Value};
use super::strings::StringHelpers as _;

/// A parsed action: the subset of C the grammar's actions are written in.
#[derive(Debug, Clone)]
enum CExpr {
    Ident(String),
    Int(i64),
    Str(String),
    Type,
    Call(String, Vec<Self>),
    Field(Box<Self>, String),
    Index(Box<Self>, Box<Self>),
    Not(Box<Self>),
    Neg(Box<Self>),
    Bin(&'static str, Box<Self>, Box<Self>),
    Cond(Box<Self>, Box<Self>, Box<Self>),
}

/// The two-character operators the actions use.
const TWO_CHAR_OPERATORS: [&str; 7] = ["->", "==", "!=", "&&", "||", "<=", ">="];

/// Split an action into C tokens.
fn lex(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text.trim_start_matches(|character: char| character.is_ascii_whitespace());
    while !rest.is_empty() {
        let (token, tail) = rest.split_at_checked(token_len(rest)).unwrap_or((rest, ""));
        out.push(token.to_owned());
        rest = tail.trim_start_matches(|character: char| character.is_ascii_whitespace());
    }
    out
}

/// The byte length of the token `rest` starts with.
fn token_len(rest: &str) -> usize {
    let is_word = |character: char| character.is_ascii_alphanumeric() || character == '_';
    if rest.starts_with('"') {
        string_literal_len(rest)
    } else if rest.starts_with(is_word) {
        rest.find(|character: char| !is_word(character))
            .unwrap_or(rest.len())
    } else if TWO_CHAR_OPERATORS
        .iter()
        .any(|operator| rest.starts_with(operator))
    {
        2
    } else {
        rest.chars().next().map_or(1, char::len_utf8)
    }
}

/// The byte length of the string literal `rest` starts with, quotes included.
fn string_literal_len(rest: &str) -> usize {
    let mut escaped = false;
    for (index, byte) in rest.bytes().enumerate().skip(1) {
        match (escaped, byte) {
            (true, _) => escaped = false,
            (false, b'\\') => escaped = true,
            (false, b'"') => return index.strict_add(1),
            (false, _) => {}
        }
    }
    rest.len()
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

/// A recursive-descent parser over one action's tokens.
struct CParser {
    tokens: Vec<String>,
    index: usize,
}

impl CParser {
    fn peek(&self) -> &str {
        self.peek_at(0)
    }

    fn peek_at(&self, k: usize) -> &str {
        self.tokens
            .get(self.index.strict_add(k))
            .map_or("", String::as_str)
    }

    /// The next token, consumed; empty past the end.
    fn next(&mut self) -> String {
        let token = self.tokens.get(self.index).cloned().unwrap_or_default();
        self.advance();
        token
    }

    /// Consume the next token.
    const fn advance(&mut self) {
        self.index = self.index.strict_add(1);
    }

    fn skip_stars(&mut self) {
        while self.peek() == "*" {
            self.advance();
        }
    }

    fn eat(&mut self, expected: &str) {
        let got = self.next();
        assert_eq!(
            got, expected,
            "action parse: expected {expected} in {:?}",
            self.tokens
        );
    }

    fn expr(&mut self) -> CExpr {
        let cond = self.binary(0);
        if self.peek() == "?" {
            self.advance();
            let then = self.expr();
            self.eat(":");
            let otherwise = self.expr();
            return CExpr::Cond(Box::new(cond), Box::new(then), Box::new(otherwise));
        }
        cond
    }

    fn binary(&mut self, level: usize) -> CExpr {
        const LEVELS: &[&[&str]] = &[
            &["||"],
            &["&&"],
            &["==", "!="],
            &["<", ">", "<=", ">="],
            &["+", "-"],
        ];
        let Some(operators) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level.strict_add(1));
        while let Some(operator) = operators.iter().find(|operator| **operator == self.peek()) {
            self.advance();
            let right = self.binary(level.strict_add(1));
            left = CExpr::Bin(operator, Box::new(left), Box::new(right));
        }
        left
    }

    /// Whether token `k` ahead starts a type: a known type name, or any name followed
    /// by a `*`.
    fn is_type_at(&self, k: usize) -> bool {
        let name = self.peek_at(k);
        let pointer = self.peek_at(k.strict_add(1)) == "*";
        is_type_name(name)
            || (pointer
                && name
                    .chars()
                    .all(|character| character.is_alphanumeric() || character == '_'))
    }

    fn unary(&mut self) -> CExpr {
        match self.peek() {
            "!" => {
                self.advance();
                CExpr::Not(Box::new(self.unary()))
            }
            "-" => {
                self.advance();
                CExpr::Neg(Box::new(self.unary()))
            }
            "&" | "*" => {
                self.advance();
                self.unary()
            }
            "(" if self.is_type_at(1) => {
                self.advance();
                self.advance();
                self.skip_stars();
                self.eat(")");
                self.unary()
            }
            _ => self.postfix(),
        }
    }

    fn postfix(&mut self) -> CExpr {
        let mut value = self.primary();
        loop {
            let token = self.peek();
            if token == "("
                && let CExpr::Ident(name) = &value
            {
                let callee = name.clone();
                self.advance();
                value = CExpr::Call(callee, self.call_args());
            } else if token == "->" || token == "." {
                self.advance();
                let field = self.next();
                value = CExpr::Field(Box::new(value), field);
            } else if token == "[" {
                self.advance();
                let index = self.expr();
                self.eat("]");
                value = CExpr::Index(Box::new(value), Box::new(index));
            } else {
                return value;
            }
        }
    }

    /// The arguments of a call whose `(` was consumed, through its `)`.
    fn call_args(&mut self) -> Vec<CExpr> {
        let mut args = Vec::new();
        while !matches!(self.peek(), ")" | "") {
            args.push(self.call_arg());
            if self.peek() == "," {
                self.advance();
            }
        }
        self.eat(")");
        args
    }

    /// One call argument: a type (as in `sizeof`-like helpers) or an expression.
    fn call_arg(&mut self) -> CExpr {
        if self.is_type_at(0) && matches!(self.peek_at(1), "," | ")" | "*") {
            self.advance();
            self.skip_stars();
            CExpr::Type
        } else {
            self.expr()
        }
    }

    fn primary(&mut self) -> CExpr {
        let token = self.next();
        if token == "(" {
            let inner = self.expr();
            self.eat(")");
            return inner;
        }
        if token.starts_with('"') {
            let mut text = unescape(&token);
            while self.peek().starts_with('"') {
                let more = self.next();
                text.push_str(&unescape(&more));
            }
            return CExpr::Str(text);
        }
        if let Ok(number) = token.parse::<i64>() {
            return CExpr::Int(number);
        }
        CExpr::Ident(token)
    }
}

/// The value of a C string literal, quotes included.
fn unescape(quoted: &str) -> String {
    let inner = quoted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(quoted);
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(character) = chars.next() {
        if character == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(character);
        }
    }
    out
}

/// Action `action`, parsed once for the whole process.
fn parsed(action: usize) -> Option<&'static CExpr> {
    static PARSED: OnceLock<Vec<CExpr>> = OnceLock::new();
    let all = PARSED.get_or_init(|| {
        ACTIONS
            .iter()
            .map(|text| {
                let mut parser = CParser {
                    tokens: lex(text),
                    index: 0,
                };
                let expr = parser.expr();
                assert!(
                    parser.index == parser.tokens.len(),
                    "trailing tokens in action {text}"
                );
                expr
            })
            .collect()
    });
    all.get(action)
}

/// Run action `action` for an alternative that started at token `start`.
#[expect(
    clippy::min_ident_chars,
    reason = "min_ident_chars counts the anonymous lifetime `'_` that elided_lifetimes_in_paths requires; naming it instead trips single_use_lifetimes"
)]
pub fn run(
    parser: &mut Parser<'_>,
    action: usize,
    vars: &[(Option<&'static str>, Value)],
    start: usize,
) -> Value {
    let mut env = Env {
        parser,
        vars,
        start,
    };
    parsed(action).map_or(Value::Null, |expr| env.eval(expr))
}

/// One action's run: the parser, the variables the action can name, and where its
/// alternative started.
struct Env<'run, 'tokens> {
    parser: &'run mut Parser<'tokens>,
    vars: &'run [(Option<&'static str>, Value)],
    start: usize,
}

const fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Int(number) => *number != 0,
        Value::Str(_)
        | Value::Tok(_)
        | Value::Node(_)
        | Value::Seq(_)
        | Value::Ident(_)
        | Value::Extra(_) => true,
    }
}

const fn int(value: &Value) -> i64 {
    if let Value::Int(number) = value {
        *number
    } else {
        0
    }
}

/// A `usize` as a C int; no count in a parse comes near the limit.
#[must_use]
pub fn count(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// The items of an `asdl_seq`: NULL is empty, and a lone value is a sequence of one.
#[must_use]
pub fn seq(value: &Value) -> Vec<Value> {
    match value {
        Value::Seq(items) => items.as_ref().clone(),
        Value::Null => Vec::new(),
        Value::Int(_)
        | Value::Str(_)
        | Value::Tok(_)
        | Value::Node(_)
        | Value::Ident(_)
        | Value::Extra(_) => vec![value.clone()],
    }
}

/// The kind of a node, or empty for anything else.
#[must_use]
pub fn kind_of(value: &Value) -> &str {
    if let Value::Node(node) = value {
        node.kind
    } else {
        ""
    }
}

/// Argument `i` of a node, or NULL.
#[must_use]
pub fn arg(value: &Value, i: usize) -> Value {
    if let Value::Node(node) = value {
        node.args.get(i).cloned().unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

/// `int` arguments of `%c` hold a code point; C passes it on as an unsigned int.
fn format_char(code: i64) -> char {
    // The low 32 bits, as the C cast to `unsigned int` keeps.
    u32::try_from(code & 0xFFFF_FFFF)
        .ok()
        .and_then(char::from_u32)
        .unwrap_or('?')
}

/// The evaluated arguments of a helper call.
struct CallArgs {
    values: Vec<Value>,
}

impl CallArgs {
    /// Argument `index`, or NULL when the call has fewer.
    fn at(&self, index: usize) -> Value {
        self.values.get(index).cloned().unwrap_or(Value::Null)
    }

    /// The arguments from `index` on, as a varargs helper sees them.
    fn from(&self, index: usize) -> &[Value] {
        self.values.get(index..).unwrap_or_default()
    }

    /// The position an `EXTRA` argument carries, if any.
    fn extra(&self) -> Option<Pos> {
        self.values.iter().find_map(|value| {
            if let Value::Extra(pos) = value {
                Some(*pos)
            } else {
                None
            }
        })
    }
}

/// `lineno`, `col_offset`, `end_lineno`, `end_col_offset` of a token or node.
#[must_use]
#[expect(
    clippy::min_ident_chars,
    reason = "min_ident_chars counts the anonymous lifetime `'_` that elided_lifetimes_in_paths requires; naming it instead trips single_use_lifetimes"
)]
pub fn pos_of(parser: &Parser<'_>, value: &Value) -> Option<Pos> {
    match value {
        Value::Tok(index) => Some(parser.tok_pos(*index)),
        Value::Node(node) => node.pos,
        Value::Null
        | Value::Int(_)
        | Value::Str(_)
        | Value::Seq(_)
        | Value::Ident(_)
        | Value::Extra(_) => None,
    }
}

#[expect(
    clippy::min_ident_chars,
    reason = "min_ident_chars counts the anonymous lifetime `'_` that elided_lifetimes_in_paths requires; naming it instead trips single_use_lifetimes"
)]
impl Env<'_, '_> {
    fn action_str(&self, value: &Value) -> String {
        match value {
            Value::Str(text) => text.to_string(),
            Value::Ident(name) => (*name).to_owned(),
            Value::Int(number) => number.to_string(),
            Value::Tok(index) => String::from_utf8_lossy(self.parser.text(*index)).into_owned(),
            Value::Node(node) if node.kind == "Name" => node
                .args
                .first()
                .map_or_else(String::new, |name| self.action_str(name)),
            Value::Node(_) | Value::Null | Value::Seq(_) | Value::Extra(_) => String::new(),
        }
    }

    fn action_field(&self, value: &Value, name: &str) -> Value {
        match name {
            "lineno" | "col_offset" | "end_lineno" | "end_col_offset" => {
                let Some(pos) = pos_of(self.parser, value) else {
                    return Value::Int(0);
                };
                Value::Int(match name {
                    "lineno" => pos.lineno,
                    "col_offset" => pos.col,
                    "end_lineno" => pos.end_lineno,
                    _ => pos.end_col,
                })
            }
            "level" => {
                if let Value::Tok(index) = value {
                    Value::Int(count(self.parser.token(*index).level))
                } else {
                    Value::Int(0)
                }
            }
            "mark" => Value::Int(count(self.parser.mark)),
            "tokens" => Value::Ident("tokens"),
            "bytes" => Value::Str(self.action_str(value).into()),
            "kind" => Value::Str(format!("{}_kind", kind_of(value)).into()),
            "id" | "key" => arg(value, 0),
            "value" => {
                if kind_of(value) == "KeyValuePair" {
                    arg(value, 1)
                } else {
                    arg(value, 0)
                }
            }
            "args" => arg(value, 1),
            "keywords" => arg(value, 2),
            "arena" => Value::Null,
            // `->v`, `.Name`, `.Call`: views of the same node.
            _ => value.clone(),
        }
    }

    fn format_msg(&self, template: &str, values: &[Value]) -> String {
        let mut out = String::new();
        let mut args = values.iter();
        let mut chars = template.chars();
        while let Some(character) = chars.next() {
            if character != '%' {
                out.push(character);
                continue;
            }
            match chars.next() {
                Some('%') => out.push('%'),
                Some('R') => {
                    let text = args
                        .next()
                        .map(|value| self.action_str(value))
                        .unwrap_or_default();
                    write!(out, "'{text}'").unwrap_or_default();
                }
                Some('c') => out.push(format_char(args.next().map_or(0, int))),
                Some(_) => out.push_str(
                    &args
                        .next()
                        .map(|value| self.action_str(value))
                        .unwrap_or_default(),
                ),
                None => {}
            }
        }
        out
    }

    /// `RAISE_ERROR_KNOWN_LOCATION` at the start of `at`.
    fn raise_known(&mut self, at: &Value, msg: String) -> Value {
        match pos_of(self.parser, at) {
            Some(pos) => self.parser.raise_at(pos.lineno, pos.col.strict_add(1), msg),
            None => self.parser.raise_error(false, msg),
        }
        Value::Null
    }

    fn eval(&mut self, expr: &'static CExpr) -> Value {
        match expr {
            CExpr::Int(number) => Value::Int(*number),
            CExpr::Str(text) => Value::Str(text.as_str().into()),
            CExpr::Type => Value::Null,
            CExpr::Ident(name) => match name.as_str() {
                "NULL" => Value::Null,
                "EXTRA" => Value::Extra(self.parser.extra(self.start)),
                "p" => Value::Ident("p"),
                _ => self
                    .vars
                    .iter()
                    .find(|(var, _)| *var == Some(name.as_str()))
                    .map_or_else(|| Value::Ident(name.as_str()), |(_, value)| value.clone()),
            },
            CExpr::Field(base, name) => {
                let base_value = self.eval(base);
                self.action_field(&base_value, name)
            }
            CExpr::Index(base, index) => {
                // The base is evaluated for its effects; only the index is kept.
                let _base: Value = self.eval(base);
                let index_value = int(&self.eval(index));
                Value::Tok(usize::try_from(index_value.max(0)).unwrap_or(usize::MAX))
            }
            CExpr::Not(inner) => Value::Int(i64::from(!truthy(&self.eval(inner)))),
            CExpr::Neg(inner) => Value::Int(int(&self.eval(inner)).strict_neg()),
            CExpr::Bin(operator, left, right) => {
                let left_value = self.eval(left);
                let right_value = self.eval(right);
                Value::Int(self.binary_op(operator, &left_value, &right_value))
            }
            CExpr::Cond(cond, then, otherwise) => {
                if truthy(&self.eval(cond)) {
                    self.eval(then)
                } else {
                    self.eval(otherwise)
                }
            }
            CExpr::Call(name, args) => self.call(name, args),
        }
    }

    /// A C binary operator on two evaluated operands.
    fn binary_op(&self, operator: &str, left: &Value, right: &Value) -> i64 {
        match operator {
            "+" => int(left).strict_add(int(right)),
            "-" => int(left).strict_sub(int(right)),
            "==" | "!=" => {
                let equal = match (left, right) {
                    (Value::Int(left_number), Value::Int(right_number)) => {
                        left_number == right_number
                    }
                    (Value::Null, Value::Null) => true,
                    (Value::Str(_) | Value::Ident(_), Value::Str(_) | Value::Ident(_)) => {
                        self.action_str(left) == self.action_str(right)
                    }
                    _ => false,
                };
                i64::from(equal == (operator == "=="))
            }
            "&&" => i64::from(truthy(left) && truthy(right)),
            "||" => i64::from(truthy(left) || truthy(right)),
            "<" => i64::from(int(left) < int(right)),
            ">" => i64::from(int(left) > int(right)),
            "<=" => i64::from(int(left) <= int(right)),
            _ => i64::from(int(left) >= int(right)),
        }
    }

    fn call(&mut self, name: &'static str, args: &'static [CExpr]) -> Value {
        // Only the taken branch of a conditional is evaluated, so arguments are evaluated
        // eagerly here: none of the helpers below has side effects in its arguments.
        let call = CallArgs {
            values: args.iter().map(|arg_expr| self.eval(arg_expr)).collect(),
        };
        if let Some(value) = self.raising_helper(name, &call) {
            return value;
        }
        if let Some(value) = self.checking_helper(name, &call) {
            return value;
        }
        if let Some(value) = self.node_helper(name, &call) {
            return value;
        }
        if let Some(value) = sequence_helper(name, &call) {
            return value;
        }
        generic_node(name, call)
    }

    /// The helpers that raise a `SyntaxError`, and only that.
    fn raising_helper(&mut self, name: &str, call: &CallArgs) -> Option<Value> {
        match name {
            "RAISE_SYNTAX_ERROR"
            | "RAISE_INDENTATION_ERROR"
            | "RAISE_SYNTAX_ERROR_ON_NEXT_TOKEN" => {
                let msg = self.format_msg(&self.action_str(&call.at(0)), call.from(1));
                self.parser
                    .raise_error(name == "RAISE_SYNTAX_ERROR_ON_NEXT_TOKEN", msg);
                Some(Value::Null)
            }
            "RAISE_SYNTAX_ERROR_KNOWN_LOCATION" | "RAISE_SYNTAX_ERROR_STARTING_FROM" => {
                let msg = self.format_msg(&self.action_str(&call.at(1)), call.from(2));
                Some(self.raise_known(&call.at(0), msg))
            }
            "RAISE_SYNTAX_ERROR_KNOWN_RANGE" => {
                let msg = self.format_msg(&self.action_str(&call.at(2)), call.from(3));
                Some(self.raise_known(&call.at(0), msg))
            }
            "RAISE_ERROR_KNOWN_LOCATION" => {
                let msg = self.format_msg(&self.action_str(&call.at(6)), call.from(7));
                self.parser
                    .raise_at(int(&call.at(2)), int(&call.at(3)).strict_add(1), msg);
                Some(Value::Null)
            }
            "RAISE_SYNTAX_ERROR_INVALID_TARGET" => Some(self.raise_invalid_target(call)),
            "_PyPegen_arguments_parsing_error" => {
                let unpacking = seq(&arg(&call.at(1), 2))
                    .iter()
                    .any(|keyword| arg(keyword, 0).is_null());
                let msg = if unpacking {
                    "positional argument follows keyword argument unpacking"
                } else {
                    "positional argument follows keyword argument"
                };
                self.parser.raise_error(false, msg.into());
                Some(Value::Null)
            }
            "_PyPegen_nonparen_genexp_in_call" => {
                let call_args = seq(&arg(&call.at(1), 1));
                if call_args.len() <= 1 {
                    return Some(Value::Null);
                }
                let last = call_args.last().cloned().unwrap_or(Value::Null);
                Some(self.raise_known(&last, "Generator expression must be parenthesized".into()))
            }
            _ => None,
        }
    }

    /// `RAISE_SYNTAX_ERROR_INVALID_TARGET(type, e)`.
    fn raise_invalid_target(&mut self, call: &CallArgs) -> Value {
        let targets = self.action_str(&call.at(0));
        let Some(target) = invalid_target(&call.at(1), &targets) else {
            return Value::Null;
        };
        let verb = if targets == "DEL_TARGETS" {
            "delete"
        } else {
            "assign to"
        };
        let msg = format!("cannot {verb} {}", expr_name(&target));
        self.raise_known(&target, msg)
    }

    /// The helpers that check a construct and either pass it through or raise.
    fn checking_helper(&mut self, name: &str, call: &CallArgs) -> Option<Value> {
        match name {
            "CHECK"
            | "CHECK_NULL_ALLOWED"
            | "_PyPegen_set_expr_context"
            | "_PyPegen_add_type_comment_to_arg" => Some(call.at(1)),
            "CHECK_VERSION" => Some(call.at(3)),
            "PyErr_Occurred" => Some(Value::Int(i64::from(self.parser.error.is_some()))),
            "PyBytes_AS_STRING" | "U" => Some(call.at(0)),
            "_PyPegen_check_legacy_stmt" => {
                let legacy = kind_of(&call.at(1)) == "Name"
                    && matches!(self.action_str(&call.at(1)).as_str(), "print" | "exec");
                Some(Value::Int(i64::from(legacy)))
            }
            "_PyPegen_check_barry_as_flufl" => Some(self.check_barry_as_flufl(call)),
            "_PyPegen_checked_future_import" => {
                let module = self.action_str(&call.at(1));
                if int(&call.at(3)) == 0
                    && module == "__future__"
                    && seq(&call.at(2))
                        .iter()
                        .any(|alias| self.action_str(&arg(alias, 0)) == "barry_as_FLUFL")
                {
                    self.parser.barry = true;
                }
                Some(Value::node("ImportFrom", vec![], call.extra()))
            }
            "_PyPegen_ensure_real" | "_PyPegen_ensure_imaginary" => {
                Some(self.ensure_complex_part(name == "_PyPegen_ensure_real", call.at(1)))
            }
            "_PyPegen_check_fstring_conversion" => Some(self.check_fstring_conversion(call)),
            _ => None,
        }
    }

    /// `_PyPegen_check_barry_as_flufl`: `<>` only under `barry_as_FLUFL`, `!=` only
    /// without it.
    fn check_barry_as_flufl(&mut self, call: &CallArgs) -> Value {
        let Value::Tok(index) = call.at(1) else {
            return Value::Int(0);
        };
        let text = self.parser.text(index).to_vec();
        if self.parser.barry && text != b"<>" {
            self.parser
                .raise_error(false, "with Barry as BDFL, use '<>' instead of '!='".into());
            return Value::Int(-1);
        }
        if !self.parser.barry {
            return Value::Int(i64::from(text != b"!="));
        }
        Value::Int(0)
    }

    /// `_PyPegen_ensure_real` / `_PyPegen_ensure_imaginary` on `expr`.
    fn ensure_complex_part(&mut self, real: bool, expr: Value) -> Value {
        let complex =
            kind_of(&expr) == "Constant" && matches!(arg(&expr, 0), Value::Ident("complex"));
        if kind_of(&expr) != "Constant" || complex == real {
            let msg = if real {
                "real number required in complex literal"
            } else {
                "imaginary number required in complex literal"
            };
            return self.raise_known(&expr, msg.into());
        }
        expr
    }

    /// `_PyPegen_check_fstring_conversion`: the conversion must follow the `!` directly.
    fn check_fstring_conversion(&mut self, call: &CallArgs) -> Value {
        let (token, conv) = (call.at(1), call.at(2));
        let (Some(token_pos), Some(conv_pos)) =
            (pos_of(self.parser, &token), pos_of(self.parser, &conv))
        else {
            return Value::node("Result", vec![conv], None);
        };
        if (token_pos.lineno, token_pos.end_col) != (conv_pos.lineno, conv_pos.col) {
            return self.raise_known(
                &token,
                "f-string: conversion type must come right after the exclamanation mark".into(),
            );
        }
        Value::node("Result", vec![conv], None)
    }

    /// The helpers that build nodes, strings among them.
    fn node_helper(&mut self, name: &str, call: &CallArgs) -> Option<Value> {
        let value = match name {
            "_PyPegen_get_expr_name" => Value::Str(expr_name(&call.at(0)).into()),
            "_PyPegen_dummy_name" => Value::node("Name", vec![Value::Str("dummy".into())], None),
            "_PyPegen_join_names_with_dot" => self.join_names_with_dot(call),
            "_PyPegen_constant_from_string" => self.parser.constant_from_string(&call.at(1)),
            "_PyPegen_concatenate_strings" => self.parser.concatenate(&call.at(1), call.extra()),
            "_PyPegen_joined_str" => self
                .parser
                .joined_str(&call.at(1), &call.at(2), &call.at(3)),
            "_PyPegen_decoded_constant_from_token" => self.parser.decoded_constant(&call.at(1)),
            "_PyPegen_constant_from_token" => {
                let pos = pos_of(self.parser, &call.at(1));
                Value::node(
                    "Constant",
                    vec![Value::Ident("fstring_part"), call.at(1)],
                    pos,
                )
            }
            "_PyPegen_formatted_value" => self.parser.formatted_value(&call.values, call.extra()),
            "_PyPegen_setup_full_format_spec" => {
                if call.at(2).is_null() {
                    return Some(Value::Null);
                }
                let joined = Value::node("JoinedStr", vec![call.at(2)], call.extra());
                Value::node("Result", vec![joined], None)
            }
            "_PyPegen_interactive_exit" => Value::Null,
            _ => return None,
        };
        Some(value)
    }

    /// `_PyPegen_join_names_with_dot`: a `Name` spanning both.
    fn join_names_with_dot(&self, call: &CallArgs) -> Value {
        let (first_name, last_name) = (call.at(1), call.at(2));
        let joined = format!(
            "{}.{}",
            self.action_str(&first_name),
            self.action_str(&last_name)
        );
        let pos = match (
            pos_of(self.parser, &first_name),
            pos_of(self.parser, &last_name),
        ) {
            (Some(first), Some(last)) => Some(Pos {
                end_lineno: last.end_lineno,
                end_col: last.end_col,
                ..first
            }),
            _ => None,
        };
        Value::node("Name", vec![Value::Str(joined.into())], pos)
    }
}

/// The helpers that only rearrange sequences.
fn sequence_helper(name: &str, call: &CallArgs) -> Option<Value> {
    let value = match name {
        "_PyPegen_get_last_comprehension_item" => last_comprehension_item(&call.at(0)),
        "PyPegen_last_item" => seq(&call.at(0)).last().cloned().unwrap_or(Value::Null),
        "PyPegen_first_item" => seq(&call.at(0)).first().cloned().unwrap_or(Value::Null),
        "asdl_seq_LEN" => Value::Int(count(seq(&call.at(0)).len())),
        "asdl_seq_GET" => usize::try_from(int(&call.at(1)))
            .ok()
            .and_then(|index| seq(&call.at(0)).get(index).cloned())
            .unwrap_or(Value::Null),
        _ => return building_helper(name, call),
    };
    Some(value)
}

/// The helpers that build sequences and pairs out of their arguments.
fn building_helper(name: &str, call: &CallArgs) -> Option<Value> {
    let value = match name {
        "_PyPegen_singleton_seq" => Value::Seq(vec![call.at(1)].into()),
        "_PyPegen_seq_insert_in_front" => {
            let mut items = vec![call.at(1)];
            items.extend(seq(&call.at(2)));
            Value::Seq(items.into())
        }
        "_PyPegen_seq_append_to_end" => {
            let mut items = seq(&call.at(1));
            items.push(call.at(2));
            Value::Seq(items.into())
        }
        "_PyPegen_seq_flatten" => sequence(seq(&call.at(1)).iter().flat_map(seq).collect()),
        "_PyPegen_join_sequences" => {
            let mut items = seq(&call.at(1));
            items.extend(seq(&call.at(2)));
            Value::Seq(items.into())
        }
        "_PyPegen_cmpop_expr_pair" => pair_node("CmpopExprPair", call),
        "_PyPegen_get_cmpops" => {
            sequence(seq(&call.at(1)).iter().map(|pair| arg(pair, 0)).collect())
        }
        "_PyPegen_get_exprs" => {
            sequence(seq(&call.at(1)).iter().map(|pair| arg(pair, 1)).collect())
        }
        "_PyPegen_keyword_or_starred" => pair_node("KeywordOrStarred", call),
        "_PyPegen_key_value_pair" => pair_node("KeyValuePair", call),
        "_PyPegen_seq_extract_starred_exprs" => keyword_or_starred(&call.at(1), false),
        "_PyPegen_seq_delete_starred_exprs" => keyword_or_starred(&call.at(1), true),
        "_PyPegen_collect_call_seqs" => {
            let mut call_args = seq(&call.at(1));
            call_args.extend(seq(&keyword_or_starred(&call.at(2), false)));
            let keywords = keyword_or_starred(&call.at(2), true);
            Value::node(
                "Call",
                vec![Value::Null, Value::Seq(call_args.into()), keywords],
                call.extra(),
            )
        }
        _ => return None,
    };
    Some(value)
}

/// An `asdl_seq` of `items`.
fn sequence(items: Vec<Value>) -> Value {
    Value::Seq(items.into())
}

/// A node of `kind` holding the call's first two arguments after the parser.
fn pair_node(kind: &'static str, call: &CallArgs) -> Value {
    Value::node(kind, vec![call.at(1), call.at(2)], None)
}

/// What a function this file does not know builds: a node named after it.
fn generic_node(name: &'static str, call: CallArgs) -> Value {
    let kind = name.strip_prefix("_PyAST_").unwrap_or(name);
    let pos = call.extra();
    let args = call
        .values
        .into_iter()
        .filter(|value| !matches!(value, Value::Extra(_)))
        .collect();
    Value::node(kind, args, pos)
}

/// `_PyPegen_get_expr_name`'s name for the kind of `value`.
fn expr_name(value: &Value) -> &'static str {
    match kind_of(value) {
        "Attribute" => "attribute",
        "Subscript" => "subscript",
        "Starred" => "starred",
        "Name" => "name",
        "List" => "list",
        "Tuple" => "tuple",
        "Lambda" => "lambda",
        "Call" => "function call",
        "GeneratorExp" => "generator expression",
        "Yield" | "YieldFrom" => "yield expression",
        "Await" => "await expression",
        "ListComp" => "list comprehension",
        "SetComp" => "set comprehension",
        "DictComp" => "dict comprehension",
        "Dict" => "dict literal",
        "Set" => "set display",
        "JoinedStr" | "FormattedValue" => "f-string expression",
        "Constant" => {
            if let Value::Ident(name) = arg(value, 0) {
                constant_name(name)
            } else {
                "literal"
            }
        }
        "Compare" => "comparison",
        "IfExp" => "conditional expression",
        "NamedExpr" => "named expression",
        // `BoolOp`, `BinOp` and `UnaryOp` among them.
        _ => "expression",
    }
}

/// The name of a constant written as the C identifier `name`.
fn constant_name(name: &str) -> &'static str {
    match name {
        "Py_None" => "None",
        "Py_False" => "False",
        "Py_True" => "True",
        "Py_Ellipsis" => "ellipsis",
        _ => "literal",
    }
}

fn invalid_target(value: &Value, targets: &str) -> Option<Value> {
    match kind_of(value) {
        "List" | "Tuple" => seq(&arg(value, 0))
            .iter()
            .find_map(|element| invalid_target(element, targets)),
        "Starred" => {
            if targets == "DEL_TARGETS" {
                Some(value.clone())
            } else {
                invalid_target(&arg(value, 0), targets)
            }
        }
        "Compare" => {
            if targets == "FOR_TARGETS" {
                let ops = seq(&arg(value, 1));
                if matches!(ops.first(), Some(Value::Ident("In"))) {
                    return invalid_target(&arg(value, 0), targets);
                }
                return None;
            }
            Some(value.clone())
        }
        "Name" | "Subscript" | "Attribute" => None,
        _ if value.is_null() => None,
        _ => Some(value.clone()),
    }
}

fn last_comprehension_item(comprehension: &Value) -> Value {
    let ifs = seq(&arg(comprehension, 2));
    ifs.last().cloned().unwrap_or_else(|| arg(comprehension, 1))
}

fn keyword_or_starred(items: &Value, keywords: bool) -> Value {
    let picked: Vec<Value> = seq(items)
        .iter()
        .filter(|item| (int(&arg(item, 1)) != 0) == keywords)
        .map(|item| arg(item, 0))
        .collect();
    if picked.is_empty() {
        Value::Null
    } else {
        Value::Seq(picked.into())
    }
}

/// Decimal integer literals longer than `sys.get_int_max_str_digits()` (4300).
#[must_use]
pub fn too_many_digits(text: &str) -> Option<usize> {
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
