//! OWNER: agent B. Port of `noprim_core.annotations`.
//!
//! Reads the type names out of an annotation. Works on ruff's AST, which for every node
//! kind matched here (`Name`, `Attribute`, `Subscript`, `Call`, `BinOp`, `Tuple`, `List`
//! and a `str` constant) has the same shape as CPython's.
use std::collections::BTreeSet;

use ruff_python_ast::Expr;

use crate::model::{AnnotationText, SymbolName, TypeNames};

pub fn head_name(expression: &Expr) -> SymbolName {
    match expression {
        Expr::Name(name) => SymbolName(name.id.to_string()),
        Expr::Attribute(attribute) => SymbolName(attribute.attr.id.to_string()),
        Expr::Subscript(subscript) => head_name(&subscript.value),
        Expr::Call(call) => head_name(&call.func),
        // Unresolvable expressions get "", which no deny-list entry can match.
        _ => SymbolName(String::new()),
    }
}

/// `ast.parse(text, mode="eval").body`, or `None` where CPython 3.13 raises
/// `SyntaxError`.
///
/// ruff's expression parser is more lenient than CPython's eval mode in a few places
/// that can name a type, so those are rejected here first.
fn parse(text: &str) -> Option<Expr> {
    if text.contains('\0') || text.starts_with('\u{feff}') || starts_indented(text) {
        return None;
    }
    ruff_python_parser::parse_expression(text)
        .ok()
        .map(|parsed| parsed.into_expr())
}

/// CPython's tokenizer emits an INDENT for an indented first logical line even in eval
/// mode, which the eval grammar rejects ("unexpected indent"). Blank and comment-only
/// lines before it are skipped; a form feed resets the column, a tab advances it to the
/// next multiple of eight.
fn starts_indented(text: &str) -> bool {
    let normalised = text.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalised.split('\n') {
        let mut column = 0usize;
        let mut blank = true;
        for character in line.chars() {
            match character {
                ' ' => column += 1,
                '\t' => column = (column / 8 + 1) * 8,
                '\x0c' => column = 0,
                '#' => break,
                _ => {
                    blank = false;
                    break;
                }
            }
        }
        if !blank {
            return column > 0;
        }
    }
    false
}

fn union_of_names<'a>(expressions: impl IntoIterator<Item = &'a Expr>) -> TypeNames {
    TypeNames(
        expressions
            .into_iter()
            .flat_map(|expression| names_in(expression).0)
            .collect(),
    )
}

pub fn names_in(annotation: &Expr) -> TypeNames {
    match annotation {
        Expr::Name(name) => TypeNames(BTreeSet::from([name.id.to_string()])),
        Expr::Attribute(attribute) => TypeNames(BTreeSet::from([attribute.attr.id.to_string()])),
        Expr::Subscript(subscript) => {
            // Literal's arguments are values, not types.
            if head_name(&subscript.value).0 == "Literal" {
                TypeNames::default()
            } else {
                names_in(&subscript.slice)
            }
        }
        Expr::BinOp(binop) => union_of_names([&*binop.left, &*binop.right]),
        Expr::Tuple(tuple) => union_of_names(&tuple.elts),
        Expr::List(list) => union_of_names(&list.elts),
        Expr::StringLiteral(string) => {
            names_in_text(&AnnotationText(string.value.to_str().to_string()))
        }
        _ => TypeNames::default(),
    }
}

pub fn names_in_text(text: &AnnotationText) -> TypeNames {
    match parse(&text.0) {
        None => TypeNames::default(),
        Some(parsed) => names_in(&parsed),
    }
}

pub fn text_is_exactly(text: &AnnotationText, name: &SymbolName) -> bool {
    match parse(&text.0) {
        None => false,
        Some(parsed) => is_exactly(&parsed, name),
    }
}

