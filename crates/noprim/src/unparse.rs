//! OWNER: agent A. CPython-compatible `ast.unparse` for expressions.
//!
//! A port of the expression half of `CPython` 3.13's `Lib/ast.py` `_Unparser`.
//! Each method notes the `_Unparser` method it mirrors. Ruff's AST differs
//! from `CPython`'s in a few places (numbers keep their parsed value, strings
//! keep their implicitly concatenated parts, f-string debug text is stored on
//! the interpolation), and those are normalised here to what `CPython`'s parser
//! would have produced.
/// The code points `str.isprintable()` rejects, generated from `CPython`.
pub mod printable;
pub mod pyrepr;

use core::slice;
use ruff_python_ast::{
    BoolOp, CmpOp, Comprehension, ConversionFlag, Expr, ExprAttribute, ExprBinOp, ExprBoolOp,
    ExprBytesLiteral, ExprCall, ExprCompare, ExprDict, ExprDictComp, ExprFString, ExprIf,
    ExprLambda, ExprNumberLiteral, ExprSet, ExprSlice, ExprStringLiteral, ExprSubscript,
    ExprTString, ExprTuple, ExprUnaryOp, ExprYield, FStringPartRef, InterpolatedElement,
    InterpolatedStringElement, InterpolatedStringElements, Number, Operator, Parameter,
    ParameterWithDefault, Parameters, UnaryOp,
};

/// Exactly what `CPython` 3.13's `ast.unparse(expr)` returns for the same expression.
/// `source` is the whole module text, in case original spelling is needed.
#[must_use]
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
const BOOL_OR: u8 = 5;
const BOOL_AND: u8 = 6;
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
    precedence.saturating_add(1).min(ATOM)
}

/// The triple quotes.
const MULTI_QUOTES: [&str; 2] = ["\"\"\"", "'''"];
/// Every quote `_str_literal_helper` may choose, in preference order.
const ALL_QUOTES: [&str; 4] = ["'", "\"", "\"\"\"", "'''"];

/// `CPython`'s `JoinedStr.values` / `FormattedValue` shape.
enum FPart<'expr> {
    /// A `Constant` string.
    Constant(String),
    /// A `FormattedValue`.
    Formatted {
        /// The interpolated expression.
        expr: &'expr Expr,
        /// `!s`, `!r` or `!a`, if any.
        conversion: Option<char>,
        /// The format spec's own values, if any.
        format_spec: Option<Vec<Self>>,
    },
}

/// `_Unparser`: writes into `out`.
struct Unparser<'src> {
    /// What has been written so far.
    out: String,
    /// The whole module text.
    source: &'src str,
}

impl<'src> Unparser<'src> {
    /// An unparser with nothing written yet.
    const fn new(source: &'src str) -> Self {
        Self {
            out: String::new(),
            source,
        }
    }

    /// `write`.
    fn write(&mut self, text: &str) {
        self.out.push_str(text);
    }

    /// Writes `start` when `condition` holds: half of `delimit_if`.
    fn open_if(&mut self, condition: bool, start: &str) {
        if condition {
            self.write(start);
        }
    }

    /// `items_view`: a single item gets a trailing comma.
    fn items_view(&mut self, items: &[Expr]) {
        if let [item] = items {
            self.expr(item, TEST);
            self.write(",");
        } else {
            self.interleave(items, TEST);
        }
    }

