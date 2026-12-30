//! The imports and the exports in the `NAMESPACE` of an R package. The file is R code of a stranger:
//! this module reads its text, and it evaluates nothing.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::iter::Peekable;
use std::sync::LazyLock;

use inflexa_catalog::r_sources::is_valid_r_name;
use regex::{Matches, Regex};

/// The blocks in blocks, and the brackets in brackets. A file of a stranger must
/// fill neither the stack nor the memory.
const MAX_DEPTH: usize = 50;
/// Of 828 real files, no name has more than 73 bytes, and no file has more than 547 exports
/// (2026-12-30).
const MAX_NAME_BYTES: usize = 100;
const MAX_NAMES: usize = 10_000;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)#[^\r\n]*|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`|[\p{Alphabetic}0-9._]+|<-|\S"#,
    )
    .expect("the pattern is valid")
});

/// The default is the one of a package that has no file, or a text that is not a `NAMESPACE`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Namespace {
    /// The packages that each R imports from, whatever its version and its platform, with the names
    /// that `importFrom` takes. An import below `if` is not one of them.
    pub(crate) imports: BTreeMap<String, BTreeSet<String>>,
    /// Whether each R that reads the file has the export, thus not below `if`. A class is no name that
    /// `importFrom` can take.
    exports: BTreeMap<String, bool>,
    /// `exports` has each name that it can export.
    is_complete: bool,
}

impl Namespace {
    pub(crate) fn of(text: &[u8]) -> Self {
        let text = String::from_utf8_lossy(text);
        let mut reader = Reader {
            tokens: TOKEN.find_iter(&text).peekable(),
            arguments: 0,
            namespace: Self {
                // Else the text has a name that is not the one of the file.
                is_complete: matches!(text, Cow::Borrowed(_)),
                ..Self::default()
            },
        };
        match reader.statements(true, 0) {
            Some(None) => reader.namespace,
            Some(Some(_)) | None => Self::default(),
        }
    }

    /// `None` for a directive that R does not know.
    fn take(
        &mut self,
        directive: &str,
        arguments: &[Option<&str>],
        is_certain: bool,
    ) -> Option<()> {
        let count = match directive {
            "import" => usize::MAX,
            "importFrom" | "importClassFrom" | "importClassesFrom" | "importMethodsFrom" => 1,
            "export" | "exportMethods" | "exportClass" | "exportClasses" => {
                self.is_complete &= !arguments.contains(&None);
                let is_name = is_certain && ["export", "exportMethods"].contains(&directive);
                for name in arguments.iter().flatten() {
                    *self.exports.entry(name.to_string()).or_default() |= is_name;
                }
                return Some(());
            }
            "exportPattern" | "exportClassPattern" => {
                self.is_complete = false;
                return Some(());
            }
            "useDynLib" | "S3method" => return Some(()),
            // R stops at each other directive, but only when it takes the branch.
            _ if is_certain => return None,
            _ => return Some(()),
        };
        if !is_certain {
            return Some(());
        }
        let packages = arguments.iter().take(count).flatten();
        for package in packages.filter(|name| is_valid_r_name(name)) {
            let names = self.imports.entry(package.to_string()).or_default();
            if directive == "importFrom" {
                names.extend(arguments[1..].iter().flatten().map(ToString::to_string));
            }
        }
        Some(())
    }

    /// Whether it certainly exports each of `names`.
    pub(crate) fn exports_all<'a>(&self, names: impl IntoIterator<Item = &'a String>) -> bool {
        let mut names = names.into_iter();
        names.all(|name| self.exports.get(name) == Some(&true))
    }

    /// Whether it certainly does not export `name`.
    pub(crate) fn lacks(&self, name: &str) -> bool {
        self.is_complete && !self.exports.contains_key(name)
    }
}

struct Reader<'a> {
    tokens: Peekable<Matches<'static, 'a>>,
    /// The ones that it read.
    arguments: usize,
    namespace: Namespace,
}

