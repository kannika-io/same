//! The sans-IO crates hold logic only.
//!
//! SAME does not ban async or IO: it keeps them in the edge crates and the
//! binary, so the logic in the sans-IO crates is plain functions that a test
//! calls directly. For each crate in the layout's `sans_io` list:
//!
//! - SI-1: its direct dependencies from outside the workspace, in any kind,
//!   are in [`SANS_IO_ALLOWED`].
//! - SI-2: it declares `jsonschema` with `default-features = false` and no
//!   features.
//! - SI-3, SI-4: its graph of normal and build dependencies, as
//!   `cargo tree --package <crate>` resolves it, holds no package of an
//!   [`IO_FAMILIES`] family.
//! - SI-6: it has a library, and no binary, example or build script, which
//!   do IO by nature; the root file of its library, of each integration test
//!   and of each bench forbids the [`DISALLOWED_LINTS`], so no `#[allow]`
//!   switches them off.
//! - SI-7: its `clippy.toml` repeats the root one: the same non-list keys,
//!   and every path of each root `disallowed-*` list.
//! - SI-8: its `clippy.toml` holds every path of [`REQUIRED_METHODS`],
//!   [`REQUIRED_TYPES`] and [`REQUIRED_MACROS`], each with a `sans-io:` reason.
//!
//! For the workspace:
//!
//! - SI-5: the workspace lints deny the [`DISALLOWED_LINTS`].
//! - SI-9, SI-10: once `same_secrets_os` exists, the root `clippy.toml`
//!   disallows the [`SECRET_READS`] and `same_secrets_os`'s own file does not.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result};
use toml::{Table, Value};

use crate::cargo::{self, Metadata, Package, TargetKind};
use crate::layout::{LAYOUT, Layout, SECRETS_EDGE};

/// The packages from outside the workspace a sans-IO crate may depend on.
const SANS_IO_ALLOWED: &[&str] = &[
    "serde",
    "serde_json",
    "serde_yml",
    "thiserror",
    "tracing",
    "url",
    "http",
    "base64",
    "secrecy",
    "strum",
    "strum_macros",
    "apache-avro",
    "jsonschema",
    "digest",
    "multimap",
];

/// Allowed only with no features: its features fetch schemas over HTTP or
/// from files.
const JSONSCHEMA: &str = "jsonschema";

/// Async runtimes and IO packages, matched as families: a package belongs to
/// a family when its name, `-` read as `_`, is the family or starts with the
/// family and `_`.
const IO_FAMILIES: &[&str] = &[
    "async",
    "axum",
    "futures",
    "hyper",
    "keyring",
    "mio",
    "notify",
    "reqwest",
    "smol",
    "socket2",
    "tokio",
    "tonic",
    "tungstenite",
    "ureq",
];

/// The clippy lints that turn the `clippy.toml` lists into errors.
const DISALLOWED_LINTS: &[&str] = &[
    "clippy::disallowed_methods",
    "clippy::disallowed_types",
    "clippy::disallowed_macros",
];

/// `disallowed-methods` paths a sans-IO crate's `clippy.toml` holds.
const REQUIRED_METHODS: &[&str] = &[
    // Files
    "std::fs::canonicalize",
    "std::fs::copy",
    "std::fs::create_dir",
    "std::fs::create_dir_all",
    "std::fs::exists",
    "std::fs::metadata",
    "std::fs::read",
    "std::fs::read_dir",
    "std::fs::read_to_string",
    "std::fs::remove_dir",
    "std::fs::remove_dir_all",
    "std::fs::remove_file",
    "std::fs::rename",
    "std::fs::write",
    "std::path::Path::canonicalize",
    "std::path::Path::exists",
    "std::path::Path::is_dir",
    "std::path::Path::is_file",
    "std::path::Path::metadata",
    "std::path::Path::read_dir",
    "std::path::Path::try_exists",
    // Environment
    "std::env::args",
    "std::env::args_os",
    "std::env::current_dir",
    "std::env::home_dir",
    "std::env::set_current_dir",
    "std::env::temp_dir",
    "std::env::var",
    "std::env::var_os",
    "std::env::vars",
    "std::env::vars_os",
    // Process
    "std::process::abort",
    "std::process::exit",
    "std::process::id",
    "std::os::unix::process::parent_id",
    // Clock
    "std::time::SystemTime::now",
    "std::time::Instant::now",
    "std::time::Instant::elapsed",
    "std::time::SystemTime::elapsed",
    // Threads
    "std::thread::spawn",
    "std::thread::scope",
    "std::thread::sleep",
    "std::thread::Builder::spawn",
    // Network
    "std::net::ToSocketAddrs::to_socket_addrs",
    // Terminal
    "std::io::stdin",
    "std::io::stdout",
    "std::io::stderr",
];