    /// `interleave(lambda: write(", "), traverse, items)`.
    fn interleave(&mut self, items: &[Expr], precedence: u8) {
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.write(", ");
            }
            self.expr(item, precedence);
        }
    }

    /// `traverse(node)` where `precedence` is what the parent set via
    /// `set_precedence` (`CPython`'s default is `TEST`).
    fn expr(&mut self, expr: &Expr, precedence: u8) {
        match expr {
            Expr::BoolOp(node) => self.bool_op(node, precedence),
            Expr::Named(node) => {
                self.delimited(precedence > NAMED_EXPR, |this| {
                    this.expr(&node.target, ATOM);
                    this.write(" := ");
                    this.expr(&node.value, ATOM);
                });
            }
            Expr::BinOp(node) => self.bin_op(node, precedence),
            Expr::UnaryOp(node) => self.unary_op(node, precedence),
            Expr::Lambda(node) => self.lambda(node, precedence),
            Expr::If(node) => self.if_exp(node, precedence),
            Expr::Dict(node) => self.dict(node),
            Expr::Set(node) => self.set(node),
            Expr::ListComp(node) => self.comprehension("[", &node.elt, &node.generators, "]"),
            Expr::SetComp(node) => self.comprehension("{", &node.elt, &node.generators, "}"),
            Expr::DictComp(node) => self.dict_comp(node),
            Expr::Generator(node) => self.comprehension("(", &node.elt, &node.generators, ")"),
            Expr::Await(node) => {
                self.delimited(precedence > AWAIT, |this| {
                    this.write("await ");
                    this.expr(&node.value, ATOM);
                });
            }
            Expr::Yield(node) => self.yield_exp(node, precedence),
            Expr::YieldFrom(node) => {
                self.delimited(precedence > YIELD, |this| {
                    this.write("yield from ");
                    this.expr(&node.value, ATOM);
                });
            }
            Expr::Compare(node) => self.compare(node, precedence),
            Expr::Call(node) => self.call(node),
            Expr::FString(node) => self.fstring(node),
            Expr::TString(node) => self.tstring(node),
            Expr::StringLiteral(node) => self.string_literal(node),
            Expr::BytesLiteral(node) => self.bytes_literal(node),
            Expr::NumberLiteral(node) => self.number_literal(node),
            Expr::BooleanLiteral(node) => self.write(if node.value { "True" } else { "False" }),
            Expr::NoneLiteral(_) => self.write("None"),
            Expr::EllipsisLiteral(_) => self.write("..."),
            Expr::Attribute(node) => self.attribute(node),
            Expr::Subscript(node) => self.subscript(node),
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
            Expr::Tuple(node) => self.tuple(node, precedence),
            Expr::Slice(node) => self.slice(node),
            // Not Python syntax; only produced in IPython mode.
            Expr::IpyEscapeCommand(node) => self.write(&node.value),
        }
    }

    /// `delimit_if("(", ")", condition)` around whatever `body` writes.
    fn delimited<F>(&mut self, condition: bool, body: F)
    where
        F: FnOnce(&mut Self),
    {
        self.open_if(condition, "(");
        body(self);
        self.open_if(condition, ")");
    }

    /// `visit_BoolOp`.
    fn bool_op(&mut self, node: &ExprBoolOp, precedence: u8) {
        let (operator, mut operator_precedence) = match node.op {
            BoolOp::And => (" and ", BOOL_AND),
            BoolOp::Or => (" or ", BOOL_OR),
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

    /// `visit_BinOp`.
    fn bin_op(&mut self, node: &ExprBinOp, precedence: u8) {
        let (operator, operator_precedence) = binop(node.op);
        let (left, right) = if node.op == Operator::Pow {
            (next(operator_precedence), operator_precedence)
        } else {
            (operator_precedence, next(operator_precedence))
        };
        self.delimited(precedence > operator_precedence, |this| {
            this.expr(&node.left, left);
            this.write(" ");
            this.write(operator);
            this.write(" ");
            this.expr(&node.right, right);
        });
    }

    /// `visit_UnaryOp`.
    fn unary_op(&mut self, node: &ExprUnaryOp, precedence: u8) {
        let (operator, operator_precedence) = match node.op {
            UnaryOp::Invert => ("~", FACTOR),
            UnaryOp::Not => ("not", NOT),
            UnaryOp::UAdd => ("+", FACTOR),
            UnaryOp::USub => ("-", FACTOR),
        };
        self.delimited(precedence > operator_precedence, |this| {
            this.write(operator);
            if operator_precedence != FACTOR {
                this.write(" ");
            }
            this.expr(&node.operand, operator_precedence);
        });
    }

    /// `visit_Lambda`.
    fn lambda(&mut self, node: &ExprLambda, precedence: u8) {
        self.delimited(precedence > TEST, |this| {
            this.write("lambda");
            let mut arguments = Unparser::new(this.source);
            if let Some(parameters) = &node.parameters {
                arguments.arguments(parameters);
            }
            if !arguments.out.is_empty() {
                this.write(" ");
                this.write(&arguments.out);
            }
            this.write(": ");
            this.expr(&node.body, TEST);
        });
    }

    /// `visit_IfExp`.
    fn if_exp(&mut self, node: &ExprIf, precedence: u8) {
        self.delimited(precedence > TEST, |this| {
            this.expr(&node.body, next(TEST));
            this.write(" if ");
            this.expr(&node.test, next(TEST));
            this.write(" else ");
            this.expr(&node.orelse, TEST);
        });
    }

    /// `visit_Dict`.
    fn dict(&mut self, node: &ExprDict) {
        self.write("{");
        for (index, item) in node.items.iter().enumerate() {
            if index > 0 {
                self.write(", ");
            }
            if let Some(key) = &item.key {
                self.expr(key, TEST);
                self.write(": ");
                self.expr(&item.value, TEST);
            } else {
                self.write("**");
                self.expr(&item.value, EXPR);
            }
        }
        self.write("}");
    }

    /// `visit_Set`.
    fn set(&mut self, node: &ExprSet) {
        if node.elts.is_empty() {
            self.write("{*()}");
        } else {
            self.write("{");
            self.interleave(&node.elts, TEST);
            self.write("}");
        }
    }

    /// `visit_ListComp`, `visit_SetComp` and `visit_GeneratorExp`.
    fn comprehension(
        &mut self,
        open: &str,
        element: &Expr,
        generators: &[Comprehension],
        close: &str,
    ) {
        self.write(open);
        self.expr(element, TEST);
        self.comprehensions(generators);
        self.write(close);
    }

    /// `visit_DictComp`.
    fn dict_comp(&mut self, node: &ExprDictComp) {
        self.write("{");
        if let Some(key) = &node.key {
            self.expr(key, TEST);
        }
        self.write(": ");
        self.expr(&node.value, TEST);
        self.comprehensions(&node.generators);
        self.write("}");
    }

    /// `visit_Yield`.
    fn yield_exp(&mut self, node: &ExprYield, precedence: u8) {
        self.delimited(precedence > YIELD, |this| {
            this.write("yield");
            if let Some(value) = &node.value {
                this.write(" ");
                this.expr(value, ATOM);
            }
        });
    }

    /// `visit_Compare`.
    fn compare(&mut self, node: &ExprCompare, precedence: u8) {
        self.delimited(precedence > CMP, |this| {
            let Some((left, comparators)) = node.operands.split_first() else {
                return;
            };
            this.expr(left, next(CMP));
            for (operator, comparator) in node.ops.iter().zip(comparators) {
                this.write(" ");
                this.write(cmpop(*operator));
                this.write(" ");
                this.expr(comparator, next(CMP));
            }
        });
    }

    /// `visit_Call`.
    fn call(&mut self, node: &ExprCall) {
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
            if let Some(arg) = &keyword.arg {
                self.write(arg.as_str());
                self.write("=");
            } else {
                self.write("**");
            }
            self.expr(&keyword.value, TEST);
        }
        self.write(")");
    }

    /// `visit_JoinedStr` for an f-string.
    fn fstring(&mut self, node: &ExprFString) {
        let mut parts = Vec::new();
        for part in &node.value {
            match part {
                FStringPartRef::Literal(literal) => {
                    FPart::push_constant(&mut parts, &literal.value);
                }
                FStringPartRef::FString(fstring) => {
                    FPart::push_elements(&mut parts, &fstring.elements);
                }
            }
        }
        self.joined_str("f", &parts);
    }

    /// A t-string. Python 3.13 cannot parse t-strings, so there is no oracle; they
    /// are rendered with the f-string algorithm and a `t` prefix.
    fn tstring(&mut self, node: &ExprTString) {
        let mut parts = Vec::new();
        for tstring in &node.value {
            FPart::push_elements(&mut parts, &tstring.elements);
        }
        self.joined_str("t", &parts);
    }

    /// `_write_constant` for a `str`.
    fn string_literal(&mut self, node: &ExprStringLiteral) {
        // CPython sets `kind == "u"` only for a lowercase `u` prefix on
        // the first part; ruff does not record the prefix's case.
        let lowercase_u = node.value.iter().next().is_some_and(|part| {
            part.flags.prefix().is_unicode()
                && self.source.as_bytes().get(part.range.start().to_usize()) == Some(&b'u')
        });
        if lowercase_u {
            self.write("u");
        }
        let repr = self.surrogate_aware_value(node).map_or_else(
            || pyrepr::str_repr(node.value.to_str()),
            |codepoints| pyrepr::codepoints_repr(&codepoints),
        );
        self.write(&repr);
    }

    /// `_write_constant` for `bytes`.
    fn bytes_literal(&mut self, node: &ExprBytesLiteral) {
        let bytes: Vec<u8> = node.value.bytes().collect();
        let repr = pyrepr::bytes_repr(&bytes);
        self.write(&repr);
    }

    /// `_write_constant` for a number.
    fn number_literal(&mut self, node: &ExprNumberLiteral) {
        let text = match &node.value {
            Number::Int(int) => pyrepr::int_repr(int),
            Number::Float(value) => pyrepr::constant_float(*value),
            Number::Complex { real, imag } => pyrepr::constant_complex(*real, *imag),
        };
        self.write(&text);
    }

    /// `visit_Attribute`.
    fn attribute(&mut self, node: &ExprAttribute) {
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

    /// `visit_Subscript`.
    fn subscript(&mut self, node: &ExprSubscript) {
        self.expr(&node.value, ATOM);
        self.write("[");
        if let Expr::Tuple(tuple) = &*node.slice
            && !tuple.elts.is_empty()
        {
            self.items_view(&tuple.elts);
        } else {
            self.expr(&node.slice, TEST);
        }
        self.write("]");
    }

    /// `visit_Tuple`.
    fn tuple(&mut self, node: &ExprTuple, precedence: u8) {
        self.delimited(node.elts.is_empty() || precedence > TUPLE, |this| {
            this.items_view(&node.elts);
        });
    }

    /// `visit_Slice`.
    fn slice(&mut self, node: &ExprSlice) {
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

    /// The literal's value as codepoints with lone surrogates restored, if
    /// ruff replaced any with U+FFFD; `None` when the plain value is exact.
    fn surrogate_aware_value(&self, node: &ExprStringLiteral) -> Option<Vec<u32>> {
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
    fn comprehensions(&mut self, generators: &[Comprehension]) {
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
            if !first {
                self.write(", ");
            }
            first = false;
            self.parameter_with_default(parameter);
            if index.strict_add(1) == posonly {
                self.write(", /");
            }
        }
        if parameters.vararg.is_some() || !parameters.kwonlyargs.is_empty() {
            if !first {
                self.write(", ");
            }
            first = false;
            self.write("*");
            if let Some(vararg) = &parameters.vararg {
                self.arg(vararg);
            }
        }
        for parameter in &parameters.kwonlyargs {
            self.write(", ");
            self.parameter_with_default(parameter);
        }
        if let Some(kwarg) = &parameters.kwarg {
            if !first {
                self.write(", ");
            }
            self.write("**");
            self.arg(kwarg);
        }
    }

    /// `visit_arg`, then `=default` if there is one.
    fn parameter_with_default(&mut self, parameter: &ParameterWithDefault) {
        self.arg(&parameter.parameter);
        if let Some(default) = &parameter.default {
            self.write("=");
            self.expr(default, TEST);
        }
    }

    /// `visit_arg`.
    fn arg(&mut self, parameter: &Parameter) {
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
                buffer.fstring_inner(slice::from_ref(value), false);
                (buffer.out, matches!(value, FPart::Constant(_)))
            })
            .collect();
        let (quote_types, new_fstring_parts) = quoted_parts(&fstring_parts)
            .unwrap_or_else(|| (vec!["'''".to_owned()], repr_parts(&fstring_parts)));
        let quote = first_quote(&quote_types).to_owned();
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
                FPart::Constant(text) => self.fstring_constant(text, is_format_spec),
                FPart::Formatted {
                    expr,
                    conversion,
                    format_spec,
                } => self.formatted_value(expr, *conversion, format_spec.as_deref()),
            }
        }
    }

    /// `_write_fstring_inner` for a `Constant`.
    fn fstring_constant(&mut self, text: &str, is_format_spec: bool) {
        let doubled = text.replace('{', "{{").replace('}', "}}");
        let escaped = if is_format_spec {
            doubled
                .replace('\\', "\\\\")
                .replace('\'', "\\'")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
        } else {
            doubled
        };
        self.write(&escaped);
    }

    /// `visit_FormattedValue`.
    fn formatted_value(
        &mut self,
        expr: &Expr,
        conversion: Option<char>,
        format_spec: Option<&[FPart<'_>]>,
    ) {
        self.write("{");
        let mut inner = Unparser::new(self.source);
        inner.expr(expr, next(TEST));
        if inner.out.starts_with('{') {
            self.write(" ");
        }
        self.write(&inner.out);
        if let Some(flag) = conversion {
            self.out.push('!');
            self.out.push(flag);
        }
        if let Some(spec) = format_spec {
            self.write(":");
            self.fstring_inner(spec, true);
        }
        self.write("}");
    }
}

