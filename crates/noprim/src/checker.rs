//! OWNER: agent B. Port of `noprim_core.checker`.
//!
//! Walks module and class bodies (never into `if`/`try`/`with` blocks, exactly as the
//! Python does) collecting annotation sites, then asks every enabled rule, in registry
//! order, whether it fires at each site.
use core::iter;
use std::collections::BTreeSet;

use ruff_python_ast::{Decorator, Expr, Stmt, StmtClassDef, StmtFunctionDef};
use ruff_text_size::Ranged as _;

use crate::annotations::{head_name, names_in};
use crate::model::{
    AnnotationText, CheckConfig, ClassChain, Filename, Owner, Qualname, Site, SuppressionOutcome,
    Surface, SymbolName, Violation,
};
use crate::parse::{SyntaxFailure, module as parse_module};
use crate::rules::{RULES, Rule};
use crate::suppression::{
    IgnoredFile, IgnoredLines, Lines, OwnedQualnames, Suppressions, patterns_match, tokens_in,
};
use crate::unparse::unparse;

/// Where the walk currently is. The class chain is here rather than derived from the
/// qualname because only the walk can tell a class segment from a function's.
#[derive(Clone)]
struct Enclosing {
    qualname: Qualname,
    classes: ClassChain,
    in_pytest_module: bool,
}

impl Enclosing {
    fn named(&self, name: &str) -> Qualname {
        self.qualname.child(&Qualname(name.to_owned()))
    }

    fn in_function(&self, name: &str) -> Self {
        Self {
            qualname: self.named(name),
            ..self.clone()
        }
    }

    fn in_class(&self, name: &str) -> Self {
        Self {
            qualname: self.named(name),
            classes: self.classes.child(&Qualname(name.to_owned())),
            ..self.clone()
        }
    }
}

/// The walk's state. It owns a copy of the source and of `extend-root-models` so it
/// needs no lifetime.
struct Walk {
    source: String,
    root_models: Vec<String>,
    lines: Lines,
    sites: Vec<Site>,
}

fn mentions<'expr>(expressions: impl IntoIterator<Item = &'expr Expr>, symbol: &str) -> bool {
    expressions
        .into_iter()
        .any(|expression| head_name(expression).0 == symbol)
}

fn decorated_with(function: &StmtFunctionDef, symbol: &str) -> bool {
    mentions(
        function
            .decorator_list
            .iter()
            .map(|decorator: &Decorator| &decorator.expression),
        symbol,
    )
}

fn is_dunder(function: &StmtFunctionDef) -> bool {
    let name = function.name.id.as_str();
    name.starts_with("__") && name.ends_with("__")
}

fn has_exempt_signature(function: &StmtFunctionDef, overloaded: &BTreeSet<String>) -> bool {
    let is_overload_implementation =
        overloaded.contains(function.name.id.as_str()) && !decorated_with(function, "overload");
    is_dunder(function) || is_overload_implementation || decorated_with(function, "override")
}

fn pytest_owns_parameters(function: &StmtFunctionDef) -> bool {
    function.name.id.as_str().starts_with("test_") || decorated_with(function, "fixture")
}

fn attribute_name(decorator: &Expr) -> SymbolName {
    if let Expr::Attribute(attribute) = decorator {
        SymbolName(attribute.attr.id.to_string())
    } else if let Expr::Call(call) = decorator {
        attribute_name(&call.func)
    } else {
        SymbolName(String::new())
    }
}

// Matched on the attribute the app object is asked for, so it holds however that object
// is named — and a bare `@command`, which typer never spells, stays checked.
fn typer_owns_parameters(function: &StmtFunctionDef) -> bool {
    function
        .decorator_list
        .iter()
        .map(|decorator| attribute_name(&decorator.expression))
        .any(|name| name.0 == "command" || name.0 == "callback")
}

/// `re.sub(r"^.*[/\\]", "", filename).removesuffix(".py")`, then a test_ prefix or a
/// _test suffix. The regex drops everything through the last separator of the first
/// line, since `.` stops at a newline.
fn is_pytest_module(filename: &Filename) -> bool {
    let name = filename.0.as_str();
    let first_line = name.split('\n').next().unwrap_or_default();
    let base = first_line
        .rfind(['/', '\\'])
        .and_then(|separator| name.get(separator.strict_add(1)..))
        .unwrap_or(name);
    let stem = base.strip_suffix(".py").unwrap_or(base);
    stem.starts_with("test_") || stem.ends_with("_test")
}

fn subclasses_root_model(class_def: &StmtClassDef, extended: &[String]) -> bool {
    let bases: Vec<&Expr> = class_def
        .arguments
        .as_ref()
        .map_or_else(Vec::new, |arguments| arguments.args.iter().collect());
    iter::once("RootModel")
        .chain(extended.iter().map(String::as_str))
        .any(|name| mentions(bases.iter().copied(), name))
}

fn parameter_owner(function: &StmtFunctionDef, in_pytest_module: bool) -> Owner {
    if in_pytest_module && pytest_owns_parameters(function) {
        return Owner::Pytest;
    }
    if typer_owns_parameters(function) {
        return Owner::Typer;
    }
    Owner::Author
}

/// Python's `arguments` order: positional-only, positional, keyword-only, then `*args`
/// and `**kwargs` (ruff stores `*args` before the keyword-only ones).
fn parameters(function: &StmtFunctionDef) -> Vec<&ruff_python_ast::Parameter> {
    let arguments = &function.parameters;
    arguments
        .posonlyargs
        .iter()
        .chain(arguments.args.iter())
        .chain(arguments.kwonlyargs.iter())
        .map(|with_default| &with_default.parameter)
        .chain(arguments.vararg.as_deref())
        .chain(arguments.kwarg.as_deref())
        .filter(|parameter| !matches!(parameter.name.id.as_str(), "self" | "cls"))
        .collect()
}

