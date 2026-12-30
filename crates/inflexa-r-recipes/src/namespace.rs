//! The imports in the `NAMESPACE` of an R package. The file is R code of a stranger: this module
//! reads its text, and it evaluates nothing.

use std::collections::BTreeSet;
use std::iter::Peekable;
use std::sync::LazyLock;

use inflexa_catalog::r_sources::is_valid_r_name;
use regex::{Matches, Regex};

/// The blocks in blocks, and the brackets in brackets. A file of a stranger must
/// fill neither the stack nor the memory.
const MAX_DEPTH: usize = 50;
/// No package of CRAN and Bioconductor has a name of more than 50 bytes (2026-12-30).
const MAX_NAME_BYTES: usize = 100;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)#[^\r\n]*|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`|[\p{Alphabetic}0-9._]+|<-|\S"#,
    )
    .expect("the pattern is valid")
});

/// The packages that each R imports from, whatever its version and its platform: an import below
/// `if` is not one of them. Empty for a text that this module cannot read.
pub(crate) fn imports(text: &str) -> BTreeSet<&str> {
    let mut reader = Reader {
        tokens: TOKEN.find_iter(text).peekable(),
        imports: BTreeSet::new(),
    };
    match reader.statements(true, 0) {
        Some(None) => reader.imports,
        Some(Some(_)) | None => BTreeSet::new(),
    }
}

struct Reader<'a> {
    tokens: Peekable<Matches<'static, 'a>>,
    imports: BTreeSet<&'a str>,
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
                let count = match directive {
                    "import" => usize::MAX,
                    "importFrom" | "importClassFrom" | "importClassesFrom"
                    | "importMethodsFrom" => 1,
                    "export" | "exportPattern" | "exportClass" | "exportClasses"
                    | "exportClassPattern" | "exportMethods" | "useDynLib" | "S3method" => 0,
                    // R stops at each other directive, but only when it takes the branch.
                    _ if is_certain => return None,
                    _ => 0,
                };
                if is_certain {
                    self.imports.extend(arguments.iter().take(count).flatten());
                }
                Some(())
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
            let token = self.next()?;
            match token {
                // A string that has no end.
                "\"" | "'" | "`" => return None,
                "(" => closers.push(")"),
                "{" => closers.push("}"),
                "[" => closers.push("]"),
                ")" if closers.is_empty() => {
                    arguments.push(name_of(&argument));
                    return Some(arguments);
                }
                ")" | "}" | "]" if closers.pop() != Some(token) => return None,
                "," if closers.is_empty() => {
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
    (name.len() <= MAX_NAME_BYTES && is_valid_r_name(name)).then_some(name)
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
            let packages: BTreeSet<&str> = packages.into_iter().collect();
            assert_eq!(imports(text), packages, "{text}");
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
            assert_eq!(
                imports(text),
                BTreeSet::new(),
                "{}",
                &text[..text.len().min(80)]
            );
        }
    }
}
