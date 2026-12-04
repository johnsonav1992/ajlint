use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "ajlint.toml";

pub const DEFAULT_TOML: &str = r#"# ajlint config: https://github.com/johnsonav1992/ajlint

[rules]
blank-before-return = true
multiline-collections = true
logical-spacing = true
jsx-props = true
jsx-child = true
multiline-ternary = true
multiline-body-braces = true
long-lines = true

[options]
indent = 2
trailing-comma = true
include-destructuring = true
include = ["."]
ignore = []
"#;

#[derive(Debug, PartialEq, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Rules {
    pub blank_before_return: bool,
    pub multiline_collections: bool,
    pub logical_spacing: bool,
    pub jsx_props: bool,
    pub jsx_child: bool,
    pub multiline_ternary: bool,
    pub multiline_body_braces: bool,
    pub long_lines: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            blank_before_return: true,
            multiline_collections: true,
            logical_spacing: true,
            jsx_props: true,
            jsx_child: true,
            multiline_ternary: true,
            multiline_body_braces: true,
            long_lines: true,
        }
    }
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Options {
    pub indent: usize,
    pub trailing_comma: bool,
    pub include_destructuring: bool,
    pub include: Vec<String>,
    pub ignore: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            indent: 2,
            trailing_comma: true,
            include_destructuring: true,
            include: vec![".".into()],
            ignore: Vec::new(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub rules: Rules,
    pub options: Options,
    #[serde(skip)]
    pub root: Option<PathBuf>,
}

impl Config {
    pub fn discover(start: &Path) -> Result<Config, String> {
        let mut dir = Some(start);

        while let Some(d) = dir {
            let candidate = d.join(FILE_NAME);

            if candidate.is_file() {
                let text = std::fs::read_to_string(&candidate).map_err(|e| e.to_string())?;
                let mut cfg: Config =
                    toml::from_str(&text).map_err(|e| format!("{}: {}", candidate.display(), e))?;

                cfg.root = Some(d.to_path_buf());

                return Ok(cfg);
            }

            dir = d.parent();
        }

        Ok(Config::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_toml_matches_built_in_defaults() {
        let cfg: Config = toml::from_str(DEFAULT_TOML).unwrap();
        let defaults = Config::default();

        assert_eq!(cfg.rules, defaults.rules);
        assert_eq!(cfg.options, defaults.options);
    }
}
