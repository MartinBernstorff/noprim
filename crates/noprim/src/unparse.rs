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

#[must_use]
pub fn unparse(expr: &Expr, source: &str) -> String {
    let mut unparser = Unparser::new(source);
    unparser.expr(expr, TEST);
    unparser.out
}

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

fn next(precedence: u8) -> u8 {
    precedence.saturating_add(1).min(ATOM)
}

const MULTI_QUOTES: [&str; 2] = ["\"\"\"", "'''"];
const ALL_QUOTES: [&str; 4] = ["'", "\"", "\"\"\"", "'''"];

enum FPart<'expr> {
    Constant(String),
    Formatted {
        expr: &'expr Expr,
        conversion: Option<char>,
        format_spec: Option<Vec<Self>>,
    },
}

struct Unparser<'src> {
    out: String,
    source: &'src str,
}

impl<'src> Unparser<'src> {
    const fn new(source: &'src str) -> Self {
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

    fn items_view(&mut self, items: &[Expr]) {
        if let [item] = items {
            self.expr(item, TEST);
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
            Expr::IpyEscapeCommand(node) => self.write(&node.value),
        }
    }

    fn delimited<F>(&mut self, condition: bool, body: F)
    where
        F: FnOnce(&mut Self),
    {
        self.open_if(condition, "(");
        body(self);
        self.open_if(condition, ")");
    }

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
            operator_precedence = next(operator_precedence);
            self.expr(value, operator_precedence);
        }
        self.open_if(parens, ")");
    }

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

    fn if_exp(&mut self, node: &ExprIf, precedence: u8) {
        self.delimited(precedence > TEST, |this| {
            this.expr(&node.body, next(TEST));
            this.write(" if ");
            this.expr(&node.test, next(TEST));
            this.write(" else ");
            this.expr(&node.orelse, TEST);
        });
    }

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

    fn set(&mut self, node: &ExprSet) {
        if node.elts.is_empty() {
            self.write("{*()}");
        } else {
            self.write("{");
            self.interleave(&node.elts, TEST);
            self.write("}");
        }
    }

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

    fn yield_exp(&mut self, node: &ExprYield, precedence: u8) {
        self.delimited(precedence > YIELD, |this| {
            this.write("yield");
            if let Some(value) = &node.value {
                this.write(" ");
                this.expr(value, ATOM);
            }
        });
    }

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

    fn tstring(&mut self, node: &ExprTString) {
        let mut parts = Vec::new();
        for tstring in &node.value {
            FPart::push_elements(&mut parts, &tstring.elements);
        }
        self.joined_str("t", &parts);
    }

    fn string_literal(&mut self, node: &ExprStringLiteral) {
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

    fn bytes_literal(&mut self, node: &ExprBytesLiteral) {
        let bytes: Vec<u8> = node.value.bytes().collect();
        let repr = pyrepr::bytes_repr(&bytes);
        self.write(&repr);
    }

    fn number_literal(&mut self, node: &ExprNumberLiteral) {
        let text = match &node.value {
            Number::Int(int) => pyrepr::int_repr(int),
            Number::Float(value) => pyrepr::constant_float(*value),
            Number::Complex { real, imag } => pyrepr::constant_complex(*real, *imag),
        };
        self.write(&text);
    }

    fn attribute(&mut self, node: &ExprAttribute) {
        self.expr(&node.value, ATOM);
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

    fn tuple(&mut self, node: &ExprTuple, precedence: u8) {
        self.delimited(node.elts.is_empty() || precedence > TUPLE, |this| {
            this.items_view(&node.elts);
        });
    }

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

    fn parameter_with_default(&mut self, parameter: &ParameterWithDefault) {
        self.arg(&parameter.parameter);
        if let Some(default) = &parameter.default {
            self.write("=");
            self.expr(default, TEST);
        }
    }

    fn arg(&mut self, parameter: &Parameter) {
        self.write(parameter.name.as_str());
        if let Some(annotation) = &parameter.annotation {
            self.write(": ");
            self.expr(annotation, TEST);
        }
    }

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

type QuotedParts = (Vec<String>, Vec<String>);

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

fn repr_parts(fstring_parts: &[(String, bool)]) -> Vec<String> {
    fstring_parts
        .iter()
        .map(|(value, is_constant)| {
            if *is_constant {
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

#[expect(
    clippy::indexing_slicing,
    reason = "CPython's `quote_types[0]` raises IndexError when no quote is left; this panics the same way"
)]
fn first_quote(quote_types: &[String]) -> &str {
    &quote_types[0]
}

impl<'expr> FPart<'expr> {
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

    fn push_interpolation(parts: &mut Vec<Self>, interpolation: &'expr InterpolatedElement) {
        let mut conversion = match interpolation.conversion {
            ConversionFlag::None => None,
            ConversionFlag::Str => Some('s'),
            ConversionFlag::Ascii => Some('a'),
            ConversionFlag::Repr => Some('r'),
        };
        if let Some(debug_text) = &interpolation.debug_text {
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

fn split_repr(repr: &str) -> Option<(char, &str)> {
    let mut body = repr.chars();
    let first = body.next()?;
    let _closing: Option<char> = body.next_back();
    Some((first, body.as_str()))
}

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
