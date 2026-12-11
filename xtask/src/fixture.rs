//! What the checks' tests plant violations in: [`Fixture`], `cargo metadata`
//! output built in memory, and [`DiskWorkspace`], files that the real cargo
//! reads.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

use crate::cargo::{Dependency, DependencyKind, Metadata, Package};

const FIXTURE_ROOT: &str = "/fixture";

/// The directory holding the workspace packages, in both kinds of fixture.
const CRATES: &str = "crates";

/// The directory of a [`DiskWorkspace`] holding packages that are not
/// members, standing in for packages from crates.io.
const EXTERNAL: &str = "external";

/// Asserts that one of `problems` contains every one of `parts`: the rule,
/// the package or file, the thing to change.
pub fn assert_problem(problems: &[String], parts: &[&str]) {
    assert!(
        problems
            .iter()
            .any(|problem| parts.iter().all(|part| problem.contains(part))),
        "no problem with all of {parts:?} in {problems:#?}"
    );
}

/// `cargo metadata` output for a workspace that exists only in memory.
pub struct Fixture {
    pub metadata: Metadata,
}

impl Fixture {
    pub fn new() -> Self {
        Self {
            metadata: Metadata {
                packages: Vec::new(),
                workspace_members: Vec::new(),
                workspace_root: PathBuf::from(FIXTURE_ROOT),
            },
        }
    }

    /// Adds a workspace package with a library, in `crates/<name>`.
    pub fn member(self, name: &str) -> Self {
        self.member_in(name, &Path::new(CRATES).join(name))
    }

    /// Adds a workspace package with a library, in `directory` relative to
    /// the workspace root.
    pub fn member_in(mut self, name: &str, directory: &Path) -> Self {
        let directory = Path::new(FIXTURE_ROOT).join(directory);
        let id = format!("path+file://{}#{name}@0.0.0", directory.display());
        self.metadata.workspace_members.push(id.clone());
        self.metadata.packages.push(Package {
            name: name.to_owned(),
            id,
            manifest_path: directory.join("Cargo.toml"),
            dependencies: Vec::new(),
        });
        self
    }

    /// Adds a normal dependency with default features.
    pub fn depends(self, from: &str, on: &str) -> Self {
        self.declare(from, on, None)
    }

    pub fn dev_depends(self, from: &str, on: &str) -> Self {
        self.declare(from, on, Some(DependencyKind::Dev))
    }

    pub fn build_depends(self, from: &str, on: &str) -> Self {
        self.declare(from, on, Some(DependencyKind::Build))
    }

    /// Removes every dependency of `from` on `on`.
    pub fn without_dependency(mut self, from: &str, on: &str) -> Self {
        self.package_mut(from)
            .dependencies
            .retain(|dependency| dependency.name != on);
        self
    }

    fn declare(mut self, from: &str, on: &str, kind: Option<DependencyKind>) -> Self {
        self.package_mut(from).dependencies.push(Dependency {
            name: on.to_owned(),
            kind,
        });
        self
    }

    fn package_mut(&mut self, name: &str) -> &mut Package {
        self.metadata
            .packages
            .iter_mut()
            .find(|package| package.name == name)
            .unwrap_or_else(|| panic!("no fixture package `{name}`"))
    }
}

/// A workspace on disk, pinned to this repository's toolchain, for tests
/// that run the real cargo on it. Members live in `crates/`, other packages
/// in `external/`. Every package starts with an empty library; [`Self::write`]
/// writes the files and Cargo.lock, and may run again after a change.
pub struct DiskWorkspace {
    dir: TempDir,
    packages: Vec<DiskPackage>,
}

struct DiskPackage {
    name: String,
    member: bool,
    dependencies: Vec<DiskDependency>,
    /// Features, each with the optional dependency it turns on.
    features: Vec<(String, String)>,
    /// Source files by path relative to the package directory.
    sources: Vec<(PathBuf, String)>,
}

struct DiskDependency {
    name: String,
    section: &'static str,
    optional: bool,
    features: Vec<String>,
}