pub fn is_exactly(annotation: &Expr, name: &SymbolName) -> bool {
    match annotation {
        Expr::Name(found) => found.id.as_str() == name.0,
        Expr::Attribute(found) => found.attr.id.as_str() == name.0,
        Expr::StringLiteral(string) => match parse(string.value.to_str()) {
            None => false,
            Some(parsed) => is_exactly(&parsed, name),
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expression(text: &str) -> Expr {
        parse(text).expect("test expression parses")
    }

    fn names(text: &str) -> Vec<String> {
        names_in_text(&AnnotationText(text.to_string()))
            .0
            .into_iter()
            .collect()
    }

    fn sorted(expected: &[&str]) -> Vec<String> {
        let set: BTreeSet<String> = expected.iter().map(|s| s.to_string()).collect();
        set.into_iter().collect()
    }

    #[test]
    fn names_in_plain_annotations() {
        for (annotation, expected) in [
            ("str", &["str"][..]),
            ("Name", &["Name"]),
            ("datetime.datetime", &["datetime"]),
            ("dt.datetime", &["datetime"]),
            ("T", &["T"]),
            ("42", &[]),
        ] {
            assert_eq!(names(annotation), sorted(expected), "{annotation}");
        }
    }

    #[test]
    fn bare_container_is_a_name_but_a_subscripted_one_is_only_its_arguments() {
        for (annotation, expected) in [
            ("list", &["list"][..]),
            ("list[str]", &["str"]),
            ("list[Name]", &["Name"]),
            ("dict[str, UserId]", &["str", "UserId"]),
            ("Callable[[Event], str]", &["Event", "str"]),
            ("Annotated[str, Field(gt=0)]", &["str"]),
            ("MyGeneric[str]", &["str"]),
            ("list[list[dict[Name, str]]]", &["Name", "str"]),
        ] {
            assert_eq!(names(annotation), sorted(expected), "{annotation}");
        }
    }

    #[test]
    fn names_in_unions() {
        for (annotation, expected) in [
            ("str | None", &["str"][..]),
            ("None | str", &["str"]),
            ("Name | str", &["Name", "str"]),
            ("list[Name] | str", &["Name", "str"]),
            ("Name | None", &["Name"]),
            ("Name | Other", &["Name", "Other"]),
        ] {
            assert_eq!(names(annotation), sorted(expected), "{annotation}");
        }
    }

    #[test]
    fn literal_arguments_are_values_not_types() {
        for (annotation, expected) in [
            ("Literal['a', 'b']", &[][..]),
            ("typing.Literal[1, 2]", &[]),
            ("dict[Name, Literal['a']]", &["Name"]),
        ] {
            assert_eq!(names(annotation), sorted(expected), "{annotation}");
        }
    }

    #[test]
    fn names_in_string_annotations() {
        for (annotation, expected) in [
            ("\"str\"", &["str"][..]),
            ("list[\"str\"]", &["str"]),
            ("\"list[str]\"", &["str"]),
            ("\"str | None\"", &["str"]),
            ("\"Name\"", &["Name"]),
        ] {
            assert_eq!(names(annotation), sorted(expected), "{annotation}");
        }
    }

    #[test]
    fn unparseable_annotations_name_nothing() {
        for annotation in ["not python!!", "", "list[", "\"list[\""] {
            assert_eq!(names(annotation), Vec::<String>::new(), "{annotation}");
        }
    }

    /// Where ruff's expression parser accepts what CPython's eval mode rejects.
    #[test]
    fn text_cpython_rejects_names_nothing() {
        for annotation in [
            " str",
            "\tstr",
            "  \n str",
            "\n  str",
            "str\0",
            "\u{feff}str",
            "'  str'",
        ] {
            assert_eq!(names(annotation), Vec::<String>::new(), "{annotation:?}");
        }
        for annotation in [
            "str\n",
            "\nstr",
            "(str\n)",
            "str # c",
            "\x0cstr",
            "  # c\nstr",
            " \x0cstr",
        ] {
            assert_eq!(names(annotation), sorted(&["str"]), "{annotation:?}");
        }
    }

    #[test]
    fn is_exactly_bool() {
        let bool_ = SymbolName("bool".into());
        for (annotation, expected) in [
            ("bool", true),
            ("builtins.bool", true),
            ("\"bool\"", true),
            ("bool | None", false),
            ("list[bool]", false),
            ("Literal[True]", false),
            ("Name", false),
            ("\"not python!!\"", false),
        ] {
            assert_eq!(
                is_exactly(&expression(annotation), &bool_),
                expected,
                "{annotation}"
            );
        }
    }

    #[test]
    fn is_exactly_any_name() {
        for (annotation, name, expected) in [
            ("Name", "Name", true),
            ("uuid.UUID", "UUID", true),
            ("Name", "bool", false),
        ] {
            assert_eq!(
                is_exactly(&expression(annotation), &SymbolName(name.into())),
                expected,
                "{annotation}"
            );
        }
    }

    #[test]
    fn head_names() {
        for (text, expected) in [
            ("Path", "Path"),
            ("pathlib.Path", "Path"),
            ("dict[str, int]", "dict"),
            ("pytest.fixture()", "fixture"),
            ("[Name]", ""),
        ] {
            assert_eq!(head_name(&expression(text)).0, expected, "{text}");
        }
    }

    #[test]
    fn text_is_exactly_reparses() {
        let bool_ = SymbolName("bool".into());
        assert!(text_is_exactly(&AnnotationText("bool".into()), &bool_));
        assert!(text_is_exactly(&AnnotationText("'bool'".into()), &bool_));
        assert!(!text_is_exactly(
            &AnnotationText("bool | None".into()),
            &bool_
        ));
        assert!(!text_is_exactly(&AnnotationText("list[".into()), &bool_));
    }
}
