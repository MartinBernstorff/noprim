//! OWNER: agent A. CPython-compatible `ast.unparse` for expressions.
//!
//! A port of the expression half of CPython 3.13's `Lib/ast.py` `_Unparser`.
//! Each method notes the `_Unparser` method it mirrors. Ruff's AST differs
//! from CPython's in a few places (numbers keep their parsed value, strings
//! keep their implicitly concatenated parts, f-string debug text is stored on
//! the interpolation), and those are normalised here to what CPython's parser
//! would have produced.
mod printable;
mod pyrepr;

use ruff_python_ast::{
    BoolOp, CmpOp, ConversionFlag, Expr, FStringPartRef, InterpolatedStringElement,
    InterpolatedStringElements, Number, Operator, Parameters, UnaryOp,
};

/// Exactly what CPython 3.13's `ast.unparse(expr)` returns for the same expression.
/// `source` is the whole module text, in case original spelling is needed.
pub fn unparse(expr: &Expr, source: &str) -> String {
    let mut unparser = Unparser::new(source);
    unparser.expr(expr, TEST);
    unparser.out
}

// `_Precedence`. Values follow CPython's `auto()` numbering; `BOR == EXPR`.
const NAMED_EXPR: u8 = 1;
const TUPLE: u8 = 2;
const YIELD: u8 = 3;
const TEST: u8 = 4;
const OR: u8 = 5;
const AND: u8 = 6;
const NOT: u8 = 7;
const CMP: u8 = 8;
const EXPR: u8 = 9;
const BOR: u8 = EXPR;
const BXOR: u8 = 10;
const BAND: u8 = 11;
const SHIFT: u8 = 12;
const ARITH: u8 = 13;
const TERM: u8 = 14;
const FACTOR: u8 = 15;
const POWER: u8 = 16;
const AWAIT: u8 = 17;
const ATOM: u8 = 18;

/// `_Precedence.next()`: saturates at `ATOM`.
fn next(precedence: u8) -> u8 {
    (precedence + 1).min(ATOM)
}

const MULTI_QUOTES: [&str; 2] = ["\"\"\"", "'''"];
const ALL_QUOTES: [&str; 4] = ["'", "\"", "\"\"\"", "'''"];

/// CPython's `JoinedStr.values` / `FormattedValue` shape.
enum FPart<'a> {
    Constant(String),
    Formatted {
        expr: &'a Expr,
        conversion: Option<char>,
        format_spec: Option<Vec<FPart<'a>>>,
    },
}

struct Unparser<'s> {
    out: String,
    source: &'s str,
}

impl<'s> Unparser<'s> {
    fn new(source: &'s str) -> Self {
        Self {
            out: String::new(),
            source,
        }
    }