/// `disallowed-types` paths a sans-IO crate's `clippy.toml` holds.
const REQUIRED_TYPES: &[&str] = &[
    "std::fs::File",
    "std::fs::OpenOptions",
    "std::fs::ReadDir",
    "std::process::Command",
    "std::process::Child",
    "std::net::TcpListener",
    "std::net::TcpStream",
    "std::net::UdpSocket",
    "std::io::Stdin",
    "std::io::Stdout",
    "std::io::Stderr",
];

/// `disallowed-macros` paths a sans-IO crate's `clippy.toml` holds.
const REQUIRED_MACROS: &[&str] = &["std::print", "std::println", "std::eprint", "std::eprintln"];

/// The lists of SI-8, by `clippy.toml` key.
const REQUIRED_LISTS: &[(&str, &[&str])] = &[
    ("disallowed-methods", REQUIRED_METHODS),
    ("disallowed-types", REQUIRED_TYPES),
    ("disallowed-macros", REQUIRED_MACROS),
];

/// The start of the `reason` of every SI-8 entry.
const REASON_PREFIX: &str = "sans-io:";

/// The environment reads that only `same_secrets_os` makes, and the reason
/// the root `clippy.toml` gives.
const SECRET_READS: &[&str] = &[
    "std::env::var",
    "std::env::var_os",
    "std::env::vars",
    "std::env::vars_os",
];
const SECRET_READS_REASON: &str = "secrets are read in same_secrets_os only";

const CLIPPY_TOML: &str = "clippy.toml";

pub fn check(root: &Path) -> Result<Vec<String>> {
    check_workspace(root, &LAYOUT)
}

fn check_workspace(root: &Path, layout: &Layout) -> Result<Vec<String>> {
    let metadata = cargo::metadata(root)?;
    let manifest: Table = fs::read_to_string(root.join("Cargo.toml"))
        .context("reading Cargo.toml")?
        .parse()
        .context("parsing Cargo.toml")?;
    let root_clippy = read_clippy_toml(root)?;
    let mut problems = workspace_lint_problems(&manifest);
    problems.extend(dependency_problems(&metadata, layout));
    for package in sans_io_packages(&metadata, layout) {
        let name = package.name.as_str();
        let graph = cargo::dependency_graph(root, name)?;
        problems.extend(graph_problems(name, &graph));
        problems.extend(target_problems(package, &metadata)?);
        let clippy_path = package.directory().join(CLIPPY_TOML);
        let clippy_file = metadata.relative(&clippy_path);
        match read_clippy_toml(package.directory())? {
            Some(table) => {
                problems.extend(repeats_root_problems(
                    &clippy_file,
                    &table,
                    root_clippy.as_ref(),
                    &[],
                ));
                problems.extend(required_list_problems(&clippy_file, &table));
            }
            None => problems.push(format!(
                "SI-7: sans-IO crate `{name}` has no {clippy_file}; add it, repeating the root \
                 {CLIPPY_TOML} and listing the IO paths of SI-8, so clippy points IO calls to an \
                 edge crate"
            )),
        }
    }
    if let Some(secrets_edge) = metadata
        .members()
        .find(|package| package.name == SECRETS_EDGE)
    {
        let clippy_path = secrets_edge.directory().join(CLIPPY_TOML);
        problems.extend(secrets_problems(
            root_clippy.as_ref(),
            &metadata.relative(&clippy_path),
            read_clippy_toml(secrets_edge.directory())?.as_ref(),
        ));
    }
    Ok(problems)
}

fn sans_io_packages<'a>(
    metadata: &'a Metadata,
    layout: &'a Layout,
) -> impl Iterator<Item = &'a Package> {
    metadata
        .members()
        .filter(|package| layout.sans_io.contains(&package.name.as_str()))
}