/// Each method gives `None` for a text that is not a `NAMESPACE`.
impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<&'a str> {
        self.tokens
            .by_ref()
            .map(|token| token.as_str())
            .find(|token| !token.starts_with('#'))
    }

    fn next_is(&mut self, wanted: &str) -> bool {
        while self
            .tokens
            .next_if(|token| token.as_str().starts_with('#'))
            .is_some()
        {}
        self.tokens
            .next_if(|token| token.as_str() == wanted)
            .is_some()
    }

    /// Read to the end of the text (`Some(None)`) or of the block (`Some(Some("}"))`).
    fn statements(&mut self, is_certain: bool, depth: usize) -> Option<Option<&'a str>> {
        if depth > MAX_DEPTH {
            return None;
        }
        loop {
            match self.next() {
                None => return Some(None),
                Some("}") => return Some(Some("}")),
                Some(";") => {}
                Some(token) => self.statement(token, is_certain, depth)?,
            }
        }
    }

    fn statement(&mut self, first: &'a str, is_certain: bool, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        match first {
            "{" => self.statements(is_certain, depth + 1)?.map(|_| ()),
            "if" => {
                self.arguments()?;
                let then = self.next()?;
                self.statement(then, false, depth + 1)?;
                if self.next_is("else") {
                    let otherwise = self.next()?;
                    self.statement(otherwise, false, depth + 1)?;
                }
                Some(())
            }
            directive => {
                // `dll <- useDynLib(dll)`.
                if self.next_is("<-") || self.next_is("=") {
                    let right = self.next()?;
                    return self.statement(right, is_certain, depth + 1);
                }
                let arguments = self.arguments()?;
                self.namespace.take(directive, &arguments, is_certain)
            }
        }
    }

    /// Read `(…)`. An argument that is one name gives this name, and each other one gives `None`, for
    /// example `except = c("a", "b")`.
    fn arguments(&mut self) -> Option<Vec<Option<&'a str>>> {
        if !self.next_is("(") {
            return None;
        }
        let mut arguments = Vec::new();
        let mut argument: Vec<&'a str> = Vec::new();
        let mut closers: Vec<&str> = Vec::new();
        loop {
            // A run keeps the names of each package.
            if self.arguments == MAX_NAMES {
                return None;
            }
            let token = self.next()?;
            match token {
                // A string that has no end.
                "\"" | "'" | "`" => return None,
                "(" => closers.push(")"),
                "{" => closers.push("}"),
                "[" => closers.push("]"),
                // `export()` has no argument.
                ")" if closers.is_empty() && arguments.is_empty() && argument.is_empty() => {
                    return Some(arguments);
                }
                ")" if closers.is_empty() => {
                    self.arguments += 1;
                    arguments.push(name_of(&argument));
                    return Some(arguments);
                }
                ")" | "}" | "]" if closers.pop() != Some(token) => return None,
                "," if closers.is_empty() => {
                    self.arguments += 1;
                    arguments.push(name_of(&argument));
                    argument.clear();
                    continue;
                }
                _ => {}
            }
            // The first bracket is not in `closers`.
            if closers.len() >= MAX_DEPTH {
                return None;
            }
            // Two tokens are sufficient to see that an argument is not one name.
            if argument.len() < 2 {
                argument.push(token);
            }
        }
    }
}

