//! The names that a package imports and that the newest version of a dependency does not export.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::sanitize_single_line;
use crate::solve::nullable;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LostNames {
    /// The conda name of the package that imports them.
    pub package: String,
    /// The conda name of the dependency.
    pub dependency: String,
    /// The newest version of the dependency.
    pub newest: String,
    /// The version that the install takes in its place. `null` when it takes the newest one, because no
    /// other version is permitted and has the names.
    #[schemars(required, schema_with = "nullable::<String>")]
    pub older: Option<String>,
    /// At most five, and the count of the others.
    pub names: String,
}

impl fmt::Display for LostNames {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut text = format!(
            "`{}` imports {}, which `{}` {} does not export",
            self.package, self.names, self.dependency, self.newest
        );
        if let Some(older) = &self.older {
            text.push_str(&format!(", thus the install takes {older}"));
        }
        f.write_str(&sanitize_single_line(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_has_one_line() {
        let lost = LostNames {
            package: "r-demo".to_string(),
            dependency: "r-dep".to_string(),
            newest: "1.1.0".to_string(),
            older: Some("1.0.5".to_string()),
            names: "%>%\n".to_string(),
        };
        assert_eq!(
            lost.to_string(),
            "`r-demo` imports %>%\\n, which `r-dep` 1.1.0 does not export, thus the install takes 1.0.5"
        );
    }
}