fn overloaded_names(body: &[Stmt]) -> BTreeSet<String> {
    body.iter()
        .filter_map(Stmt::as_function_def_stmt)
        .filter(|function| decorated_with(function, "overload"))
        .map(|function| function.name.id.to_string())
        .collect()
}

impl Walk {
    /// A site the author owns; a parameter's owner is set by the caller.
    fn site(
        &self,
        annotation: &Expr,
        surface: Surface,
        qualname: Qualname,
        scope: &Enclosing,
    ) -> Site {
        let (line, column) = self.lines.locate(annotation.range().start().to_usize());
        Site {
            line,
            column: column.strict_add(1),
            surface,
            qualname,
            annotation: AnnotationText(unparse(annotation, &self.source)),
            names: names_in(annotation),
            owner: Owner::Author,
            enclosing_classes: scope.classes.clone(),
        }
    }

    fn parameter_sites(&mut self, function: &StmtFunctionDef, scope: &Enclosing) {
        let owner = parameter_owner(function, scope.in_pytest_module);
        for parameter in parameters(function) {
            if let Some(annotation) = parameter.annotation.as_deref() {
                let mut site = self.site(
                    annotation,
                    Surface::Parameter,
                    scope.named(parameter.name.id.as_str()),
                    scope,
                );
                site.owner = owner;
                self.sites.push(site);
            }
        }
    }

    fn function_sites(
        &mut self,
        function: &StmtFunctionDef,
        scope: &Enclosing,
        overloaded: &BTreeSet<String>,
    ) {
        let inside = scope.in_function(function.name.id.as_str());
        if has_exempt_signature(function, overloaded) {
            return self.sites_in(&function.body, &inside);
        }
        self.parameter_sites(function, &inside);
        if let Some(returns) = function.returns.as_deref() {
            let site = self.site(returns, Surface::Return, inside.qualname.clone(), &inside);
            self.sites.push(site);
        }
        self.sites_in(&function.body, &inside);
    }

    fn class_sites(&mut self, class_def: &StmtClassDef, scope: &Enclosing) {
        if subclasses_root_model(class_def, &self.root_models) {
            return;
        }
        let inside = scope.in_class(class_def.name.id.as_str());
        for node in &class_def.body {
            if let Stmt::AnnAssign(assignment) = node {
                let target = unparse(&assignment.target, &self.source);
                let site = self.site(
                    &assignment.annotation,
                    Surface::Attribute,
                    inside.named(&target),
                    &inside,
                );
                self.sites.push(site);
            }
        }
        self.sites_in(&class_def.body, &inside);
    }

    fn sites_in(&mut self, body: &[Stmt], scope: &Enclosing) {
        let overloaded = overloaded_names(body);
        for node in body {
            if let Stmt::FunctionDef(function) = node {
                self.function_sites(function, scope, &overloaded);
            }
            if let Stmt::ClassDef(class_def) = node {
                self.class_sites(class_def, scope);
            }
        }
    }
}

/// Every annotation site in the module, in walk order. Exposed for the oracle diff.
pub fn sites(
    module: &ruff_python_ast::ModModule,
    source: &str,
    filename: &Filename,
    config: &CheckConfig,
) -> Vec<Site> {
    let mut walk = Walk {
        source: source.to_owned(),
        root_models: config.extend_root_models.clone(),
        lines: Lines::new(source),
        sites: Vec::new(),
    };
    walk.sites_in(
        &module.body,
        &Enclosing {
            qualname: Qualname::default(),
            classes: ClassChain::default(),
            in_pytest_module: is_pytest_module(filename),
        },
    );
    walk.sites
}

fn violations_at<'site>(
    site: &'site Site,
    filename: &'site Filename,
    rules: &'site [&'static Rule],
    config: &'site CheckConfig,
) -> impl Iterator<Item = Violation> + 'site {
    rules
        .iter()
        .filter(|rule| rule.applies(site, config))
        .map(|rule| Violation {
            filename: filename.clone(),
            code: rule.code(),
            line: site.line,
            column: site.column,
            surface: site.surface,
            qualname: site.qualname.clone(),
            annotation: site.annotation.clone(),
            owner: site.owner,
        })
}

fn owned(sites: &[Site], owns: impl Fn(&Site) -> bool) -> OwnedQualnames {
    OwnedQualnames(
        sites
            .iter()
            .filter(|site| owns(site))
            .map(|site| site.qualname.clone())
            .collect(),
    )
}

fn suppressions(source: &str, sites: &[Site], config: &CheckConfig) -> Suppressions {
    let tokens = tokens_in(source);
    Suppressions {
        file: IgnoredFile::parse(&tokens),
        lines: IgnoredLines::parse(&tokens),
        parameter_names: config.ignored_parameter_names.clone(),
        attribute_names: config.ignored_attribute_names.clone(),
        inner_class_owned: owned(sites, |site| {
            !config.ignored_inner_classes.is_empty()
                && site
                    .enclosing_classes
                    .inner()
                    .0
                    .iter()
                    .any(|name| patterns_match(&config.ignored_inner_classes, name))
        }),
        pytest_owned: owned(sites, |site| site.owner == Owner::Pytest),
        // Only bool: click decides flag-ness from the annotation being literally bool,
        // while a str option can still become an enum or a typer.Option(parser=...).
        typer_owned: owned(sites, |site| {
            config.exempt_typer_args && site.owner == Owner::Typer && site.names.are_only("bool")
        }),
    }
}