/// The quote types still usable, and the parts to write between them.
type QuotedParts = (Vec<String>, Vec<String>);

/// `visit_JoinedStr`'s first pass: the usable quote types and the escaped parts, or
/// `None` when a constant leaves no quote usable and the repr fallback applies.
fn quoted_parts(fstring_parts: &[(String, bool)]) -> Option<QuotedParts> {
    let mut new_fstring_parts: Vec<String> = Vec::new();
    let mut quote_types: Vec<String> = ALL_QUOTES.iter().copied().map(String::from).collect();
    for (value, is_constant) in fstring_parts {
        if *is_constant {
            let (escaped, new_quote_types) = str_literal_helper(value, &quote_types, true);
            if new_quote_types
                .iter()
                .all(|quote| !quote_types.contains(quote))
            {
                return None;
            }
            quote_types = new_quote_types;
            new_fstring_parts.push(escaped);
        } else {
            if value.contains('\n') {
                quote_types.retain(|quote| MULTI_QUOTES.contains(&quote.as_str()));
            }
            let new_quote_types: Vec<String> = quote_types
                .iter()
                .filter(|quote| !value.contains(quote.as_str()))
                .cloned()
                .collect();
            if !new_quote_types.is_empty() {
                quote_types = new_quote_types;
            }
            new_fstring_parts.push(value.clone());
        }
    }
    Some((quote_types, new_fstring_parts))
}