    fn write(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn open_if(&mut self, condition: bool, start: &str) {
        if condition {
            self.write(start);
        }
    }

    /// `items_view`: a single item gets a trailing comma.
    fn items_view(&mut self, items: &[Expr]) {
        if items.len() == 1 {
            self.expr(&items[0], TEST);
            self.write(",");
        } else {
            self.interleave(items, TEST);
        }
    }

    fn interleave(&mut self, items: &[Expr], precedence: u8) {
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.write(", ");
            }
            self.expr(item, precedence);
        }
    }

    /// `traverse(node)` where `precedence` is what the parent set via
    /// `set_precedence` (CPython's default is `TEST`).
    fn expr(&mut self, expr: &Expr, precedence: u8) {
        match expr {
            Expr::BoolOp(node) => {
                let (operator, mut operator_precedence) = match node.op {
                    BoolOp::And => (" and ", AND),
                    BoolOp::Or => (" or ", OR),
                };
                let parens = precedence > operator_precedence;
                self.open_if(parens, "(");
                for (index, value) in node.values.iter().enumerate() {
                    if index > 0 {
                        self.write(operator);
                    }
                    // `increasing_level_traverse`: each operand binds tighter.
                    operator_precedence = next(operator_precedence);
                    self.expr(value, operator_precedence);
                }
                self.open_if(parens, ")");
            }
            Expr::Named(node) => {
                let parens = precedence > NAMED_EXPR;
                self.open_if(parens, "(");
                self.expr(&node.target, ATOM);
                self.write(" := ");
                self.expr(&node.value, ATOM);
                self.open_if(parens, ")");
            }
            Expr::BinOp(node) => {
                let (operator, operator_precedence) = binop(node.op);
                let parens = precedence > operator_precedence;
                self.open_if(parens, "(");
                let (left, right) = if node.op == Operator::Pow {
                    (next(operator_precedence), operator_precedence)
                } else {
                    (operator_precedence, next(operator_precedence))
                };
                self.expr(&node.left, left);
                self.write(" ");
                self.write(operator);
                self.write(" ");
                self.expr(&node.right, right);
                self.open_if(parens, ")");
            }
            Expr::UnaryOp(node) => {
                let (operator, operator_precedence) = match node.op {
                    UnaryOp::Invert => ("~", FACTOR),
                    UnaryOp::Not => ("not", NOT),
                    UnaryOp::UAdd => ("+", FACTOR),
                    UnaryOp::USub => ("-", FACTOR),
                };
                let parens = precedence > operator_precedence;
                self.open_if(parens, "(");
                self.write(operator);
                if operator_precedence != FACTOR {
                    self.write(" ");
                }
                self.expr(&node.operand, operator_precedence);
                self.open_if(parens, ")");
            }
            Expr::Lambda(node) => {
                let parens = precedence > TEST;
                self.open_if(parens, "(");
                self.write("lambda");
                let mut arguments = Unparser::new(self.source);
                if let Some(parameters) = &node.parameters {
                    arguments.arguments(parameters);
                }
                if !arguments.out.is_empty() {
                    self.write(" ");
                    self.write(&arguments.out);
                }
                self.write(": ");
                self.expr(&node.body, TEST);
                self.open_if(parens, ")");
            }
            Expr::If(node) => {
                let parens = precedence > TEST;
                self.open_if(parens, "(");
                self.expr(&node.body, next(TEST));
                self.write(" if ");
                self.expr(&node.test, next(TEST));
                self.write(" else ");
                self.expr(&node.orelse, TEST);
                self.open_if(parens, ")");
            }
            Expr::Dict(node) => {
                self.write("{");
                for (index, item) in node.items.iter().enumerate() {
                    if index > 0 {
                        self.write(", ");
                    }
                    match &item.key {
                        None => {
                            self.write("**");
                            self.expr(&item.value, EXPR);
                        }
                        Some(key) => {
                            self.expr(key, TEST);
                            self.write(": ");
                            self.expr(&item.value, TEST);
                        }
                    }
                }
                self.write("}");
            }
            Expr::Set(node) => {
                if node.elts.is_empty() {
                    self.write("{*()}");
                } else {
                    self.write("{");
                    self.interleave(&node.elts, TEST);
                    self.write("}");
                }
            }
            Expr::ListComp(node) => {
                self.write("[");
                self.expr(&node.elt, TEST);
                self.comprehensions(&node.generators);
                self.write("]");
            }
            Expr::SetComp(node) => {
                self.write("{");
                self.expr(&node.elt, TEST);
                self.comprehensions(&node.generators);
                self.write("}");
            }
            Expr::DictComp(node) => {
                self.write("{");
                if let Some(key) = &node.key {
                    self.expr(key, TEST);
                }
                self.write(": ");
                self.expr(&node.value, TEST);
                self.comprehensions(&node.generators);
                self.write("}");
            }
            Expr::Generator(node) => {
                self.write("(");
                self.expr(&node.elt, TEST);
                self.comprehensions(&node.generators);
                self.write(")");
            }
            Expr::Await(node) => {
                let parens = precedence > AWAIT;
                self.open_if(parens, "(");
                self.write("await ");
                self.expr(&node.value, ATOM);
                self.open_if(parens, ")");
            }
            Expr::Yield(node) => {
                let parens = precedence > YIELD;
                self.open_if(parens, "(");
                self.write("yield");
                if let Some(value) = &node.value {
                    self.write(" ");
                    self.expr(value, ATOM);
                }
                self.open_if(parens, ")");
            }
            Expr::YieldFrom(node) => {
                let parens = precedence > YIELD;
                self.open_if(parens, "(");
                self.write("yield from ");
                self.expr(&node.value, ATOM);
                self.open_if(parens, ")");
            }
            Expr::Compare(node) => {
                let parens = precedence > CMP;
                self.open_if(parens, "(");
                let (left, comparators) = node.operands.split_first().expect("left operand");
                self.expr(left, next(CMP));
                for (op, comparator) in node.ops.iter().zip(comparators) {
                    self.write(" ");
                    self.write(cmpop(*op));
                    self.write(" ");
                    self.expr(comparator, next(CMP));
                }
                self.open_if(parens, ")");
            }
            Expr::Call(node) => {
                self.expr(&node.func, ATOM);
                self.write("(");
                let mut comma = false;
                for arg in &node.arguments.args {
                    if comma {
                        self.write(", ");
                    }
                    comma = true;
                    self.expr(arg, TEST);
                }
                for keyword in &node.arguments.keywords {
                    if comma {
                        self.write(", ");
                    }
                    comma = true;
                    match &keyword.arg {
                        None => self.write("**"),
                        Some(arg) => {
                            self.write(arg.as_str());
                            self.write("=");
                        }
                    }
                    self.expr(&keyword.value, TEST);
                }
                self.write(")");
            }
            Expr::FString(node) => {
                let mut parts = Vec::new();
                for part in &node.value {
                    match part {
                        FStringPartRef::Literal(literal) => {
                            push_constant(&mut parts, &literal.value)
                        }
                        FStringPartRef::FString(fstring) => {
                            push_elements(&mut parts, &fstring.elements)
                        }
                    }
                }
                self.joined_str("f", &parts);
            }
            Expr::TString(node) => {
                // Python 3.13 cannot parse t-strings, so there is no oracle; render
                // them with the f-string algorithm and a `t` prefix.
                let mut parts = Vec::new();
                for tstring in &node.value {
                    push_elements(&mut parts, &tstring.elements);
                }
                self.joined_str("t", &parts);
            }
            Expr::StringLiteral(node) => {
                // CPython sets `kind == "u"` only for a lowercase `u` prefix on
                // the first part; ruff does not record the prefix's case.
                let lowercase_u = node.value.iter().next().is_some_and(|part| {
                    part.flags.prefix().is_unicode()
                        && self.source.as_bytes().get(part.range.start().to_usize()) == Some(&b'u')
                });
                if lowercase_u {
                    self.write("u");
                }
                let repr = match self.surrogate_aware_value(node) {
                    Some(codepoints) => pyrepr::codepoints_repr(&codepoints),
                    None => pyrepr::str_repr(node.value.to_str()),
                };
                self.write(&repr);
            }
            Expr::BytesLiteral(node) => {
                let bytes: Vec<u8> = node.value.bytes().collect();
                let repr = pyrepr::bytes_repr(&bytes);
                self.write(&repr);
            }
            Expr::NumberLiteral(node) => {
                let text = match &node.value {
                    Number::Int(int) => pyrepr::int_repr(int),
                    Number::Float(value) => pyrepr::constant_float(*value),
                    Number::Complex { real, imag } => pyrepr::constant_complex(*real, *imag),
                };
                self.write(&text);
            }
            Expr::BooleanLiteral(node) => self.write(if node.value { "True" } else { "False" }),
            Expr::NoneLiteral(_) => self.write("None"),
            Expr::EllipsisLiteral(_) => self.write("..."),
            Expr::Attribute(node) => {
                self.expr(&node.value, ATOM);
                // `3.__abs__()` is a syntax error. CPython checks
                // `isinstance(value, int)`, which includes `True`/`False`.
                if matches!(
                    &*node.value,
                    Expr::NumberLiteral(number) if matches!(number.value, Number::Int(_))
                ) || matches!(&*node.value, Expr::BooleanLiteral(_))
                {
                    self.write(" ");
                }
                self.write(".");
                self.write(node.attr.as_str());
            }
            Expr::Subscript(node) => {
                self.expr(&node.value, ATOM);
                self.write("[");
                match &*node.slice {
                    Expr::Tuple(tuple) if !tuple.elts.is_empty() => self.items_view(&tuple.elts),
                    slice => self.expr(slice, TEST),
                }
                self.write("]");
            }
            Expr::Starred(node) => {
                self.write("*");
                self.expr(&node.value, EXPR);
            }
            Expr::Name(node) => self.write(node.id.as_str()),
            Expr::List(node) => {
                self.write("[");
                self.interleave(&node.elts, TEST);
                self.write("]");
            }
            Expr::Tuple(node) => {
                let parens = node.elts.is_empty() || precedence > TUPLE;
                self.open_if(parens, "(");
                self.items_view(&node.elts);
                self.open_if(parens, ")");
            }
            Expr::Slice(node) => {
                if let Some(lower) = &node.lower {
                    self.expr(lower, TEST);
                }
                self.write(":");
                if let Some(upper) = &node.upper {
                    self.expr(upper, TEST);
                }
                if let Some(step) = &node.step {
                    self.write(":");
                    self.expr(step, TEST);
                }
            }
            Expr::IpyEscapeCommand(node) => {
                // Not Python syntax; only produced in IPython mode.
                self.write(&node.value);
            }
        }
    }

    /// The literal's value as codepoints with lone surrogates restored, if
    /// ruff replaced any with U+FFFD; `None` when the plain value is exact.
    fn surrogate_aware_value(&self, node: &ruff_python_ast::ExprStringLiteral) -> Option<Vec<u32>> {
        if !node.value.to_str().contains('\u{FFFD}') {
            return None;
        }
        let mut codepoints = Vec::new();
        for part in &node.value {
            let literal = self
                .source
                .get(part.range.start().to_usize()..part.range.end().to_usize())?;
            match pyrepr::recover_surrogates(literal, &part.value) {
                Some(recovered) => codepoints.extend(recovered),
                None => codepoints.extend(part.value.chars().map(u32::from)),
            }
        }
        Some(codepoints)
    }

    /// `visit_comprehension` for each generator.
    fn comprehensions(&mut self, generators: &[ruff_python_ast::Comprehension]) {
        for generator in generators {
            self.write(if generator.is_async {
                " async for "
            } else {
                " for "
            });
            self.expr(&generator.target, TUPLE);
            self.write(" in ");
            self.expr(&generator.iter, next(TEST));
            for condition in &generator.ifs {
                self.write(" if ");
                self.expr(condition, next(TEST));
            }
        }
    }

    /// `visit_arguments`.
    fn arguments(&mut self, parameters: &Parameters) {
        let mut first = true;
        let posonly = parameters.posonlyargs.len();
        let all = parameters.posonlyargs.iter().chain(parameters.args.iter());
        for (index, parameter) in all.enumerate() {
            if first {
                first = false;
            } else {
                self.write(", ");
            }
            self.arg(&parameter.parameter);
            if let Some(default) = &parameter.default {
                self.write("=");
                self.expr(default, TEST);
            }
            if index + 1 == posonly {
                self.write(", /");
            }
        }
        if parameters.vararg.is_some() || !parameters.kwonlyargs.is_empty() {
            if first {
                first = false;
            } else {
                self.write(", ");
            }
            self.write("*");
            if let Some(vararg) = &parameters.vararg {
                self.arg(vararg);
            }
        }
        for parameter in &parameters.kwonlyargs {
            self.write(", ");
            self.arg(&parameter.parameter);
            if let Some(default) = &parameter.default {
                self.write("=");
                self.expr(default, TEST);
            }
        }
        if let Some(kwarg) = &parameters.kwarg {
            if !first {
                self.write(", ");
            }
            self.write("**");
            self.arg(kwarg);
        }
    }

    /// `visit_arg`.
    fn arg(&mut self, parameter: &ruff_python_ast::Parameter) {
        self.write(parameter.name.as_str());
        if let Some(annotation) = &parameter.annotation {
            self.write(": ");
            self.expr(annotation, TEST);
        }
    }

    /// `visit_JoinedStr`, with `prefix` written first.
    fn joined_str(&mut self, prefix: &str, values: &[FPart<'_>]) {
        self.write(prefix);

        let fstring_parts: Vec<(String, bool)> = values
            .iter()
            .map(|value| {
                let mut buffer = Unparser::new(self.source);
                buffer.fstring_inner(std::slice::from_ref(value), false);
                (buffer.out, matches!(value, FPart::Constant(_)))
            })
            .collect();

        let mut new_fstring_parts: Vec<String> = Vec::new();
        let mut quote_types: Vec<String> = ALL_QUOTES.iter().map(|q| q.to_string()).collect();
        let mut fallback_to_repr = false;
        for (value, is_constant) in &fstring_parts {
            if *is_constant {
                let (value, new_quote_types) = str_literal_helper(value, &quote_types, true);
                if new_quote_types.iter().all(|q| !quote_types.contains(q)) {
                    fallback_to_repr = true;
                    break;
                }
                quote_types = new_quote_types;
                new_fstring_parts.push(value);
            } else {
                if value.contains('\n') {
                    quote_types.retain(|q| MULTI_QUOTES.contains(&q.as_str()));
                }
                let new_quote_types: Vec<String> = quote_types
                    .iter()
                    .filter(|q| !value.contains(q.as_str()))
                    .cloned()
                    .collect();
                if !new_quote_types.is_empty() {
                    quote_types = new_quote_types;
                }
                new_fstring_parts.push(value.clone());
            }
        }

        if fallback_to_repr {
            quote_types = vec!["'''".to_string()];
            new_fstring_parts.clear();
            for (value, is_constant) in &fstring_parts {
                if *is_constant {
                    // `repr('"' + value)` always uses single quotes; strip `'"` and `'`.
                    let repr = pyrepr::str_repr(&format!("\"{value}"));
                    new_fstring_parts.push(repr[2..repr.len() - 1].to_string());
                } else {
                    new_fstring_parts.push(value.clone());
                }
            }
        }

        let quote = quote_types[0].clone();
        self.write(&quote);
        for part in &new_fstring_parts {
            self.write(part);
        }
        self.write(&quote);
    }

    /// `_write_fstring_inner` over a `JoinedStr`'s values.
    fn fstring_inner(&mut self, values: &[FPart<'_>], is_format_spec: bool) {
        for value in values {
            match value {
                FPart::Constant(text) => {
                    let mut text = text.replace('{', "{{").replace('}', "}}");
                    if is_format_spec {
                        text = text
                            .replace('\\', "\\\\")
                            .replace('\'', "\\'")
                            .replace('"', "\\\"")
                            .replace('\n', "\\n");
                    }
                    self.write(&text);
                }
                FPart::Formatted {
                    expr,
                    conversion,
                    format_spec,
                } => {
                    // `visit_FormattedValue`.
                    self.write("{");
                    let mut inner = Unparser::new(self.source);
                    inner.expr(expr, next(TEST));
                    if inner.out.starts_with('{') {
                        self.write(" ");
                    }
                    self.write(&inner.out);
                    if let Some(conversion) = conversion {
                        self.out.push('!');
                        self.out.push(*conversion);
                    }
                    if let Some(format_spec) = format_spec {
                        self.write(":");
                        self.fstring_inner(format_spec, true);
                    }
                    self.write("}");
                }
            }
        }
    }
}

/// Append a string constant, merging with a preceding constant like CPython's
/// parser does; empty constants are dropped.
fn push_constant(parts: &mut Vec<FPart<'_>>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(FPart::Constant(previous)) = parts.last_mut() {
        previous.push_str(text);
    } else {
        parts.push(FPart::Constant(text.to_string()));
    }
}