/// The `clippy.toml` in `directory`, if there is one.
fn read_clippy_toml(directory: &Path) -> Result<Option<Table>> {
    let path = directory.join(CLIPPY_TOML);
    match fs::read_to_string(&path) {
        Ok(text) => text
            .parse()
            .map(Some)
            .with_context(|| format!("parsing {}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// SI-5.
fn workspace_lint_problems(manifest: &Table) -> Vec<String> {
    let clippy = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("lints"))
        .and_then(|lints| lints.get("clippy"));
    DISALLOWED_LINTS
        .iter()
        .filter_map(|lint| {
            let key = lint.trim_start_matches("clippy::");
            let level = clippy.and_then(|clippy| clippy.get(key)).and_then(|level| {
                level
                    .as_str()
                    .or_else(|| level.get("level").and_then(Value::as_str))
            });
            (!matches!(level, Some("deny" | "forbid"))).then(|| {
                format!(
                    "SI-5: Cargo.toml does not set `{key} = \"deny\"` in \
                     `[workspace.lints.clippy]`; set it, so the sans-IO crates' clippy.toml \
                     lists fail the build and IO calls move to an edge crate"
                )
            })
        })
        .collect()
}

/// SI-1 and SI-2.
fn dependency_problems(metadata: &Metadata, layout: &Layout) -> Vec<String> {
    let member_names = metadata.member_names();
    let mut problems = Vec::new();
    for package in sans_io_packages(metadata, layout) {
        let name = package.name.as_str();
        for dependency in &package.dependencies {
            let on = dependency.name.as_str();
            if member_names.contains(on) {
                continue;
            }
            if !SANS_IO_ALLOWED.contains(&on) {
                problems.push(format!(
                    "SI-1: sans-IO crate `{name}` depends on `{on}`, which is not in \
                     SANS_IO_ALLOWED in xtask/src/sans_io.rs; if `{on}` does no IO, add it there \
                     in a reviewed change, else move the code that needs it to an edge crate"
                ));
            }
            if on == JSONSCHEMA
                && (dependency.uses_default_features || !dependency.features.is_empty())
            {
                problems.push(format!(
                    "SI-2: sans-IO crate `{name}` declares `{JSONSCHEMA}` with features; declare \
                     it with `default-features = false` and no features, because its features \
                     fetch schemas over HTTP or from files, which belongs in an edge crate"
                ));
            }
        }
    }
    problems
}

/// SI-3, over the package names `cargo tree` gives for one crate.
fn graph_problems(name: &str, graph: &[String]) -> Vec<String> {
    let found: BTreeSet<&str> = graph
        .iter()
        .map(String::as_str)
        .filter(|package| IO_FAMILIES.iter().any(|family| in_family(package, family)))
        .collect();
    found
        .into_iter()
        .map(|package| {
            format!(
                "SI-3: sans-IO crate `{name}` has `{package}` in its dependency graph; async \
                 runtimes and IO packages belong in an edge crate or the binary, so find the \
                 dependency that pulls it in (`cargo tree --package {name} --target all \
                 --edges normal,build --invert {package}`) and move the code that needs it there"
            )
        })
        .collect()
}

fn in_family(package: &str, family: &str) -> bool {
    let package = package.replace('-', "_");
    package == family
        || package
            .strip_prefix(family)
            .is_some_and(|rest| rest.starts_with('_'))
}

/// SI-6, over every target of a sans-IO crate.
fn target_problems(package: &Package, metadata: &Metadata) -> Result<Vec<String>> {
    let name = package.name.as_str();
    let mut problems = Vec::new();
    let has_kind = |kind: TargetKind| {
        package
            .targets
            .iter()
            .any(|target| target.kind.contains(&kind))
    };
    if has_kind(TargetKind::ProcMacro) {
        problems.push(format!(
            "SI-6: sans-IO crate `{name}` is a proc-macro crate, which runs inside the compiler \
             instead of being called by the edge crates and the binary; keep the logic in a \
             plain library (no `proc-macro = true`) and put the macro in a crate of its own"
        ));
    } else if !has_kind(TargetKind::Lib) {
        problems.push(format!(
            "SI-6: sans-IO crate `{name}` has no library; its logic is a library that edge \
             crates and the binary call, so add `src/lib.rs`"
        ));
    }
    for target in &package.targets {
        let file = metadata.relative(&target.src_path);
        let does_io = target.kind.iter().find(|kind| {
            matches!(
                kind,
                TargetKind::Bin | TargetKind::Example | TargetKind::CustomBuild
            )
        });
        if let Some(kind) = does_io {
            let what = match kind {
                TargetKind::Bin => "a binary",
                TargetKind::Example => "an example",
                _ => "a build script",
            };
            problems.push(format!(
                "SI-6: sans-IO crate `{name}` has {what}, {file}; a program does IO, so move it \
                 to an edge crate or the binary `same`"
            ));
            continue;
        }
        let source = fs::read_to_string(&target.src_path)
            .with_context(|| format!("reading {}", target.src_path.display()))?;
        if !forbids_disallowed_lints(&source) {
            problems.push(format!(
                "SI-6: {file} in sans-IO crate `{name}` does not start with `#![forbid({})]`; \
                 add it, so no `#[allow]` lets an IO call stay in the crate instead of moving \
                 to an edge crate",
                DISALLOWED_LINTS.join(", ")
            ));
        }
    }
    Ok(problems)
}

/// Whether the inner attributes at the top of `source`, before the first
/// item, hold a `forbid` naming every one of [`DISALLOWED_LINTS`].
fn forbids_disallowed_lints(source: &str) -> bool {
    let mut header = String::new();
    let mut in_attribute = false;
    for line in source.lines().map(str::trim) {
        if in_attribute || line.starts_with("#![") {
            in_attribute = !line.ends_with(']');
            header.push_str(line);
        } else if !(line.is_empty() || line.starts_with("//")) {
            break;
        }
    }
    let header: String = header.split_whitespace().collect();
    header.split("#![forbid(").skip(1).any(|attribute| {
        let lints: BTreeSet<&str> = attribute
            .split(')')
            .next()
            .unwrap_or_default()
            .split(',')
            .collect();
        DISALLOWED_LINTS.iter().all(|lint| lints.contains(lint))
    })
}

/// SI-7 and SI-10: the `clippy.toml` at `file` repeats the root one, except
/// for the `exempt` paths, because clippy reads only the nearest file.
fn repeats_root_problems(
    file: &str,
    table: &Table,
    root: Option<&Table>,
    exempt: &[&str],
) -> Vec<String> {
    let Some(root) = root else {
        return Vec::new();
    };
    let rule = if exempt.is_empty() { "SI-7" } else { "SI-10" };
    let mut problems = Vec::new();
    for (key, value) in root {
        if key.starts_with("disallowed-") {
            let present = list_paths(table, key);
            for path in list_paths(root, key) {
                if !exempt.contains(&path) && !present.contains(path) {
                    problems.push(format!(
                        "{rule}: {file}: `{key}` lacks `{path}`, which the root {CLIPPY_TOML} \
                         lists; clippy reads only the nearest file, so copy the entry"
                    ));
                }
            }
        } else if table.get(key) != Some(value) {
            problems.push(format!(
                "{rule}: {file}: `{key}` must be `{value}` as in the root {CLIPPY_TOML}; clippy \
                 reads only the nearest file"
            ));
        }
    }
    problems
}

/// SI-8, over the `clippy.toml` at `file`.
fn required_list_problems(file: &str, table: &Table) -> Vec<String> {
    let mut problems = Vec::new();
    for (list, required) in REQUIRED_LISTS {
        let entries = list_entries(table, list);
        for path in *required {
            match entries.iter().find(|entry| entry.path == *path) {
                None => problems.push(format!(
                    "SI-8: {file}: `{list}` lacks `{path}`; add it with a reason starting \
                     `{REASON_PREFIX}`, so clippy points a use of it to an edge crate"
                )),
                Some(entry)
                    if !entry
                        .reason
                        .is_some_and(|reason| reason.starts_with(REASON_PREFIX)) =>
                {
                    problems.push(format!(
                        "SI-8: {file}: the `{list}` entry `{path}` has no reason starting \
                         `{REASON_PREFIX}`; give it one that says where such code belongs, as \
                         clippy shows it at the call"
                    ));
                }
                Some(_) => {}
            }
        }
    }
    problems
}

/// SI-9 and SI-10, with `secrets_edge_file` the path of the secrets edge
/// crate's `clippy.toml` and `secrets_edge` its contents, if it exists.
fn secrets_problems(
    root: Option<&Table>,
    secrets_edge_file: &str,
    secrets_edge: Option<&Table>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let root_entries = root.map(|root| list_entries(root, "disallowed-methods"));
    for path in SECRET_READS {
        let reason = root_entries
            .as_ref()
            .and_then(|entries| entries.iter().find(|entry| entry.path == *path))
            .and_then(|entry| entry.reason);
        if reason != Some(SECRET_READS_REASON) {
            problems.push(format!(
                "SI-9: the root {CLIPPY_TOML} does not disallow `{path}` with the reason \
                 \"{SECRET_READS_REASON}\"; add the entry, so environment reads go through \
                 `{SECRETS_EDGE}`"
            ));
        }
    }
    let Some(table) = secrets_edge else {
        problems.push(format!(
            "SI-10: `{SECRETS_EDGE}` has no {secrets_edge_file}; add it, repeating the root \
             {CLIPPY_TOML} without the environment reads, which belong in this crate"
        ));
        return problems;
    };
    problems.extend(repeats_root_problems(
        secrets_edge_file,
        table,
        root,
        SECRET_READS,
    ));
    let present = list_paths(table, "disallowed-methods");
    for path in SECRET_READS {
        if present.contains(path) {
            problems.push(format!(
                "SI-10: {secrets_edge_file} disallows `{path}`; remove the entry, because \
                 reading secrets from the environment is this crate's job"
            ));
        }
    }
    problems
}

/// One entry of a `disallowed-*` list: a path, or a table with a path and
/// an optional reason.
struct ListEntry<'a> {
    path: &'a str,
    reason: Option<&'a str>,
}

fn list_entries<'a>(table: &'a Table, list: &str) -> Vec<ListEntry<'a>> {
    table
        .get(list)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| match entry {
            Value::String(path) => Some(ListEntry { path, reason: None }),
            entry => Some(ListEntry {
                path: entry.get("path").and_then(Value::as_str)?,
                reason: entry.get("reason").and_then(Value::as_str),
            }),
        })
        .collect()
}