/// The rules the selection enables, in registry order.
fn enabled(config: &CheckConfig) -> Vec<&'static Rule> {
    RULES
        .iter()
        .filter(|rule| config.selection.contains(&rule.code()))
        .collect()
}

/// Port of `check_source`. Parses with `crate::parse::module`.
///
/// # Errors
///
/// The syntax error `ast.parse` raises when the source does not parse.
pub fn check_source(
    source: &str,
    filename: &Filename,
    config: &CheckConfig,
) -> Result<SuppressionOutcome, SyntaxFailure> {
    let module = parse_module(source)?;
    let rules = enabled(config);
    let sites = sites(&module, source, filename, config);
    let violations: Vec<Violation> = sites
        .iter()
        .flat_map(|site| violations_at(site, filename, &rules, config))
        .collect();
    Ok(suppressions(source, &sites, config).apply(violations))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{NamePatterns, Preset, Selector, SuppressionReason};
    use crate::rules::{core_selection, preset_selection, selection};

    fn config() -> CheckConfig {
        CheckConfig::new(core_selection())
    }

    fn exempting_typer() -> CheckConfig {
        CheckConfig {
            exempt_typer_args: true,
            ..config()
        }
    }

    fn selecting(codes: &[&str]) -> CheckConfig {
        let selectors: Vec<Selector> = codes
            .iter()
            .map(|code| Selector(code.to_string()))
            .collect();
        CheckConfig::new(selection(Preset::Core, Some(&selectors), &[], &[]).unwrap())
    }

    fn patterns(names: &[&str]) -> NamePatterns {
        NamePatterns::new(names.iter().map(ToString::to_string).collect())
    }

    fn outcome(source: &str, filename: &str, config: &CheckConfig) -> SuppressionOutcome {
        check_source(source, &Filename(filename.to_owned()), config).expect("parses")
    }

    fn reported(source: &str, filename: &str, config: &CheckConfig) -> Vec<Violation> {
        outcome(source, filename, config).reported
    }

    fn check(source: &str) -> Vec<Violation> {
        reported(source, "a.py", &config())
    }

    fn check_with(source: &str, config: &CheckConfig) -> Vec<Violation> {
        reported(source, "a.py", config)
    }

    fn qualnames(violations: &[Violation]) -> Vec<&str> {
        violations
            .iter()
            .map(|found| found.qualname.0.as_str())
            .collect()
    }

    fn codes(violations: &[Violation]) -> Vec<&str> {
        violations
            .iter()
            .map(|found| found.code.0.as_str())
            .collect()
    }

    fn with_surface(violations: &[Violation]) -> Vec<(&str, Surface)> {
        violations
            .iter()
            .map(|found| (found.qualname.0.as_str(), found.surface))
            .collect()
    }

    #[test]
    fn flags_primitive_parameter() {
        let violations = check("def greet(name: str) -> None: ...\n");
        assert_eq!(qualnames(&violations), ["greet.name"]);
        assert_eq!(violations[0].annotation.0, "str");
        assert_eq!(violations[0].surface, Surface::Parameter);
    }

    #[test]
    fn stamps_each_violation_with_the_rule_that_fired() {
        let violations = check("class Thing:\n    def m(self, y: int) -> str:\n        ...\n");
        assert_eq!(codes(&violations), ["NOPRIM001", "NOPRIM002"]);
    }

    #[test]
    fn an_attribute_carries_the_attribute_rule() {
        assert_eq!(
            codes(&check("class Thing:\n    count: int\n")),
            ["NOPRIM003"]
        );
    }

    #[test]
    fn a_deselected_rule_stops_reporting() {
        let violations = check_with("def f(x: int) -> str: ...\n", &selecting(&["NOPRIM001"]));
        assert_eq!(qualnames(&violations), ["f.x"]);
    }

    #[test]
    fn two_rules_can_fire_on_one_annotation() {
        let violations = check_with(
            "def f(x: dict[str, Any]) -> None: ...\n",
            &selecting(&["NOPRIM"]),
        );
        assert_eq!(codes(&violations), ["NOPRIM001", "NOPRIM004"]);
    }

    #[test]
    fn locates_violations_at_the_annotation() {
        let violations = check("def greet(name: str) -> int: ...\n");
        let located: Vec<(u32, u32)> = violations
            .iter()
            .map(|found| (found.line, found.column))
            .collect();
        assert_eq!(located, [(1, 17), (1, 25)]);
    }

    #[test]
    fn columns_are_utf8_byte_offsets() {
        let locate = |source: &str| {
            check(source)
                .iter()
                .map(|found| (found.line, found.column))
                .collect::<Vec<(u32, u32)>>()
        };
        assert_eq!(
            locate("def f(\u{e9}: str, \u{fc}: int) -> None: ...\n"),
            [(1, 11), (1, 20)]
        );
        assert_eq!(
            locate("x = 1\r\ndef f(\r\n    a: str) -> None: ...\r\n"),
            [(3, 8)]
        );
    }

    #[test]
    fn ignores_non_primitive_parameter() {
        assert!(check("def greet(name: Name) -> None: ...\n").is_empty());
    }

    #[test]
    fn flags_keyword_only_and_async() {
        assert_eq!(
            qualnames(&check("async def f(*, count: int) -> None: ...\n")),
            ["f.count"]
        );
    }

    #[test]
    fn walks_parameters_in_python_order() {
        let violations =
            check("def f(a: int, /, b: int, *args: int, c: int, **kwargs: int) -> None: ...\n");
        assert_eq!(
            qualnames(&violations),
            ["f.a", "f.b", "f.c", "f.args", "f.kwargs"]
        );
    }

    #[test]
    fn flags_primitive_return() {
        let violations = check("def f(x: Name) -> str: ...\n");
        let found: Vec<(&str, Surface, &str)> = violations
            .iter()
            .map(|found| {
                (
                    found.qualname.0.as_str(),
                    found.surface,
                    found.annotation.0.as_str(),
                )
            })
            .collect();
        assert_eq!(found, [("f", Surface::Return, "str")]);
    }

    #[test]
    fn predicates_are_outside_every_preset() {
        for preset in [Preset::Core, Preset::All] {
            let config = CheckConfig::new(preset_selection(preset));
            assert!(check_with("def is_ready(x: Name) -> bool: ...\n", &config).is_empty());
        }
    }

    #[test]
    fn selecting_the_predicate_rule_reports_bool_returns() {
        let violations = check_with(
            "def is_ready(x: Name) -> bool: ...\n",
            &selecting(&["NOPRIM007"]),
        );
        assert_eq!(with_surface(&violations), [("is_ready", Surface::Return)]);
    }

    #[test]
    fn qualifies_method_surfaces_with_their_class() {
        let violations = check("class Thing:\n    def m(self, y: int) -> str: ...\n");
        assert_eq!(
            with_surface(&violations),
            [
                ("Thing.m.y", Surface::Parameter),
                ("Thing.m", Surface::Return)
            ]
        );
    }

    #[test]
    fn flags_primitive_class_attribute() {
        for (base, annotation) in [
            ("", "int"),
            ("", "ClassVar[int]"),
            ("TypedDict", "int"),
            ("NamedTuple", "int"),
            ("Protocol", "int"),
        ] {
            let violations = check(&format!("class Thing({base}):\n    count: {annotation}\n"));
            let found: Vec<(&str, Surface, &str)> = violations
                .iter()
                .map(|found| {
                    (
                        found.qualname.0.as_str(),
                        found.surface,
                        found.annotation.0.as_str(),
                    )
                })
                .collect();
            assert_eq!(found, [("Thing.count", Surface::Attribute, annotation)]);
        }
    }

    #[test]
    fn attributes_come_before_the_methods_of_their_class() {
        let violations =
            check("class Thing:\n    def m(self, y: int) -> None: ...\n    count: int\n");
        assert_eq!(qualnames(&violations), ["Thing.count", "Thing.m.y"]);
    }

    #[test]
    fn ignores_annotations_outside_class_bodies() {
        for source in [
            "count: int = 1\n",
            "def f() -> None:\n    count: int = 1\n",
            "class Thing:\n    def f(self) -> None:\n        count: int = 1\n",
        ] {
            assert!(check(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn does_not_descend_into_compound_statements() {
        for source in [
            "if TYPE_CHECKING:\n    def f(x: int) -> None: ...\n",
            "class Thing:\n    if True:\n        count: int\n",
            "try:\n    def f(x: int) -> None: ...\nexcept E:\n    pass\n",
        ] {
            assert!(check(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn passes_clean_annotations() {
        for source in [
            "def f(x: Name) -> None: ...\n",
            "def f(x: Name): ...\n",
            "def f(x) -> None: ...\n",
        ] {
            assert!(check(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn reports_the_whole_annotation_not_the_primitive_inside_it() {
        let violations = check("def f(x: list[list[dict[Name, str]]]) -> None: ...\n");
        let found: Vec<(&str, &str)> = violations
            .iter()
            .map(|found| (found.qualname.0.as_str(), found.annotation.0.as_str()))
            .collect();
        assert_eq!(found, [("f.x", "list[list[dict[Name, str]]]")]);
    }

    #[test]
    fn exempts_self_and_cls() {
        for source in [
            "class Thing:\n    def m(self: \"Thing\") -> None: ...\n",
            "class Thing:\n    @classmethod\n    def m(cls: \"type[Thing]\") -> None: ...\n",
        ] {
            assert!(check(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn exempts_dunder_methods() {
        for source in [
            "class Thing:\n    def __init__(self, x: int) -> None: ...\n",
            "class Thing:\n    def __eq__(self, other: object) -> bool: ...\n",
        ] {
            assert!(check(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn walks_the_body_of_an_exempt_function() {
        let violations =
            check("def __init__(x: int) -> None:\n    def inner(y: int) -> None: ...\n");
        assert_eq!(qualnames(&violations), ["__init__.inner.y"]);
    }

    #[test]
    fn exempts_root_model_bodies() {
        for source in [
            "class Id(RootModel[str]):\n    def get(self, key: int) -> str: ...\n",
            "class Id(RootModel):\n    root: str\n",
        ] {
            assert!(check(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn exempts_bodies_of_extended_root_models() {
        let config = CheckConfig {
            extend_root_models: vec!["FrozenRootModel".into()],
            ..config()
        };
        for source in [
            "class Id(FrozenRootModel[str]):\n    def get(self, key: int) -> str: ...\n",
            "class Id(base.FrozenRootModel):\n    root: str\n",
            "class Id(RootModel[str]):\n    root: str\n",
        ] {
            assert!(check_with(source, &config).is_empty(), "{source}");
        }
    }

    #[test]
    fn reports_bodies_of_root_model_names_not_extended() {
        assert_eq!(
            qualnames(&check("class Id(FrozenRootModel[str]):\n    root: str\n")),
            ["Id.root"]
        );
    }

    #[test]
    fn exempts_new_type_calls() {
        for source in [
            "UserId = NewType(\"UserId\", str)\n",
            "class Thing:\n    UserId = NewType(\"UserId\", str)\n",
        ] {
            assert!(check(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn exempts_overriding_methods() {
        for source in [
            "class Thing:\n    @override\n    def save(self, force: bool) -> str: ...\n",
            "class Thing:\n    @typing.override\n    def save(self, force: bool) -> str: ...\n",
            "class Thing:\n    @typing_extensions.override\n    def save(self, force: bool) -> str: ...\n",
            "class Thing:\n    @cache\n    @override\n    def save(self, force: bool) -> str: ...\n",
        ] {
            assert!(check(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn checks_methods_without_the_override_decorator() {
        for source in [
            "class Thing:\n    def save(self, force: bool) -> str: ...\n",
            "class Thing:\n    @override_settings(DEBUG=True)\n    def save(self, force: bool) -> str: ...\n",
        ] {
            let violations = check(source);
            let annotations: Vec<&str> = violations
                .iter()
                .map(|found| found.annotation.0.as_str())
                .collect();
            assert_eq!(annotations, ["bool", "str"], "{source}");
        }
    }

    #[test]
    fn exempts_overload_implementation() {
        let source = "@overload\ndef f(x: Name) -> Name: ...\ndef f(x: object) -> object: ...\n";
        assert!(check(source).is_empty());
    }

    #[test]
    fn reports_overload_stubs_only() {
        let violations = check(
            "@overload\ndef f(x: int) -> str: ...\n\
             @overload\ndef f(x: Name) -> Name: ...\n\
             def f(x: object) -> object: ...\n",
        );
        let found: Vec<(u32, &str)> = violations
            .iter()
            .map(|found| (found.line, found.annotation.0.as_str()))
            .collect();
        assert_eq!(found, [(2, "int"), (2, "str")]);
    }

    #[test]
    fn exempts_parameters_of_test_functions() {
        for filename in [
            "test_thing.py",
            "thing_test.py",
            "pkg/test_thing.py",
            "pkg\\thing_test.py",
        ] {
            let violations = reported(
                "def test_walks(tmp_path: Path, expected: list[str]) -> None: ...\n",
                filename,
                &config(),
            );
            assert!(violations.is_empty(), "{filename}");
        }
    }

    #[test]
    fn exempts_parameters_of_fixtures() {
        for decorator in [
            "@pytest.fixture",
            "@fixture",
            "@pytest.fixture(scope='session')",
        ] {
            let violations = reported(
                &format!("{decorator}\ndef repo(tmp_path: Path) -> Repo: ...\n"),
                "test_thing.py",
                &config(),
            );
            assert!(violations.is_empty(), "{decorator}");
        }
    }

    #[test]
    fn exemption_covers_only_test_function_parameters() {
        for (filename, source) in [
            ("thing.py", "def test_walks(tmp_path: Path) -> None: ...\n"),
            (
                "thing.py",
                "@pytest.fixture\ndef repo(tmp_path: Path) -> Repo: ...\n",
            ),
            ("test_thing.py", "def _helper(source: str) -> None: ...\n"),
            ("test_thing.py", "def test_walks(x: Name) -> str: ...\n"),
            (
                "test_thing.py",
                "@pytest.fixture\ndef repo() -> Path: ...\n",
            ),
            (
                "contest_thing.py",
                "def test_walks(tmp_path: Path) -> None: ...\n",
            ),
            (
                "test_dir/thing.py",
                "def test_walks(tmp_path: Path) -> None: ...\n",
            ),
        ] {
            assert_eq!(
                reported(source, filename, &config()).len(),
                1,
                "{filename} {source}"
            );
        }
    }

    /// Checked against Python's `re.sub(r"^.*[/\\]", "", ...)`.
    #[test]
    fn pytest_module_names() {
        for (filename, expected) in [
            ("test_a.py", true),
            ("a_test.py", true),
            ("a_test", true),
            ("dir/test_a.py", true),
            ("dir\\a_test.py", true),
            ("test_dir/a.py", false),
            ("a_test.py.py", false),
            ("dir\nx/test_a.py", false),
            ("test_x\ndir/a.py", true),
        ] {
            assert_eq!(
                is_pytest_module(&Filename(filename.into())),
                expected,
                "{filename:?}"
            );
        }
    }

    #[test]
    fn private_functions_still_report() {
        assert_eq!(qualnames(&check("def _f(x: int) -> None: ...\n")), ["_f.x"]);
    }

    #[test]
    fn ignores_configured_symbol_names() {
        let config = CheckConfig {
            ignored_parameter_names: patterns(&["kwargs"]),
            ..config()
        };
        let violations = check_with("def f(x: str, **kwargs: str) -> None: ...\n", &config);
        assert_eq!(qualnames(&violations), ["f.x"]);
    }

    #[test]
    fn ignored_names_leave_return_types_alone() {
        let config = CheckConfig {
            ignored_parameter_names: patterns(&["size", "f"]),
            ignored_attribute_names: patterns(&["size", "f"]),
            ..config()
        };
        let violations = check_with(
            "class Thing:\n    size: int\n\ndef f(y: Name) -> str: ...\n",
            &config,
        );
        assert_eq!(with_surface(&violations), [("f", Surface::Return)]);
    }

    #[test]
    fn an_ignored_name_covers_every_rule_on_that_surface() {
        let config = CheckConfig {
            ignored_parameter_names: patterns(&["x"]),
            ..CheckConfig::new(selection(Preset::All, None, &[], &[]).unwrap())
        };
        let violations = check_with("def f(x: Any, y: Any) -> None: ...\n", &config);
        let found: Vec<(&str, &str)> = violations
            .iter()
            .map(|found| (found.qualname.0.as_str(), found.code.0.as_str()))
            .collect();
        assert_eq!(found, [("f.y", "NOPRIM004")]);
    }

    #[test]
    fn a_parameter_and_an_attribute_of_one_name_are_ignored_apart() {
        let config = CheckConfig {
            ignored_parameter_names: patterns(&["value"]),
            ..config()
        };
        let violations = check_with(
            "class Thing:\n    value: int\n\ndef f(value: str) -> None: ...\n",
            &config,
        );
        assert_eq!(
            with_surface(&violations),
            [("Thing.value", Surface::Attribute)]
        );
    }

    const FILTER: &str =
        "class Filter:\n    name: str\n\n    class Meta:\n        fields: list[str] = []\n";

    fn ignoring_meta() -> CheckConfig {
        CheckConfig {
            ignored_inner_classes: patterns(&["Meta"]),
            ..config()
        }
    }

    #[test]
    fn ignores_the_body_of_a_configured_inner_class() {
        assert_eq!(
            qualnames(&check_with(FILTER, &ignoring_meta())),
            ["Filter.name"]
        );
    }

    #[test]
    fn an_inner_class_pattern_takes_a_glob() {
        let config = CheckConfig {
            ignored_inner_classes: patterns(&["*Meta"]),
            ..config()
        };
        let violations = check_with(
            "class F:\n    class FilterMeta:\n        fields: list[str] = []\n",
            &config,
        );
        assert!(violations.is_empty());
    }

    #[test]
    fn an_ignored_inner_class_is_suppressed_rather_than_never_found() {
        let outcome = outcome(FILTER, "a.py", &ignoring_meta());
        let found: Vec<(&str, &str)> = outcome
            .suppressed
            .iter()
            .map(|suppressed| {
                (
                    suppressed.violation.qualname.0.as_str(),
                    suppressed.reason.as_str(),
                )
            })
            .collect();
        assert_eq!(found, [("Filter.Meta.fields", "inner-class")]);
    }

    #[test]
    fn only_a_nested_class_of_that_name_is_ignored() {
        for (source, expected) in [
            (
                "class Meta:\n    fields: list[str] = []\n",
                &["Meta.fields"][..],
            ),
            (
                "class F:\n    class Meta:\n        fields: list[str] = []\n",
                &[],
            ),
            (
                "class F:\n    class Inner:\n        class Meta:\n            f: list[str] = []\n",
                &[],
            ),
            (
                "class F:\n    class Other:\n        fields: list[str] = []\n",
                &["F.Other.fields"],
            ),
            (
                "class F:\n    class Meta:\n        def m(self, x: int) -> None: ...\n",
                &[],
            ),
            (
                "def build() -> None:\n    class Meta:\n        fields: list[str] = []\n",
                &["build.Meta.fields"],
            ),
        ] {
            assert_eq!(
                qualnames(&check_with(source, &ignoring_meta())),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn ignore_comment_suppresses_only_its_own_line() {
        for (source, expected) in [
            ("def f(x: str) -> None: ...  # noprim: ignore\n", &[][..]),
            ("def f(x: Name) -> str:  # noprim: ignore\n    ...\n", &[]),
            ("class Thing:\n    count: int  # noprim: ignore\n", &[]),
            (
                "def f(  # noprim: ignore\n    x: str,\n) -> None: ...\n",
                &["f.x"],
            ),
            (
                "def f(  # noprim: ignore\n    x: str,  # noprim: ignore\n) -> str: ...\n",
                &["f"],
            ),
            (
                "def f(x: str) -> None: ...  # type: ignore  # noprim: ignore\n",
                &[],
            ),
            (
                "def f(x: str) -> str: ...  # noprim: ignore[NOPRIM002]\n",
                &["f.x"],
            ),
            (
                "def f(x: str) -> str: ...  # noprim: ignore[NOPRIM001, NOPRIM002]\n",
                &[],
            ),
            (
                "def f(x: str) -> str: ...  # noprim: ignore[NOPRIM003]\n",
                &["f.x", "f"],
            ),
            (
                "def f(x: str) -> None: ...  # noprim: ignore  # legacy\n",
                &["f.x"],
            ),
            ("def f(x: str) -> None: ...  # noqa\n", &["f.x"]),
        ] {
            assert_eq!(qualnames(&check(source)), expected, "{source}");
        }
    }

    #[test]
    fn a_suppressed_violation_says_why_it_was_not_reported() {
        for (source, reasons) in [
            (
                "def f(x: str) -> None: ...  # noprim: ignore\n",
                &["comment"][..],
            ),
            ("def f(x: str) -> None: ...\n", &[]),
            (
                "# noprim: ignore-file\ndef f(x: str) -> None: ...  # noprim: ignore\n",
                &["file-comment"],
            ),
        ] {
            let found: Vec<&str> = outcome(source, "a.py", &config())
                .suppressed
                .iter()
                .map(|suppressed| suppressed.reason.as_str())
                .collect();
            assert_eq!(found, reasons, "{source}");
        }
    }

    #[test]
    fn pytest_parameters_are_suppressed_rather_than_never_found() {
        let outcome = outcome(
            "def test_walks(tmp_path: Path) -> None: ...\n",
            "test_thing.py",
            &config(),
        );
        let found: Vec<(&str, SuppressionReason)> = outcome
            .suppressed
            .iter()
            .map(|suppressed| (suppressed.violation.qualname.0.as_str(), suppressed.reason))
            .collect();
        assert_eq!(found, [("test_walks.tmp_path", SuppressionReason::Pytest)]);
    }

    /// Sources under the typer exemption, with the qualnames still reported.
    const TYPER_CASES: &[(&str, &[&str])] = &[
        (
            "@app.command()\ndef ship(force: bool = False) -> None: ...\n",
            &[],
        ),
        (
            "@app.command()\ndef ship(force: Annotated[bool, typer.Option()] = False) -> None: ...\n",
            &[],
        ),
        (
            "@app.command()\ndef ship(force: bool | None = None) -> None: ...\n",
            &[],
        ),
        (
            "@app.callback()\ndef cli(verbose: bool = False) -> None: ...\n",
            &[],
        ),
        (
            "@cli.command('ship')\ndef ship(force: bool = False) -> None: ...\n",
            &[],
        ),
        (
            "@app.command()\ndef ship(name: str) -> None: ...\n",
            &["ship.name"],
        ),
        (
            "@app.command()\ndef ship(name: Annotated[str, typer.Option()]) -> None: ...\n",
            &["ship.name"],
        ),
        (
            "@app.command()\ndef ship(root: Path) -> None: ...\n",
            &["ship.root"],
        ),
        (
            "@app.command()\ndef ship(flags: list[bool]) -> None: ...\n",
            &[],
        ),
        (
            "@command_runner.run()\ndef ship(force: bool = False) -> None: ...\n",
            &["ship.force"],
        ),
        (
            "@command\ndef ship(force: bool = False) -> None: ...\n",
            &["ship.force"],
        ),
        ("@app.command()\ndef ship() -> str: ...\n", &["ship"]),
        (
            "@app.command()\ndef ship(force: bool = False) -> None:\n    def inner(raw: bool) -> None: ...\n",
            &["ship.inner.raw"],
        ),
        (
            "def _helper(force: bool = False) -> None: ...\n",
            &["_helper.force"],
        ),
    ];

    #[test]
    fn the_typer_exemption_covers_only_a_command_s_bool_parameters() {
        for &(source, expected) in TYPER_CASES {
            assert_eq!(
                qualnames(&check_with(source, &exempting_typer())),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn a_typer_bool_reports_when_the_exemption_is_off() {
        let violations = check("@app.command()\ndef ship(force: bool = False) -> None: ...\n");
        assert_eq!(qualnames(&violations), ["ship.force"]);
    }

    #[test]
    fn typer_parameters_are_suppressed_rather_than_never_found() {
        let outcome = outcome(
            "@app.command()\ndef ship(force: bool = False) -> None: ...\n",
            "a.py",
            &exempting_typer(),
        );
        let found: Vec<(&str, &str)> = outcome
            .suppressed
            .iter()
            .map(|suppressed| {
                (
                    suppressed.violation.qualname.0.as_str(),
                    suppressed.reason.as_str(),
                )
            })
            .collect();
        assert_eq!(found, [("ship.force", "typer")]);
    }

    #[test]
    fn a_syntax_error_is_propagated() {
        let failure = check_source("def f(:\n", &Filename("a.py".into()), &config()).unwrap_err();
        assert_eq!(failure.line, 1);
    }
}

/// Diffs the Rust port against `tests/oracle/expected.json`, which
/// `tests/oracle/dump_checker.py` writes from the Python implementation. Regenerate it
/// with `uv run python crates/noprim/tests/oracle/dump_checker.py > .../expected.json`.
#[cfg(test)]
mod oracle_tests {
    use super::*;
    use crate::annotations::{names_in_text, text_is_exactly};
    use crate::model::{NamePatterns, Preset, Selector, SuppressedViolation};
    use crate::rules::{message, selection};
    use crate::suppression::{Comment, Scope};
    use serde_json::{Map, Value, json};
    use std::fs::read_to_string;
    use std::path::{Path, PathBuf};

    fn oracle_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle")
    }

    fn config() -> CheckConfig {
        let every = [Selector("NOPRIM".into())];
        CheckConfig {
            extend_root_models: vec!["FrozenRootModel".into()],
            exempt_typer_args: true,
            ignored_inner_classes: NamePatterns::new(vec!["Meta".into()]),
            ..CheckConfig::new(selection(Preset::Core, Some(&every), &[], &[]).unwrap())
        }
    }

    fn violation(violation: &Violation) -> Map<String, Value> {
        let value = json!({
            "code": violation.code.0,
            "line": violation.line,
            "column": violation.column,
            "surface": violation.surface.as_str(),
            "qualname": violation.qualname.0,
            "annotation": violation.annotation.0,
            "owner": violation.owner.as_str(),
            "message": message(violation),
        });
        value.as_object().unwrap().clone()
    }

    fn suppressed(item: &SuppressedViolation) -> Value {
        let mut map = violation(&item.violation);
        let _replaced = map.insert("reason".into(), json!(item.reason.as_str()));
        Value::Object(map)
    }

    fn site(site: &Site) -> Value {
        json!({
            "line": site.line,
            "column": site.column,
            "surface": site.surface.as_str(),
            "qualname": site.qualname.0,
            "annotation": site.annotation.0,
            "names": site.names.0.iter().collect::<Vec<_>>(),
            "owner": site.owner.as_str(),
            "enclosing_classes": site.enclosing_classes.0.iter().map(|qualname| &qualname.0).collect::<Vec<_>>(),
        })
    }

    fn dump_file(path: &Path) -> Value {
        let source = read_to_string(path).unwrap();
        let filename = Filename(path.file_name().unwrap().to_string_lossy().into_owned());
        let config = config();
        let module = match parse_module(&source) {
            Ok(module) => module,
            Err(failure) => return json!({"error": [failure.line, failure.column, failure.msg]}),
        };
        let found = sites(&module, &source, &filename, &config);
        let outcome = check_source(&source, &filename, &config).unwrap();
        let tokens = tokens_in(&source);
        json!({
            "error": null,
            "sites": found.iter().map(site).collect::<Vec<_>>(),
            "reported": outcome.reported.iter().map(|reported| Value::Object(violation(reported))).collect::<Vec<_>>(),
            "suppressed": outcome.suppressed.iter().map(suppressed).collect::<Vec<_>>(),
            "comments": tokens.comments.iter().map(|(line, comment)| json!([line, comment.0])).collect::<Vec<_>>(),
            "first_code_line": tokens.first_code_line,
        })
    }

    fn codes(comment: &str, scope: Scope) -> Value {
        Comment(comment.into())
            .ignored_codes(scope)
            .and_then(|codes| codes.0)
            .map_or(Value::Null, |set| {
                json!(set.into_iter().map(|code| code.0).collect::<Vec<_>>())
            })
    }

    fn shown(value: Option<&Value>) -> String {
        value.map(Value::to_string).unwrap_or_default()
    }

    /// Element by element where both sides are arrays, whole values otherwise.
    fn key_mismatches(name: &str, key: &str, got: &Value, want: &Value) -> Vec<String> {
        let (Some(Value::Array(got_items)), Some(Value::Array(want_items))) =
            (got.get(key), want.get(key))
        else {
            return if got.get(key) == want.get(key) {
                Vec::new()
            } else {
                vec![format!(
                    "{name} {key}:\n  rust:   {}\n  python: {}",
                    shown(got.get(key)),
                    shown(want.get(key))
                )]
            };
        };
        (0..got_items.len().max(want_items.len()))
            .filter(|index| got_items.get(*index) != want_items.get(*index))
            .map(|index| {
                format!(
                    "{name} {key}[{index}]:\n  rust:   {}\n  python: {}",
                    shown(got_items.get(index)),
                    shown(want_items.get(index))
                )
            })
            .collect()
    }

    fn rule_mismatches(expected: &Value) -> Vec<String> {
        let rules: Vec<Value> = RULES
            .iter()
            .map(|rule| {
                json!({"code": rule.code, "name": rule.name, "example": rule.example,
                       "in_preset": rule.in_preset.map(Preset::as_str)})
            })
            .collect();
        if json!(rules) == expected["rules"] {
            Vec::new()
        } else {
            vec!["rules".to_owned()]
        }
    }

    fn file_mismatches(expected: &Value) -> Vec<String> {
        let mut mismatches = Vec::new();
        for (name, want) in expected["files"].as_object().unwrap() {
            let got = dump_file(&oracle_dir().join("corpus").join(name));
            for key in [
                "error",
                "sites",
                "reported",
                "suppressed",
                "comments",
                "first_code_line",
            ] {
                mismatches.extend(key_mismatches(name, key, &got, want));
            }
        }
        mismatches
    }

    fn grammar_mismatches(expected: &Value) -> Vec<String> {
        let mut mismatches = Vec::new();
        for probe in expected["grammar"].as_array().unwrap() {
            let comment = probe["comment"].as_str().unwrap();
            let got = json!({
                "comment": comment,
                "line": codes(comment, Scope::Line),
                "line_matches": Comment(comment.into()).ignored_codes(Scope::Line).is_some(),
                "file": codes(comment, Scope::File),
                "file_matches": Comment(comment.into()).ignored_codes(Scope::File).is_some(),
            });
            if &got != probe {
                mismatches.push(format!("grammar {got} != {probe}"));
            }
        }
        mismatches
    }

    fn annotation_mismatches(expected: &Value) -> Vec<String> {
        let mut mismatches = Vec::new();
        for probe in expected["names_in_text"].as_array().unwrap() {
            let text = AnnotationText(probe["text"].as_str().unwrap().into());
            let got = json!({
                "text": text.0,
                "names": names_in_text(&text).0.into_iter().collect::<Vec<_>>(),
                "is_bool": text_is_exactly(&text, &SymbolName("bool".into())),
            });
            if &got != probe {
                mismatches.push(format!("names_in_text {got} != {probe}"));
            }
        }
        for probe in expected["pytest_module"].as_array().unwrap() {
            let filename = probe["filename"].as_str().unwrap();
            let got = json!({"filename": filename,
                             "is_pytest": is_pytest_module(&Filename(filename.into()))});
            if &got != probe {
                mismatches.push(format!("pytest_module {got} != {probe}"));
            }
        }
        mismatches
    }

    #[test]
    fn matches_python_oracle() {
        let expected: Value =
            serde_json::from_str(&read_to_string(oracle_dir().join("expected.json")).unwrap())
                .unwrap();
        let mismatches: Vec<String> = [
            rule_mismatches(&expected),
            file_mismatches(&expected),
            grammar_mismatches(&expected),
            annotation_mismatches(&expected),
        ]
        .concat();
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }
}