/// `visit_JoinedStr`'s fallback: every constant written as its `repr` body.
fn repr_parts(fstring_parts: &[(String, bool)]) -> Vec<String> {
    fstring_parts
        .iter()
        .map(|(value, is_constant)| {
            if *is_constant {
                // `repr('"' + value)` always uses single quotes; strip `'"` and `'`.
                let repr = pyrepr::str_repr(&format!("\"{value}"));
                repr.strip_prefix("'\"")
                    .and_then(|body| body.strip_suffix('\''))
                    .unwrap_or(&repr)
                    .to_owned()
            } else {
                value.clone()
            }
        })
        .collect()
}

/// `quote_types[0]`.
#[expect(
    clippy::indexing_slicing,
    reason = "CPython's `quote_types[0]` raises IndexError when no quote is left; this panics the same way"
)]
fn first_quote(quote_types: &[String]) -> &str {
    &quote_types[0]
}

impl<'expr> FPart<'expr> {
    /// Append a string constant, merging with a preceding constant like `CPython`'s
    /// parser does; empty constants are dropped.
    fn push_constant(parts: &mut Vec<Self>, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(Self::Constant(previous)) = parts.last_mut() {
            previous.push_str(text);
        } else {
            parts.push(Self::Constant(text.to_owned()));
        }
    }