fn name_of<'a>(argument: &[&'a str]) -> Option<&'a str> {
    let [token] = argument else {
        return None;
    };
    let name = token.trim_matches(['"', '\'', '`']);
    (name.len() <= MAX_NAME_BYTES && !name.contains('\\')).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `count` blocks, brackets, and `if`s.
    fn in_one_another(count: usize) -> [String; 3] {
        [
            format!("import(a1)\n{}{}", "{".repeat(count), "}".repeat(count)),
            format!(
                "import(a1)\nexport{}b1{}",
                "(".repeat(count),
                ")".repeat(count)
            ),
            format!(
                "import(a1)\n{}import(c1)",
                "if (x) import(b1) else ".repeat(count)
            ),
        ]
    }

    #[test]
    fn an_import_that_each_r_makes_gives_its_package() {
        for (text, packages) in [
            ("import(a1, \"b1\")\nimport('c1')", vec!["a1", "b1", "c1"]),
            ("importFrom(R.utils,gzip)", vec!["R.utils"]),
            ("importFrom(\"a1\", \"%>%\", 'b1', `c1`)", vec!["a1"]),
            (
                "importClassesFrom(a1, b1); importMethodsFrom(c1, d1)",
                vec!["a1", "c1"],
            ),
            ("import(a1, except = c(b1, c1))", vec!["a1"]),
            ("import(a1, except = \"b1\")", vec!["a1"]),
            ("importFrom(a1,\n  # importFrom(b1, x)\n  x)", vec!["a1"]),
            (
                "export(\"import(b1)\")\nexport(\"a\\\"\")\nimport(a1)",
                vec!["a1"],
            ),
            ("exportPattern(\"^[^\\\\.]\")\nimport(a1)", vec!["a1"]),
            (
                "if (x) stop(\"no\") else import(b1)\nimport(a1)",
                vec!["a1"],
            ),
            (
                "export(a)\nexportPattern(a)\nexportClass(a)\nexportClasses(a)\nexportClassPattern(a)\nexportMethods(a)\nimport(a1)",
                vec!["a1"],
            ),
            (
                "S3method(\"[\", x)\nuseDynLib(x, .registration = TRUE)\nimport(a1)",
                vec!["a1"],
            ),
            ("{ import(a1) }", vec!["a1"]),
            (
                "if (getRversion() >= \"4.0\") import(b1)\nimport(a1)",
                vec!["a1"],
            ),
            (
                "if (x) {\n import(b1)\n} else {\n import(c1)\n}\nimport(a1)",
                vec!["a1"],
            ),
            (
                "if (x) import(b1) else if (y) import(c1) else import(d1)\nimport(a1)",
                vec!["a1"],
            ),
            (
                "if (x) # why\n import(b1) # why\nelse import(c1)\nimport(a1)",
                vec!["a1"],
            ),
            (
                "if (.Platform$OS.type == \"windows\") { if (y) import(b1) }\nimport(a1)",
                vec!["a1"],
            ),
            ("dll <- useDynLib(dll)\nimport(a1)", vec!["a1"]),
            ("importClassFrom(a1, b1)", vec!["a1"]),
            ("import(paste0(\"b\", 1), a1)", vec!["a1"]),
            ("import(x)\nimport(../b1)\nimport(a1)", vec!["a1"]),
            ("# why\rimport(a1) # why\rimport(b1)", vec!["a1", "b1"]),
            (&format!("import(a1, {})", "b".repeat(101)), vec!["a1"]),
            (&in_one_another(MAX_DEPTH)[0], vec!["a1"]),
            (&in_one_another(MAX_DEPTH)[1], vec!["a1"]),
            (&in_one_another(MAX_DEPTH)[2], vec!["a1"]),
            ("", vec![]),
        ] {
            let imports = Namespace::of(text.as_bytes()).imports;
            assert!(imports.keys().eq(packages), "{text}: {imports:?}");
        }
    }

    #[test]
    fn a_text_that_is_no_namespace_gives_no_package() {
        let [blocks, brackets, branches] = in_one_another(MAX_DEPTH + 1);
        for text in [
            "import(a1)\nimport(b1",
            "import(a1)\n}",
            "import(a1)\n{ import(b1)",
            "import(a1)\nimport b1",
            "import(a1)\nimport(b1])",
            "import(a1)\nx <- 1",
            "import(a1)\nif (x)",
            "import(a1)\nexport(\"b1)",
            "import(a1)\nx <-",
            "import(a1)\nbogus()",
            "import(a1)\nlibrary(b1)",
            "import(a1)\nx <- c(b1)",
            "import(a1)\nexport(c(b1])",
            "import(a1)\nexport(c(b1, {c1)})",
            "<html><body>import(a1)</body></html>",
            &blocks,
            &brackets,
            &branches,
            &"{".repeat(1 << 20),
        ] {
            let start = &text[..text.len().min(80)];
            assert_eq!(
                Namespace::of(text.as_bytes()),
                Namespace::default(),
                "{start}"
            );
        }
    }

    #[test]
    fn a_name_is_absent_only_when_no_export_can_have_it() {
        let exports = |count: usize| {
            let names: Vec<String> = (0..count).map(|of| format!("b{of}")).collect();
            format!("export({})", names.join(", "))
        };
        for (text, is_absent) in [
            (exports(MAX_NAMES).as_str(), true),
            (&exports(MAX_NAMES + 1), false),
            (&format!("export({})", "b".repeat(101)), false),
            ("export(b)", true),
            ("export()\nexport(b)", true),
            ("export(b, \"a.b\")\nS3method(a, b)\nimportFrom(b, a)", true),
            ("# export(a)\nuseDynLib(a)", true),
            ("export(a)", false),
            ("export(b, \"a\")", false),
            ("export(`a`)", false),
            ("if (x) export(a)", false),
            ("if (x) export(b) else { export(a) }", false),
            ("exportMethods(a)", false),
            ("exportClasses(a)", false),
            ("exportClass(a)", false),
            ("exportPattern(\"^b\")", false),
            ("if (x) exportPattern(\"^b\")", false),
            ("exportClassPattern(\"^b\")", false),
            ("export(paste0(\"\", \"a\"))", false),
            ("export(a = b)", false),
            ("export(b, )", false),
            ("export(\"\\x61\")", false),
            ("export(b", false),
        ] {
            assert_eq!(
                Namespace::of(text.as_bytes()).lacks("a"),
                is_absent,
                "{}",
                &text[..text.len().min(80)]
            );
        }
        assert!(!Namespace::of(b"export(\xe0)").lacks("a"));
    }

    #[test]
    fn a_name_is_there_only_when_each_r_exports_it() {
        for (text, is_there) in [
            ("export(a)", true),
            ("exportMethods(\"a\")", true),
            ("if (x) export(a)\nexport(a)\nif (y) export(a)", true),
            ("export(a)\nexportClasses(a)\nexportPattern(\"b\")", true),
            ("if (x) export(a)", false),
            ("exportClasses(a)", false),
            ("exportClass(a)", false),
            ("exportPattern(\"a\")", false),
            ("import(a)", false),
        ] {
            let namespace = Namespace::of(text.as_bytes());
            assert_eq!(
                namespace.exports_all([&"a".to_string()]),
                is_there,
                "{text}"
            );
        }
    }

    #[test]
    fn a_run_keeps_the_names_of_no_large_file() {
        for (start, count) in [
            ("importFrom(a1", MAX_NAMES - 1),
            ("import(a1", MAX_NAMES - 1),
        ] {
            for (count, is_kept) in [(count, true), (count + 1, false)] {
                let names: String = (0..count).map(|of| format!(", b{of}")).collect();
                let namespace = Namespace::of(format!("{start}{names})").as_bytes());
                assert_eq!(
                    namespace.imports.contains_key("a1"),
                    is_kept,
                    "{start}, {count}"
                );
            }
        }
    }

    #[test]
    fn an_import_has_the_names_that_it_takes() {
        let text = "importFrom(rvest, \"%>%\", html, new = old)\nimportFrom(rvest, `b`)\nimport(x1)\nimportClassesFrom(y1, C)\nif (x) importFrom(rvest, gone)";
        let imports = Namespace::of(text.as_bytes()).imports;
        let names = |package: &str| imports[package].iter().map(String::as_str);
        assert!(names("rvest").eq(["%>%", "b", "html"]), "{imports:?}");
        assert_eq!(names("x1").count() + names("y1").count(), 0, "{imports:?}");
    }
}