fn push_elements<'a>(parts: &mut Vec<FPart<'a>>, elements: &'a InterpolatedStringElements) {
    for element in elements {
        match element {
            InterpolatedStringElement::Literal(literal) => push_constant(parts, &literal.value),
            InterpolatedStringElement::Interpolation(interpolation) => {
                let mut conversion = match interpolation.conversion {
                    ConversionFlag::None => None,
                    ConversionFlag::Str => Some('s'),
                    ConversionFlag::Ascii => Some('a'),
                    ConversionFlag::Repr => Some('r'),
                };
                if let Some(debug_text) = &interpolation.debug_text {
                    // `f"{x=}"` becomes `Constant("x=")` followed by the value,
                    // converted with `!r` unless a conversion or spec is given.
                    push_constant(parts, debug_text.as_str());
                    if conversion.is_none() && interpolation.format_spec.is_none() {
                        conversion = Some('r');
                    }
                }
                let format_spec = interpolation.format_spec.as_ref().map(|spec| {
                    let mut spec_parts = Vec::new();
                    push_elements(&mut spec_parts, &spec.elements);
                    spec_parts
                });
                parts.push(FPart::Formatted {
                    expr: &interpolation.expression,
                    conversion,
                    format_spec,
                });
            }
        }
    }
}

/// `_str_literal_helper`: returns the escaped body and the usable quote types.
fn str_literal_helper(
    string: &str,
    quote_types: &[String],
    escape_special_whitespace: bool,
) -> (String, Vec<String>) {
    let mut escaped = String::with_capacity(string.len());
    for c in string.chars() {
        if !escape_special_whitespace && (c == '\n' || c == '\t') {
            escaped.push(c);
        } else if c == '\\' || !pyrepr::is_printable(c) {
            pyrepr::push_unicode_escape(&mut escaped, c);
        } else {
            escaped.push(c);
        }
    }
    let mut possible: Vec<String> = quote_types.to_vec();
    if escaped.contains('\n') {
        possible.retain(|q| MULTI_QUOTES.contains(&q.as_str()));
    }
    possible.retain(|q| !escaped.contains(q.as_str()));
    if possible.is_empty() {
        let repr = pyrepr::str_repr(string);
        let first = repr.chars().next().expect("repr is quoted");
        let quote = quote_types
            .iter()
            .find(|q| q.contains(first))
            .cloned()
            .unwrap_or_else(|| first.to_string());
        return (repr[1..repr.len() - 1].to_string(), vec![quote]);
    }
    if let Some(last) = escaped.chars().last() {
        // Stable sort: quotes whose character differs from the last one first.
        possible.sort_by_key(|q| q.starts_with(last));
        if possible[0].starts_with(last) {
            debug_assert_eq!(possible[0].len(), 3);
            escaped.pop();
            escaped.push('\\');
            escaped.push(last);
        }
    }
    (escaped, possible)
}

fn binop(op: Operator) -> (&'static str, u8) {
    match op {
        Operator::Add => ("+", ARITH),
        Operator::Sub => ("-", ARITH),
        Operator::Mult => ("*", TERM),
        Operator::MatMult => ("@", TERM),
        Operator::Div => ("/", TERM),
        Operator::Mod => ("%", TERM),
        Operator::LShift => ("<<", SHIFT),
        Operator::RShift => (">>", SHIFT),
        Operator::BitOr => ("|", BOR),
        Operator::BitXor => ("^", BXOR),
        Operator::BitAnd => ("&", BAND),
        Operator::FloorDiv => ("//", TERM),
        Operator::Pow => ("**", POWER),
    }
}

fn cmpop(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "==",
        CmpOp::NotEq => "!=",
        CmpOp::Lt => "<",
        CmpOp::LtE => "<=",
        CmpOp::Gt => ">",
        CmpOp::GtE => ">=",
        CmpOp::Is => "is",
        CmpOp::IsNot => "is not",
        CmpOp::In => "in",
        CmpOp::NotIn => "not in",
    }
}

#[cfg(test)]
mod tests;