    /// The `JoinedStr` values an f-string's (or format spec's) elements become.
    fn push_elements(parts: &mut Vec<Self>, elements: &'expr InterpolatedStringElements) {
        for element in elements {
            match element {
                InterpolatedStringElement::Literal(literal) => {
                    Self::push_constant(parts, &literal.value);
                }
                InterpolatedStringElement::Interpolation(interpolation) => {
                    Self::push_interpolation(parts, interpolation);
                }
            }
        }
    }

    /// The `FormattedValue` (preceded by its debug text, if any) an interpolation
    /// becomes.
    fn push_interpolation(parts: &mut Vec<Self>, interpolation: &'expr InterpolatedElement) {
        let mut conversion = match interpolation.conversion {
            ConversionFlag::None => None,
            ConversionFlag::Str => Some('s'),
            ConversionFlag::Ascii => Some('a'),
            ConversionFlag::Repr => Some('r'),
        };
        if let Some(debug_text) = &interpolation.debug_text {
            // `f"{x=}"` becomes `Constant("x=")` followed by the value,
            // converted with `!r` unless a conversion or spec is given.
            Self::push_constant(parts, debug_text.as_str());
            if conversion.is_none() && interpolation.format_spec.is_none() {
                conversion = Some('r');
            }
        }
        let format_spec = interpolation.format_spec.as_ref().map(|spec| {
            let mut spec_parts = Vec::new();
            Self::push_elements(&mut spec_parts, &spec.elements);
            spec_parts
        });
        parts.push(Self::Formatted {
            expr: &interpolation.expression,
            conversion,
            format_spec,
        });
    }
}

