//! The repository's checks, run as `cargo xtask <check>`.
//!
//! The Justfile is the single source of truth for which checks exist and CI
//! runs its recipes; each recipe calls one of these subcommands. A new check
//! is a module and one entry in [`CHECKS`].

mod cargo;
mod ci_parity;
mod crate_rules;
#[cfg(test)]
mod fixture;
mod layout;
mod sans_io;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};

/// One subcommand of `cargo xtask`.
struct Check {
    /// The subcommand, and the name of the Justfile recipe that runs it.
    name: &'static str,
    /// What the check enforces, for `--help`.
    about: &'static str,
    run: Run,
}

enum Run {
    /// A command that reports for itself, such as cargo.
    Command(fn(&Path) -> Result<()>),
    /// A structural check that returns one line per problem it found.
    Problems(fn(&Path) -> Result<Vec<String>>),
}

const CHECKS: &[Check] = &[
    Check {
        name: "fmt-check",
        about: "`cargo fmt --check` over the workspace",
        run: Run::Command(cargo::fmt_check),
    },
    Check {
        name: "clippy",
        about: "Clippy over every target of every crate, warnings denied",
        run: Run::Command(cargo::clippy),
    },
    Check {
        name: "test",
        about: "Every test that needs no Docker, doctests included",
        run: Run::Command(cargo::test),
    },
    Check {
        name: "crate-rules",
        about: "The crate layout: each crate's kind and which crate may depend on which",
        run: Run::Problems(crate_rules::check),
    },
    Check {
        name: "sans-io",
        about: "The sans-IO crates hold logic only: their dependencies, clippy.toml and lib.rs",
        run: Run::Problems(sans_io::check),
    },
    Check {
        name: "ci-job-parity",
        about: "Every `just ci` recipe has a CI job, and `ci-success` needs every job",
        run: Run::Problems(ci_parity::check),
    },
];

fn cli() -> clap::Command {
    clap::Command::new("xtask")
        .about("The SAME repository's checks")
        .subcommand_required(true)
        .subcommands(
            CHECKS
                .iter()
                .map(|check| clap::Command::new(check.name).about(check.about)),
        )
}

fn run(check: &Check, root: &Path) -> Result<()> {
    match check.run {
        Run::Command(command) => command(root),
        Run::Problems(find) => report(check.name, find(root)),
    }
}

/// Prints the problems a structural check found and fails if there are any.
fn report(name: &str, problems: Result<Vec<String>>) -> Result<()> {
    let problems = problems?;
    if problems.is_empty() {
        println!("✓ {name}");
        return Ok(());
    }
    eprintln!("✗ {name}");
    for problem in &problems {
        eprintln!("  {problem}");
    }
    bail!("{name}: {} problem(s)", problems.len())
}

/// The workspace root: the parent of this crate's manifest directory.
fn workspace_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir.parent().unwrap_or(manifest_dir).to_path_buf()
}

fn main() -> ExitCode {
    let matches = cli().get_matches();
    let Some(check) = matches
        .subcommand_name()
        .and_then(|name| CHECKS.iter().find(|check| check.name == name))
    else {
        return ExitCode::FAILURE;
    };
    match run(check, &workspace_root()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CHECKS, cli};

    #[test]
    fn command_line_is_well_formed() {
        cli().debug_assert();
    }

    #[test]
    fn check_names_are_unique() {
        let mut names: Vec<&str> = CHECKS.iter().map(|check| check.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), CHECKS.len());
    }
}
