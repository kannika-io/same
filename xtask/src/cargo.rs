//! Checks that run cargo, and what cargo reports about the workspace.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The package whose `tests/` need Docker. `test` runs only its library and
/// binary targets; `just test-all` runs the rest.
const DOCKER_TESTED_PACKAGE: &str = "same";

pub fn fmt_check(root: &Path) -> Result<()> {
    cargo(root, &["fmt", "--all", "--", "--check"])
}

pub fn clippy(root: &Path) -> Result<()> {
    cargo(
        root,
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--",
            "-D",
            "warnings",
        ],
    )
}

/// Every target of every package, then the library and binaries of the
/// package whose integration tests need Docker, then the doctests, which
/// `--all-targets` leaves out.
pub fn test(root: &Path) -> Result<()> {
    cargo(
        root,
        &[
            "test",
            "--workspace",
            "--exclude",
            DOCKER_TESTED_PACKAGE,
            "--all-targets",
            "--all-features",
        ],
    )?;
    cargo(
        root,
        &[
            "test",
            "--package",
            DOCKER_TESTED_PACKAGE,
            "--lib",
            "--bins",
            "--all-features",
        ],
    )?;
    cargo(root, &["test", "--workspace", "--doc", "--all-features"])
}

/// The workspace as `cargo metadata` reports it, from the committed
/// Cargo.lock.
pub fn metadata(root: &Path) -> Result<Metadata> {
    let output = output(root, &["metadata", "--format-version", "1", "--locked"])?;
    serde_json::from_slice(&output).context("parsing cargo metadata")
}

/// The names of the packages in `package`'s graph of normal and build
/// dependencies on any target, with features resolved for `package` alone.
pub fn dependency_graph(root: &Path, package: &str) -> Result<Vec<String>> {
    let output = output(
        root,
        &[
            "tree",
            "--locked",
            "--package",
            package,
            "--edges",
            "normal,build",
            "--target",
            "all",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ],
    )?;
    let text = String::from_utf8(output).context("reading cargo tree output")?;
    Ok(text
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect())
}

/// The parts of `cargo metadata --format-version 1` the checks read.
#[derive(Debug, Deserialize)]
pub struct Metadata {
    pub packages: Vec<Package>,
    pub workspace_members: Vec<String>,
    pub workspace_root: PathBuf,
}

#[derive(Debug, Deserialize)]
pub struct Package {
    pub name: String,
    pub id: String,
    pub manifest_path: PathBuf,
    pub dependencies: Vec<Dependency>,
    pub targets: Vec<Target>,
}

/// A dependency as the package's manifest declares it.
#[derive(Debug, Deserialize)]
pub struct Dependency {
    pub name: String,
    /// `None` for a normal dependency.
    pub kind: Option<DependencyKind>,
    pub uses_default_features: bool,
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DependencyKind {
    Dev,
    Build,
}

#[derive(Debug, Deserialize)]
pub struct Target {
    pub kind: Vec<TargetKind>,
    pub src_path: PathBuf,
}

/// What a target builds. The library kinds all count as [`TargetKind::Lib`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetKind {
    #[serde(alias = "rlib", alias = "dylib", alias = "cdylib", alias = "staticlib")]
    Lib,
    ProcMacro,
    Bin,
    Example,
    Test,
    Bench,
    CustomBuild,
}

impl Metadata {
    /// The workspace's own packages.
    pub fn members(&self) -> impl Iterator<Item = &Package> {
        self.packages
            .iter()
            .filter(|package| self.workspace_members.contains(&package.id))
    }

    pub fn member_names(&self) -> BTreeSet<&str> {
        self.members()
            .map(|package| package.name.as_str())
            .collect()
    }

    /// `path` relative to the workspace root with `/` between components,
    /// for a message.
    pub fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.workspace_root)
            .unwrap_or(path)
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }
}

impl Package {
    /// The directory holding the package's Cargo.toml.
    pub fn directory(&self) -> &Path {
        self.manifest_path.parent().unwrap_or(&self.manifest_path)
    }
}

impl Dependency {
    /// A normal or build dependency: one the package's own code uses.
    pub fn is_used_by_code(&self) -> bool {
        self.kind != Some(DependencyKind::Dev)
    }
}

fn cargo(root: &Path, args: &[&str]) -> Result<()> {
    let mut command = Command::new("cargo");
    command.current_dir(root).args(args);
    let status = command
        .status()
        .with_context(|| format!("running {command:?}"))?;
    if !status.success() {
        bail!("{command:?} failed ({status})");
    }
    Ok(())
}

/// Runs cargo and returns its standard output.
fn output(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new("cargo");
    command.current_dir(root).args(args);
    let output = command
        .output()
        .with_context(|| format!("running {command:?}"))?;
    if !output.status.success() {
        bail!(
            "{command:?} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(output.stdout)
}