/// `repr`'s opening quote and the text between its quotes.
fn split_repr(repr: &str) -> Option<(char, &str)> {
    let mut body = repr.chars();
    let first = body.next()?;
    let _closing: Option<char> = body.next_back();
    Some((first, body.as_str()))
}

/// `_str_literal_helper`: returns the escaped body and the usable quote types.
fn str_literal_helper(
    string: &str,
    quote_types: &[String],
    escape_special_whitespace: bool,
) -> (String, Vec<String>) {
    let mut escaped = String::with_capacity(string.len());
    for character in string.chars() {
        if !escape_special_whitespace && (character == '\n' || character == '\t') {
            escaped.push(character);
        } else if character == '\\' || !pyrepr::is_printable(character) {
            pyrepr::push_unicode_escape(&mut escaped, character);
        } else {
            escaped.push(character);
        }
    }
    let mut possible: Vec<String> = quote_types.to_vec();
    if escaped.contains('\n') {
        possible.retain(|quote| MULTI_QUOTES.contains(&quote.as_str()));
    }
    possible.retain(|quote| !escaped.contains(quote.as_str()));
    if possible.is_empty() {
        let repr = pyrepr::str_repr(string);
        if let Some((first, body)) = split_repr(&repr) {
            let quote = quote_types
                .iter()
                .find(|quote| quote.contains(first))
                .cloned()
                .unwrap_or_else(|| first.to_string());
            return (body.to_owned(), vec![quote]);
        }
    }
    if let Some(last) = escaped.chars().last() {
        // Stable sort: quotes whose character differs from the last one first.
        possible.sort_by_key(|quote| quote.starts_with(last));
        if possible
            .first()
            .is_some_and(|quote| quote.starts_with(last))
        {
            let _last: Option<char> = escaped.pop();
            escaped.push('\\');
            escaped.push(last);
        }
    }
    (escaped, possible)
}

/// A binary operator's text and precedence.
const fn binop(operator: Operator) -> (&'static str, u8) {
    match operator {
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

/// A comparison operator's text.
const fn cmpop(operator: CmpOp) -> &'static str {
    match operator {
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
