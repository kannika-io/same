//! What the checks' tests plant violations in: [`Fixture`], `cargo metadata`
//! output built in memory, and [`DiskWorkspace`], files that the real cargo
//! reads.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

use crate::cargo::{Dependency, DependencyKind, Metadata, Package, Target, TargetKind};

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
            targets: vec![Target {
                kind: vec![TargetKind::Lib],
                src_path: directory.join("src").join("lib.rs"),
            }],
        });
        self
    }

    /// Adds a normal dependency with default features.
    pub fn depends(self, from: &str, on: &str) -> Self {
        self.declare(from, on, None, true, &[])
    }

    pub fn dev_depends(self, from: &str, on: &str) -> Self {
        self.declare(from, on, Some(DependencyKind::Dev), true, &[])
    }

    pub fn build_depends(self, from: &str, on: &str) -> Self {
        self.declare(from, on, Some(DependencyKind::Build), true, &[])
    }

    /// Adds a normal dependency with `default-features = false` and `features`.
    pub fn depends_with_only_features(self, from: &str, on: &str, features: &[&str]) -> Self {
        self.declare(from, on, None, false, features)
    }

    /// Removes every dependency of `from` on `on`.
    pub fn without_dependency(mut self, from: &str, on: &str) -> Self {
        self.package_mut(from)
            .dependencies
            .retain(|dependency| dependency.name != on);
        self
    }

    fn declare(
        mut self,
        from: &str,
        on: &str,
        kind: Option<DependencyKind>,
        uses_default_features: bool,
        features: &[&str],
    ) -> Self {
        self.package_mut(from).dependencies.push(Dependency {
            name: on.to_owned(),
            kind,
            uses_default_features,
            features: features.iter().map(|&feature| feature.to_owned()).collect(),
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
    /// The library is a proc-macro.
    proc_macro: bool,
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

    /// Adds a package outside the workspace.
    pub fn external(&mut self, name: &str) -> &mut Self {
        self.add_package(name, false)
    }

    pub fn depends(&mut self, from: &str, on: &str) -> &mut Self {
        self.declare(from, on, "dependencies", false, &[])
    }

    pub fn dev_depends(&mut self, from: &str, on: &str) -> &mut Self {
        self.declare(from, on, "dev-dependencies", false, &[])
    }

    /// Adds a normal dependency that turns on `features`.
    pub fn depends_with_features(&mut self, from: &str, on: &str, features: &[&str]) -> &mut Self {
        self.declare(from, on, "dependencies", false, features)
    }

    /// Gives `package` the feature `feature`, which turns on an optional
    /// dependency on `on`.
    pub fn optional_dependency(&mut self, package: &str, feature: &str, on: &str) -> &mut Self {
        self.declare(package, on, "dependencies", true, &[]);
        self.package_mut(package)
            .features
            .push((feature.to_owned(), on.to_owned()));
        self
    }

    /// Replaces the library's `src/lib.rs`.
    pub fn library(&mut self, package: &str, source: &str) -> &mut Self {
        self.source(package, "src/lib.rs", source)
    }

    /// Removes the library, leaving a binary in its place.
    pub fn without_library(&mut self, package: &str) -> &mut Self {
        let sources = &mut self.package_mut(package).sources;
        sources.retain(|(path, _)| path != Path::new("src/lib.rs"));
        sources.push(("src/main.rs".into(), "fn main() {}\n".to_owned()));
        self
    }

    /// Makes the library a proc-macro.
    pub fn proc_macro(&mut self, package: &str) -> &mut Self {
        self.package_mut(package).proc_macro = true;
        self
    }

    /// Adds `src/bin/<name>.rs`.
    pub fn binary(&mut self, package: &str, name: &str, source: &str) -> &mut Self {
        self.source(package, &format!("src/bin/{name}.rs"), source)
    }

    /// Adds `examples/<name>.rs`.
    pub fn example(&mut self, package: &str, name: &str, source: &str) -> &mut Self {
        self.source(package, &format!("examples/{name}.rs"), source)
    }

    /// Adds `tests/<name>.rs`.
    pub fn integration_test(&mut self, package: &str, name: &str, source: &str) -> &mut Self {
        self.source(package, &format!("tests/{name}.rs"), source)
    }

    /// Adds `benches/<name>.rs`.
    pub fn bench(&mut self, package: &str, name: &str, source: &str) -> &mut Self {
        self.source(package, &format!("benches/{name}.rs"), source)
    }

    pub fn build_script(&mut self, package: &str, source: &str) -> &mut Self {
        self.source(package, "build.rs", source)
    }

    /// Writes `clippy.toml` next to the package's Cargo.toml.
    pub fn clippy_toml(&mut self, package: &str, contents: &str) -> &mut Self {
        self.source(package, "clippy.toml", contents)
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
            proc_macro: false,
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

    fn source(&mut self, package: &str, path: &str, source: &str) -> &mut Self {
        let sources = &mut self.package_mut(package).sources;
        sources.retain(|(existing, _)| existing != Path::new(path));
        sources.push((path.into(), source.to_owned()));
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
        if package.proc_macro {
            manifest.push_str("\n[lib]\nproc-macro = true\n");
        }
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