impl DiskWorkspace {
    pub fn new() -> Self {
        Self {
            dir: TempDir::new().unwrap(),
            packages: Vec::new(),
        }
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Adds a workspace member.
    pub fn member(&mut self, name: &str) -> &mut Self {
        self.add_package(name, true)
    }

    pub fn depends(&mut self, from: &str, on: &str) -> &mut Self {
        self.declare(from, on, "dependencies", false, &[])
    }

    pub fn dev_depends(&mut self, from: &str, on: &str) -> &mut Self {
        self.declare(from, on, "dev-dependencies", false, &[])
    }

    /// Writes the workspace manifest, every package and Cargo.lock, so the
    /// checks' `--locked` cargo calls run.
    pub fn write(&self) {
        self.file(
            Path::new("Cargo.toml"),
            &format!(
                "[workspace]\nmembers = [\"{CRATES}/*\"]\nexclude = [\"{EXTERNAL}\"]\n\
                 resolver = \"3\"\n"
            ),
        );
        self.file(
            Path::new("rust-toolchain.toml"),
            include_str!("../../rust-toolchain.toml"),
        );
        for package in &self.packages {
            let directory = Self::directory_of(package);
            self.file(&directory.join("Cargo.toml"), &self.manifest(package));
            for (path, source) in &package.sources {
                self.file(&directory.join(path), source);
            }
        }
        let (locked, stderr) = self.cargo(&["generate-lockfile", "--offline"]);
        assert!(locked, "{stderr}");
    }

    /// Runs cargo with `args` in the workspace; returns whether it succeeded
    /// and what it printed to standard error.
    pub fn cargo(&self, args: &[&str]) -> (bool, String) {
        let output = Command::new("cargo")
            .current_dir(self.root())
            .args(args)
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    fn add_package(&mut self, name: &str, member: bool) -> &mut Self {
        self.packages.push(DiskPackage {
            name: name.to_owned(),
            member,
            dependencies: Vec::new(),
            features: Vec::new(),
            sources: vec![("src/lib.rs".into(), String::new())],
        });
        self
    }

    fn declare(
        &mut self,
        from: &str,
        on: &str,
        section: &'static str,
        optional: bool,
        features: &[&str],
    ) -> &mut Self {
        self.package_mut(from).dependencies.push(DiskDependency {
            name: on.to_owned(),
            section,
            optional,
            features: features.iter().map(|&feature| feature.to_owned()).collect(),
        });
        self
    }

    fn package_mut(&mut self, name: &str) -> &mut DiskPackage {
        self.packages
            .iter_mut()
            .find(|package| package.name == name)
            .unwrap_or_else(|| panic!("no fixture package `{name}`"))
    }

    fn directory_of(package: &DiskPackage) -> PathBuf {
        let parent = if package.member { CRATES } else { EXTERNAL };
        Path::new(parent).join(&package.name)
    }

    fn manifest(&self, package: &DiskPackage) -> String {
        let mut manifest = format!(
            "[package]\nname = \"{}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\
             publish = false\n",
            package.name
        );
        for section in ["dependencies", "dev-dependencies"] {
            writeln!(manifest, "\n[{section}]").unwrap();
            for dependency in package
                .dependencies
                .iter()
                .filter(|dependency| dependency.section == section)
            {
                let target = self
                    .packages
                    .iter()
                    .find(|candidate| candidate.name == dependency.name)
                    .unwrap_or_else(|| panic!("no fixture package `{}`", dependency.name));
                let path = Path::new("../..").join(Self::directory_of(target));
                writeln!(
                    manifest,
                    "{} = {{ path = {:?}, optional = {}, features = {:?} }}",
                    dependency.name,
                    path.to_string_lossy().replace('\\', "/"),
                    dependency.optional,
                    dependency.features
                )
                .unwrap();
            }
        }
        writeln!(manifest, "\n[features]").unwrap();
        for (feature, on) in &package.features {
            writeln!(manifest, "{feature} = [\"dep:{on}\"]").unwrap();
        }
        manifest
    }

    fn file(&self, path: &Path, contents: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
}