fn list_paths<'a>(table: &'a Table, list: &str) -> BTreeSet<&'a str> {
    list_entries(table, list)
        .into_iter()
        .map(|entry| entry.path)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{DiskWorkspace, Fixture, assert_problem};
    use crate::layout::{BINARY, TOOLING};

    /// One district of the planned architecture: a sans-IO crate and its
    /// edge crate, and the binary.
    const FIXTURE_LAYOUT: Layout = Layout {
        sans_io: &["same_mapping"],
        edge: &[BINARY, "same_mapping_fs"],
        test: &[],
        workspace_deps: &[
            ("same_mapping", &[]),
            ("same_mapping_fs", &["same_mapping"]),
            (BINARY, &["same_mapping", "same_mapping_fs"]),
            (TOOLING, &[]),
        ],
        unsplit: &[],
    };

    const CLIPPY_FILE: &str = "crates/same_mapping/clippy.toml";

    const FORBID_ATTRIBUTE: &str = "#![forbid(clippy::disallowed_methods, \
                                    clippy::disallowed_types, clippy::disallowed_macros)]\n";

    /// A library that does IO under an `#[allow]`.
    const IO_UNDER_ALLOW: &str = "#[allow(clippy::disallowed_methods)]\n\
                                  pub fn plan(path: &str) -> Vec<u8> { std::fs::read(path).unwrap() }\n";

    /// A `clippy.toml` holding exactly the SI-8 lists.
    fn required_clippy_toml() -> String {
        let mut text = String::new();
        for (list, paths) in REQUIRED_LISTS {
            text.push_str(&format!("{list} = [\n"));
            for path in *paths {
                text.push_str(&format!(
                    "  {{ path = \"{path}\", reason = \"{REASON_PREFIX} IO belongs in an edge \
                     crate\" }},\n"
                ));
            }
            text.push_str("]\n");
        }
        text
    }

    fn parse(text: &str) -> Table {
        text.parse().unwrap()
    }

    /// A sans-IO crate on disk that keeps SI-6, SI-7 and SI-8.
    fn sans_io_workspace() -> DiskWorkspace {
        let mut workspace = DiskWorkspace::new();
        workspace
            .member("same_mapping")
            .library("same_mapping", FORBID_ATTRIBUTE)
            .clippy_toml("same_mapping", &required_clippy_toml());
        workspace
    }

    fn si_6_problems(workspace: &DiskWorkspace) -> Vec<String> {
        workspace.write();
        check_workspace(workspace.root(), &FIXTURE_LAYOUT)
            .unwrap()
            .into_iter()
            .filter(|problem| problem.starts_with("SI-6"))
            .collect()
    }

    #[test]
    fn real_tree_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert_eq!(check(root).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn allowed_dependencies_pass() {
        let fixture = Fixture::new()
            .member("same_mapping")
            .depends("same_mapping", "serde")
            .depends_with_only_features("same_mapping", JSONSCHEMA, &[])
            .member("same_mapping_fs")
            .depends("same_mapping_fs", "same_mapping")
            .depends("same_mapping_fs", "tokio");
        assert_eq!(
            dependency_problems(&fixture.metadata, &FIXTURE_LAYOUT),
            Vec::<String>::new()
        );
    }

    #[test]
    fn dependency_off_the_allowlist() {
        let fixture = Fixture::new()
            .member("same_mapping")
            .dev_depends("same_mapping", "tempfile");
        assert_problem(
            &dependency_problems(&fixture.metadata, &FIXTURE_LAYOUT),
            &["SI-1", "`same_mapping`", "`tempfile`", "SANS_IO_ALLOWED"],
        );
    }

    #[test]
    fn jsonschema_with_default_features() {
        let fixture = Fixture::new()
            .member("same_mapping")
            .depends("same_mapping", JSONSCHEMA);
        assert_problem(
            &dependency_problems(&fixture.metadata, &FIXTURE_LAYOUT),
            &["SI-2", "`same_mapping`", "`default-features = false`"],
        );
    }

    #[test]
    fn jsonschema_with_a_feature() {
        let fixture = Fixture::new()
            .member("same_mapping")
            .depends_with_only_features("same_mapping", JSONSCHEMA, &["resolve-file"]);
        assert_problem(
            &dependency_problems(&fixture.metadata, &FIXTURE_LAYOUT),
            &["SI-2", "`same_mapping`", "no features"],
        );
    }

    #[test]
    fn io_family_in_the_graph() {
        let graph = [
            "same_mapping",
            "serde",
            "mime",
            "tokio-util",
            "futures_core",
        ]
        .map(str::to_owned);
        let problems = graph_problems("same_mapping", &graph);
        assert_problem(
            &problems,
            &["SI-3", "`same_mapping`", "`tokio-util`", "--target all"],
        );
        assert_problem(&problems, &["SI-3", "`same_mapping`", "`futures_core`"]);
        assert_eq!(problems.len(), 2, "{problems:#?}");
    }

    #[test]
    fn workspace_lint_not_denied() {
        let manifest = parse(
            "[workspace.lints.clippy]\ndisallowed_methods = \"deny\"\n\
             disallowed_types = { level = \"deny\", priority = 1 }\n\
             disallowed_macros = \"warn\"\n",
        );
        let problems = workspace_lint_problems(&manifest);
        assert_problem(&problems, &["SI-5", "`disallowed_macros = \"deny\"`"]);
        assert_eq!(problems.len(), 1, "{problems:#?}");
    }

    #[test]
    fn forbid_after_the_crate_docs_passes() {
        let source = format!("//! The mapping.\n\n{FORBID_ATTRIBUTE}\npub mod index;\n");
        assert!(forbids_disallowed_lints(&source));
    }

    #[test]
    fn forbid_over_several_lines_passes() {
        let source = "#![forbid(\n    clippy::disallowed_methods,\n    clippy::disallowed_types,\n    \
                      clippy::disallowed_macros\n)]\n";
        assert!(forbids_disallowed_lints(source));
    }

    #[test]
    fn forbid_missing_a_lint() {
        let source = "#![forbid(clippy::disallowed_methods, clippy::disallowed_types)]\n";
        assert!(!forbids_disallowed_lints(source));
    }

    #[test]
    fn forbid_below_the_first_item() {
        let source = format!("pub mod index;\n{FORBID_ATTRIBUTE}");
        assert!(!forbids_disallowed_lints(&source));
    }

    #[test]
    fn sans_io_crate_on_disk_passes() {
        let mut workspace = sans_io_workspace();
        workspace
            .integration_test("same_mapping", "plans", FORBID_ATTRIBUTE)
            .bench("same_mapping", "plan_speed", FORBID_ATTRIBUTE);
        assert_eq!(si_6_problems(&workspace), Vec::<String>::new());
    }

    #[test]
    fn library_without_forbid() {
        let mut workspace = sans_io_workspace();
        workspace.library("same_mapping", IO_UNDER_ALLOW);
        assert_problem(
            &si_6_problems(&workspace),
            &[
                "SI-6",
                "crates/same_mapping/src/lib.rs in sans-IO crate `same_mapping`",
                "#![forbid(",
            ],
        );
    }

    #[test]
    fn integration_test_without_forbid() {
        let mut workspace = sans_io_workspace();
        workspace.integration_test("same_mapping", "plans", IO_UNDER_ALLOW);
        assert_problem(
            &si_6_problems(&workspace),
            &["SI-6", "crates/same_mapping/tests/plans.rs", "#![forbid("],
        );
    }

    #[test]
    fn bench_without_forbid() {
        let mut workspace = sans_io_workspace();
        workspace.bench("same_mapping", "plan_speed", IO_UNDER_ALLOW);
        assert_problem(
            &si_6_problems(&workspace),
            &[
                "SI-6",
                "crates/same_mapping/benches/plan_speed.rs",
                "#![forbid(",
            ],
        );
    }

    #[test]
    fn binary_in_a_sans_io_crate() {
        let mut workspace = sans_io_workspace();
        workspace.binary(
            "same_mapping",
            "io",
            &format!("{FORBID_ATTRIBUTE}fn main() {{}}\n"),
        );
        assert_problem(
            &si_6_problems(&workspace),
            &[
                "SI-6",
                "`same_mapping` has a binary",
                "crates/same_mapping/src/bin/io.rs",
                "edge crate",
            ],
        );
    }

    #[test]
    fn example_in_a_sans_io_crate() {
        let mut workspace = sans_io_workspace();
        workspace.example("same_mapping", "demo", "fn main() {}\n");
        assert_problem(
            &si_6_problems(&workspace),
            &[
                "SI-6",
                "`same_mapping` has an example",
                "crates/same_mapping/examples/demo.rs",
            ],
        );
    }

    #[test]
    fn build_script_in_a_sans_io_crate() {
        let mut workspace = sans_io_workspace();
        workspace.build_script("same_mapping", "fn main() {}\n");
        assert_problem(
            &si_6_problems(&workspace),
            &[
                "SI-6",
                "`same_mapping` has a build script",
                "crates/same_mapping/build.rs",
            ],
        );
    }

    #[test]
    fn sans_io_crate_without_a_library() {
        let mut workspace = sans_io_workspace();
        workspace.without_library("same_mapping");
        let problems = si_6_problems(&workspace);
        assert_problem(
            &problems,
            &["SI-6", "`same_mapping` has no library", "src/lib.rs"],
        );
        assert_problem(&problems, &["SI-6", "`same_mapping` has a binary"]);
    }

    #[test]
    fn proc_macro_sans_io_crate() {
        let mut workspace = sans_io_workspace();
        workspace.proc_macro("same_mapping");
        let problems = si_6_problems(&workspace);
        assert_problem(
            &problems,
            &[
                "SI-6",
                "`same_mapping` is a proc-macro crate",
                "a crate of its own",
            ],
        );
        assert!(
            !problems
                .iter()
                .any(|problem| problem.contains("has no library")),
            "{problems:#?}"
        );
    }

    #[test]
    fn required_clippy_toml_passes() {
        assert_eq!(
            required_list_problems(CLIPPY_FILE, &parse(&required_clippy_toml())),
            Vec::<String>::new()
        );
    }

    #[test]
    fn clippy_toml_missing_a_required_path() {
        for (path, list) in [
            ("std::time::Instant::elapsed", "disallowed-methods"),
            ("std::thread::scope", "disallowed-methods"),
            ("std::net::TcpStream", "disallowed-types"),
            ("std::println", "disallowed-macros"),
        ] {
            let planted: String = required_clippy_toml()
                .lines()
                .filter(|line| !line.contains(&format!("\"{path}\"")))
                .map(|line| format!("{line}\n"))
                .collect();
            assert_problem(
                &required_list_problems(CLIPPY_FILE, &parse(&planted)),
                &["SI-8", CLIPPY_FILE, list, path],
            );
        }
    }

    #[test]
    fn clippy_toml_entry_without_a_sans_io_reason() {
        let planted = required_clippy_toml().replace(
            "{ path = \"std::fs::read\", reason = \"sans-io: IO belongs in an edge crate\" }",
            "\"std::fs::read\"",
        );
        assert_problem(
            &required_list_problems(CLIPPY_FILE, &parse(&planted)),
            &["SI-8", CLIPPY_FILE, "`std::fs::read`", REASON_PREFIX],
        );
    }

    #[test]
    fn clippy_toml_not_repeating_the_root() {
        let root = parse(
            "allow-unwrap-in-tests = true\n\
             disallowed-methods = [{ path = \"std::env::var\", reason = \"secrets\" }]\n",
        );
        let crate_file = parse(
            "allow-unwrap-in-tests = false\n\
             disallowed-methods = [{ path = \"std::fs::read\", reason = \"sans-io: IO\" }]\n",
        );
        let problems = repeats_root_problems(CLIPPY_FILE, &crate_file, Some(&root), &[]);
        assert_problem(&problems, &["SI-7", CLIPPY_FILE, "`allow-unwrap-in-tests`"]);
        assert_problem(
            &problems,
            &["SI-7", CLIPPY_FILE, "`std::env::var`", "copy the entry"],
        );
    }

    const SECRETS_FILE: &str = "crates/same_secrets_os/clippy.toml";

    /// The root `clippy.toml` SI-9 asks for, plus one rule for every crate.
    fn secrets_root_clippy_toml(reason: &str) -> Table {
        let mut entries: Vec<String> = SECRET_READS
            .iter()
            .map(|path| format!("{{ path = \"{path}\", reason = \"{reason}\" }}"))
            .collect();
        entries.push("{ path = \"std::process::exit\", reason = \"the binary exits\" }".to_owned());
        parse(&format!("disallowed-methods = [{}]\n", entries.join(", ")))
    }

    #[test]
    fn secrets_exception_passes() {
        let secrets_edge = parse("disallowed-methods = [\"std::process::exit\"]\n");
        assert_eq!(
            secrets_problems(
                Some(&secrets_root_clippy_toml(SECRET_READS_REASON)),
                SECRETS_FILE,
                Some(&secrets_edge)
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn root_clippy_toml_without_the_secret_reads() {
        assert_problem(
            &secrets_problems(None, SECRETS_FILE, Some(&Table::new())),
            &["SI-9", "`std::env::var_os`", "add the entry"],
        );
    }

    #[test]
    fn root_clippy_toml_with_another_reason() {
        let root = secrets_root_clippy_toml("environment reads are slow");
        assert_problem(
            &secrets_problems(Some(&root), SECRETS_FILE, Some(&Table::new())),
            &["SI-9", "`std::env::var`", SECRET_READS_REASON],
        );
    }

    #[test]
    fn secrets_edge_without_clippy_toml() {
        assert_problem(
            &secrets_problems(
                Some(&secrets_root_clippy_toml(SECRET_READS_REASON)),
                SECRETS_FILE,
                None,
            ),
            &["SI-10", SECRETS_FILE, "add it"],
        );
    }

    #[test]
    fn secrets_edge_disallowing_a_secret_read() {
        let secrets_edge =
            parse("disallowed-methods = [\"std::process::exit\", \"std::env::var\"]\n");
        assert_problem(
            &secrets_problems(
                Some(&secrets_root_clippy_toml(SECRET_READS_REASON)),
                SECRETS_FILE,
                Some(&secrets_edge),
            ),
            &["SI-10", SECRETS_FILE, "`std::env::var`", "remove the entry"],
        );
    }

    #[test]
    fn secrets_edge_not_repeating_the_root() {
        assert_problem(
            &secrets_problems(
                Some(&secrets_root_clippy_toml(SECRET_READS_REASON)),
                SECRETS_FILE,
                Some(&Table::new()),
            ),
            &["SI-10", SECRETS_FILE, "`std::process::exit`"],
        );
    }

    #[test]
    fn real_cargo_metadata_finds_a_bare_sans_io_crate() {
        let mut workspace = DiskWorkspace::new();
        workspace.member("same_mapping").write();
        let problems = check_workspace(workspace.root(), &FIXTURE_LAYOUT).unwrap();
        assert_problem(&problems, &["SI-5", "`disallowed_methods"]);
        assert_problem(
            &problems,
            &["SI-6", "crates/same_mapping/src/lib.rs", "#![forbid("],
        );
        assert_problem(&problems, &["SI-7", "`same_mapping`", CLIPPY_FILE]);
    }

    /// A workspace in which `same_mapping` depends on the external package
    /// `shared` with `sans_io_features`, `shared`'s feature `rt` pulls in
    /// `tokio_fixture`, and the edge crate turns that feature on.
    fn workspace_with_a_feature_turned_on_by_the_edge(sans_io_features: &[&str]) -> DiskWorkspace {
        let mut workspace = DiskWorkspace::new();
        workspace
            .external("tokio_fixture")
            .external("shared")
            .optional_dependency("shared", "rt", "tokio_fixture")
            .member("same_mapping")
            .member("same_mapping_fs")
            .depends_with_features("same_mapping", "shared", sans_io_features)
            .depends("same_mapping_fs", "same_mapping")
            .depends_with_features("same_mapping_fs", "shared", &["rt"]);
        workspace
    }

    fn si_3_problems(workspace: &DiskWorkspace) -> Vec<String> {
        workspace.write();
        check_workspace(workspace.root(), &FIXTURE_LAYOUT)
            .unwrap()
            .into_iter()
            .filter(|problem| problem.starts_with("SI-3"))
            .collect()
    }

    #[test]
    fn feature_turned_on_by_an_edge_crate_stays_out_of_the_sans_io_graph() {
        let workspace = workspace_with_a_feature_turned_on_by_the_edge(&[]);
        assert_eq!(si_3_problems(&workspace), Vec::<String>::new());
    }

    #[test]
    fn feature_turned_on_by_the_sans_io_crate_shows_in_its_graph() {
        let workspace = workspace_with_a_feature_turned_on_by_the_edge(&["rt"]);
        assert_problem(
            &si_3_problems(&workspace),
            &["SI-3", "`same_mapping`", "`tokio_fixture`"],
        );
    }

    /// Runs the real clippy on a sans-IO crate configured as SI-6 and SI-8
    /// ask: the configuration resolves without warnings, the lists catch an
    /// IO call, and an `#[allow]` cannot switch them off. Unix only, as
    /// `std::os::unix::process::parent_id` does not resolve elsewhere.
    #[cfg(unix)]
    #[test]
    fn real_clippy_enforces_the_configuration() {
        let mut workspace = sans_io_workspace();
        let clippy = ["clippy", "--offline", "--quiet", "--", "-D", "warnings"];
        let mut run_with_library = |body: &str| {
            workspace.library("same_mapping", &format!("{FORBID_ATTRIBUTE}{body}"));
            workspace.write();
            workspace.cargo(&clippy)
        };

        let (passed, stderr) =
            run_with_library("pub fn plan(path: &str) -> String { path.to_owned() }\n");
        // Clippy warns about a path it cannot resolve without failing, even
        // with `-D warnings`.
        assert!(
            passed && !stderr.contains("does not refer to"),
            "the configuration itself does not pass clippy: {stderr}"
        );

        let (passed, stderr) = run_with_library(
            "pub fn plan(path: &str) -> Vec<u8> { std::fs::read(path).unwrap() }\n",
        );
        assert!(!passed && stderr.contains("std::fs::read"), "{stderr}");

        let (passed, stderr) = run_with_library(IO_UNDER_ALLOW);
        assert!(
            !passed && stderr.contains("incompatible with previous forbid"),
            "{stderr}"
        );
    }
}
