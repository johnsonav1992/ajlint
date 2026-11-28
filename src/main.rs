mod config;
mod lint;

use clap::{Parser, Subcommand};
use config::Config;
use ignore::{WalkBuilder, overrides::OverrideBuilder};
use oxc_span::SourceType;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ajlint",
    version,
    about = "A small, opinionated linter/fixer for JS/TS conventions"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Report violations without changing files
    Check { paths: Vec<PathBuf> },
    /// Apply auto-fixes, then report anything left
    Fix { paths: Vec<PathBuf> },
    /// Write a default ajlint.toml in the current directory
    Init,
}

const EXTENSIONS: &[&str] = &["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts"];

fn main() -> ExitCode {
    let cli = Cli::parse();
    let cwd = std::env::current_dir().expect("cwd");

    let (paths, write) = match cli.command {
        Command::Init => return init(&cwd),
        Command::Check { paths } => (paths, false),
        Command::Fix { paths } => (paths, true),
    };

    let cfg = match Config::discover(&cwd) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ajlint: {e}");

            return ExitCode::from(2);
        }
    };

    let root = cfg.root.clone().unwrap_or_else(|| cwd.clone());
    let paths = if paths.is_empty() {
        cfg.options.include.iter().map(|p| root.join(p)).collect()
    } else {
        paths
    };
    let files = collect_files(&paths, &cfg.options.ignore, &root);
    let mut tally = Tally::default();

    for file in &files {
        process_file(file, &cwd, &cfg, write, &mut tally);
    }

    summarize(&tally, write, files.len())
}

#[derive(Default)]
struct Tally {
    remaining: usize,
    fixed_files: usize,
    errors: usize,
}

fn process_file(file: &Path, cwd: &Path, cfg: &Config, write: bool, tally: &mut Tally) {
    let Ok(source) = std::fs::read_to_string(file) else {
        return;
    };

    let Ok(source_type) = SourceType::from_path(file) else {
        return;
    };

    let display = file.strip_prefix(cwd).unwrap_or(file).display().to_string();

    let result = if write {
        let (output, result) = lint::fix(&source, source_type, cfg);

        if output != source {
            if let Err(e) = std::fs::write(file, &output) {
                eprintln!("{display}: could not write: {e}");
                tally.errors += 1;

                return;
            }

            tally.fixed_files += 1;
        }

        report(&display, &output, &result)
    } else {
        report(&display, &source, &lint::lint(&source, source_type, cfg))
    };

    match result {
        Ok(n) => tally.remaining += n,
        Err(()) => tally.errors += 1,
    }
}

fn summarize(tally: &Tally, write: bool, checked: usize) -> ExitCode {
    if write && tally.fixed_files > 0 {
        println!("ajlint: fixed {} file(s)", tally.fixed_files);
    }

    if tally.remaining > 0 {
        println!(
            "ajlint: {} problem(s) in {checked} file(s) checked",
            tally.remaining
        );
    }

    if tally.remaining > 0 || tally.errors > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn report(display: &str, source: &str, result: &lint::LintResult) -> Result<usize, ()> {
    if let Some(err) = &result.parse_error {
        eprintln!("{display}: parse error, skipped: {err}");

        return Err(());
    }

    let index = lint::LineIndex::new(source);
    let mut diags: Vec<_> = result.diagnostics.iter().collect();

    diags.sort_by_key(|d| d.offset);

    for d in &diags {
        let (line, col) = index.line_col(d.offset);
        let tag = if d.fix.is_some() { " (fixable)" } else { "" };

        println!("{display}:{line}:{col}  {}  {}{tag}", d.rule, d.message);
    }

    Ok(diags.len())
}

fn collect_files(paths: &[PathBuf], ignore: &[String], root: &Path) -> Vec<PathBuf> {
    let mut overrides = OverrideBuilder::new(root);

    for pattern in [
        "!**/node_modules/**",
        "!**/dist/**",
        "!**/build/**",
        "!**/*.min.js",
    ] {
        overrides.add(pattern).ok();
    }

    for pattern in ignore {
        overrides.add(&format!("!{pattern}")).ok();
    }

    let overrides = overrides.build().expect("ignore patterns");
    let mut files = Vec::new();

    for path in paths {
        if path.is_file() {
            files.push(path.canonicalize().unwrap_or(path.clone()));
            continue;
        }

        let walker = WalkBuilder::new(path)
            .overrides(overrides.clone())
            .require_git(false)
            .build();

        for entry in walker.flatten() {
            let p = entry.path();
            let matches = p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| EXTENSIONS.contains(&e));

            if matches && entry.file_type().is_some_and(|t| t.is_file()) {
                files.push(p.canonicalize().unwrap_or(p.to_path_buf()));
            }
        }
    }

    files.sort();
    files.dedup();

    files
}

fn init(cwd: &Path) -> ExitCode {
    let path = cwd.join(config::FILE_NAME);

    if path.exists() {
        eprintln!("ajlint: {} already exists", path.display());

        return ExitCode::from(1);
    }

    match std::fs::write(&path, config::DEFAULT_TOML) {
        Ok(()) => {
            println!("ajlint: wrote {}", path.display());

            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ajlint: {e}");

            ExitCode::from(2)
        }
    }
}
