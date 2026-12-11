//! Every check `just ci` runs locally also runs in CI and gates `ci-success`.
//!
//! The Justfile is the single source of truth for the checks and
//! `.github/workflows/build.yml` runs its recipes. From the two files:
//!
//! 1. Every recipe `just ci` depends on is run (`just <recipe>`) by a step
//!    that, like its job, has no `if:` and that has no `continue-on-error`:
//!    a check runs on every push and pull request and fails its job. A `ci:`
//!    line in a shape this check cannot read fails it.
//! 2. Every other job of the workflow is in [`AGGREGATOR`]'s `needs:`, and
//!    `needs:` names no job that does not exist.
//! 3. A needed job cannot pass while failing: none has
//!    `continue-on-error: true`, and [`AGGREGATOR`] runs `if: always()` and
//!    fails on any result in `needs.*.result` but success. Without that,
//!    GitHub reads the skipped aggregator of a failed run as a pass.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde_yaml_ng::Value;

/// The job branch protection requires.
const AGGREGATOR: &str = "ci-success";

const JUSTFILE: &str = "Justfile";
const WORKFLOW: &str = ".github/workflows/build.yml";

pub fn check(root: &Path) -> Result<Vec<String>> {
    let justfile =
        fs::read_to_string(root.join(JUSTFILE)).with_context(|| format!("reading {JUSTFILE}"))?;
    let workflow =
        fs::read_to_string(root.join(WORKFLOW)).with_context(|| format!("reading {WORKFLOW}"))?;
    check_texts(&justfile, &workflow)
}

/// The check over file contents, so tests can plant violations.
fn check_texts(justfile: &str, workflow: &str) -> Result<Vec<String>> {
    let workflow: Value = serde_yaml_ng::from_str(workflow).context("parsing build.yml")?;
    let Some(jobs) = workflow.get("jobs").and_then(Value::as_mapping) else {
        return Ok(vec![format!("{WORKFLOW} has no `jobs:` mapping")]);
    };
    let job_names: BTreeSet<&str> = jobs.keys().filter_map(Value::as_str).collect();
    let mut problems = Vec::new();

    let recipes = match ci_recipes(justfile) {
        Ok(recipes) if recipes.is_empty() => {
            problems.push(format!(
                "{JUSTFILE} has no `ci:` recipe with dependencies; list the checks CI runs there"
            ));
            recipes
        }
        Ok(recipes) => recipes,
        Err(problem) => {
            problems.push(problem);
            Vec::new()
        }
    };
    let mut gated: BTreeSet<&str> = BTreeSet::new();
    for (job_name, job) in jobs {
        let job_name = job_name.as_str().unwrap_or("?");
        for step in recipe_steps(job) {
            let recipe = step.recipe;
            if !recipes.contains(&recipe) {
                continue;
            }
            if let Some(condition) = &step.condition {
                problems.push(format!(
                    "job `{job_name}` runs `just {recipe}` under `if: {condition}` in \
                     {WORKFLOW}; a check runs on every push and pull request, so remove the \
                     condition"
                ));
            }
            if step.may_fail {
                problems.push(format!(
                    "job `{job_name}` runs `just {recipe}` in a step with `continue-on-error` \
                     in {WORKFLOW}, so the check can fail without failing the job; remove it"
                ));
            }
            if step.condition.is_none() && !step.may_fail {
                gated.insert(recipe);
            }
        }
    }
    for recipe in &recipes {
        if !gated.contains(recipe) {
            problems.push(format!(
                "`just {recipe}` is in `just ci` but no job in {WORKFLOW} runs it in a step that \
                 always runs and fails the job when the check fails; add a job with the step \
                 `run: just {recipe}` and list it in `{AGGREGATOR}`'s needs"
            ));
        }
    }

    let Some(aggregator) = jobs.get(AGGREGATOR) else {
        problems.push(format!(
            "{WORKFLOW} has no `{AGGREGATOR}` job; add it, needing every other job, as the one \
             check branch protection requires"
        ));
        return Ok(problems);
    };
    let needed = needs_of(aggregator);
    for name in job_names.iter().filter(|name| **name != AGGREGATOR) {
        if !needed.contains(name) {
            problems.push(format!(
                "job `{name}` is not in `{AGGREGATOR}`'s needs in {WORKFLOW}; add it, so its \
                 failure fails `{AGGREGATOR}`"
            ));
        } else if jobs.get(*name).and_then(|job| job.get("continue-on-error"))
            == Some(&Value::Bool(true))
        {
            problems.push(format!(
                "job `{name}` has `continue-on-error: true`, so it cannot fail `{AGGREGATOR}`; \
                 remove it"
            ));
        }
    }
    for ghost in needed.difference(&job_names) {
        problems.push(format!(
            "`{AGGREGATOR}` needs `{ghost}`, which is not a job in {WORKFLOW}; remove it from \
             the needs"
        ));
    }
    if aggregator.get("if").and_then(Value::as_str) != Some("always()") {
        problems.push(format!(
            "`{AGGREGATOR}` lacks `if: always()`; without it, it is skipped when a job fails, \
             and GitHub reads a skipped required check as a pass"
        ));
    }
    if !serde_yaml_ng::to_string(aggregator)?.contains("needs.*.result") {
        problems.push(format!(
            "`{AGGREGATOR}` does not inspect `needs.*.result`; make it fail on any result but \
             `success`"
        ));
    }
    Ok(problems)
}

/// The dependencies of the `ci` recipe, read from its `ci: a b c` line: no
/// recipe if there is no such line, a problem if the line is in a shape this
/// check cannot read.
fn ci_recipes(justfile: &str) -> Result<Vec<&str>, String> {
    let Some(header) = justfile.lines().find(|line| {
        line.strip_prefix("ci")
            .is_some_and(|rest| rest.starts_with([':', ' ']) && !rest.contains(":="))
    }) else {
        return Ok(Vec::new());
    };
    let unreadable = || {
        format!(
            "{JUSTFILE}: ci-job-parity cannot read `{header}`; write the `ci` recipe as \
             `ci: <recipe> <recipe> ...` on one line, with no parameters or arguments"
        )
    };
    let dependencies = header.strip_prefix("ci:").ok_or_else(unreadable)?;
    let recipes: Vec<&str> = dependencies.split_whitespace().collect();
    let plain_name = |recipe: &&str| {
        recipe
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
    };
    if recipes.iter().all(plain_name) {
        Ok(recipes)
    } else {
        Err(unreadable())
    }
}

/// A step that runs a recipe: `just <recipe>` at the start of a line of its
/// `run:`.
struct RecipeStep<'a> {
    recipe: &'a str,
    /// The step's `if:`, or else the job's.
    condition: Option<String>,
    /// The step has a `continue-on-error` other than `false`.
    may_fail: bool,
}

fn recipe_steps(job: &Value) -> Vec<RecipeStep<'_>> {
    let job_condition = job.get("if");
    job.get("steps")
        .and_then(Value::as_sequence)
        .into_iter()
        .flatten()
        .flat_map(|step| {
            let condition = step.get("if").or(job_condition).map(condition_text);
            let may_fail = step
                .get("continue-on-error")
                .is_some_and(|value| *value != Value::Bool(false));
            step.get("run")
                .and_then(Value::as_str)
                .into_iter()
                .flat_map(str::lines)
                .filter_map(|line| line.trim().strip_prefix("just ")?.split_whitespace().next())
                .map(move |recipe| RecipeStep {
                    recipe,
                    condition: condition.clone(),
                    may_fail,
                })
        })
        .collect()
}

/// An `if:` value as written: an expression, or a YAML boolean.
fn condition_text(condition: &Value) -> String {
    match condition {
        Value::String(expression) => expression.clone(),
        other => serde_yaml_ng::to_string(other)
            .map(|text| text.trim().to_owned())
            .unwrap_or_default(),
    }
}

fn needs_of(job: &Value) -> BTreeSet<&str> {
    match job.get("needs") {
        Some(Value::String(one)) => BTreeSet::from([one.as_str()]),
        Some(Value::Sequence(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => BTreeSet::new(),
    }
}

#[cfg(test)]
mod tests {
    //! Each test edits the real Justfile or build.yml and must be caught.

    use super::check_texts;
    use crate::fixture::assert_problem;

    const JUSTFILE: &str = include_str!("../../Justfile");
    const WORKFLOW: &str = include_str!("../../.github/workflows/build.yml");

    /// A copy of `original` with the first `find` replaced, which must be there.
    fn planted(original: &str, find: &str, replace: &str) -> String {
        assert!(original.contains(find), "the plant finds no {find:?}");
        original.replacen(find, replace, 1)
    }

    fn problems(justfile: &str, workflow: &str) -> Vec<String> {
        check_texts(justfile, workflow).unwrap()
    }

    #[test]
    fn real_tree_passes() {
        assert_eq!(problems(JUSTFILE, WORKFLOW), Vec::<String>::new());
    }

    #[test]
    fn recipe_without_a_job() {
        assert_problem(
            &problems(
                JUSTFILE,
                &planted(WORKFLOW, "      - run: just sans-io\n", ""),
            ),
            &["`just sans-io`", "no job", "add a job"],
        );
    }

    #[test]
    fn step_disabled_with_if_false() {
        let workflow = planted(
            WORKFLOW,
            "      - run: just sans-io\n",
            "      - run: just sans-io\n        if: false\n",
        );
        let found = problems(JUSTFILE, &workflow);
        assert_problem(
            &found,
            &[
                "job `sans-io`",
                "`just sans-io`",
                "`if: false`",
                "remove the condition",
            ],
        );
        assert_problem(&found, &["`just sans-io`", "no job"]);
    }

    #[test]
    fn step_that_cannot_fail_its_job() {
        let workflow = planted(
            WORKFLOW,
            "      - run: just sans-io\n",
            "      - run: just sans-io\n        continue-on-error: true\n",
        );
        let found = problems(JUSTFILE, &workflow);
        assert_problem(
            &found,
            &[
                "job `sans-io`",
                "`just sans-io`",
                "`continue-on-error`",
                "remove it",
            ],
        );
        assert_problem(&found, &["`just sans-io`", "no job"]);
    }

    #[test]
    fn job_run_only_on_push() {
        let workflow = planted(
            WORKFLOW,
            "  clippy:\n    name: Clippy\n",
            "  clippy:\n    name: Clippy\n    if: github.event_name == 'push'\n",
        );
        assert_problem(
            &problems(JUSTFILE, &workflow),
            &["job `clippy`", "`if: github.event_name == 'push'`"],
        );
    }

    #[test]
    fn ci_recipe_with_an_argument() {
        let justfile = planted(JUSTFILE, "\nci: fmt-check", "\nci: (fmt-check \"all\")");
        assert_problem(
            &problems(&justfile, WORKFLOW),
            &["Justfile", "cannot read", "`ci: <recipe> <recipe> ...`"],
        );
    }

    #[test]
    fn ci_recipe_continued_on_the_next_line() {
        let justfile = planted(JUSTFILE, "\nci: fmt-check", "\nci: fmt-check \\\n   ");
        assert_problem(&problems(&justfile, WORKFLOW), &["Justfile", "cannot read"]);
    }

    #[test]
    fn ci_recipe_with_a_parameter() {
        let justfile = planted(JUSTFILE, "\nci: fmt-check", "\nci target: fmt-check");
        assert_problem(&problems(&justfile, WORKFLOW), &["Justfile", "cannot read"]);
    }

    #[test]
    fn job_missing_from_the_aggregator() {
        assert_problem(
            &problems(JUSTFILE, &planted(WORKFLOW, "      - docker\n", "")),
            &["job `docker`", "`ci-success`'s needs"],
        );
    }

    #[test]
    fn aggregator_needing_a_job_that_does_not_exist() {
        let workflow = planted(
            WORKFLOW,
            "      - docker\n",
            "      - docker\n      - lint\n",
        );
        assert_problem(
            &problems(JUSTFILE, &workflow),
            &["`ci-success` needs `lint`", "not a job"],
        );
    }

    #[test]
    fn aggregator_needing_one_job_as_a_string() {
        let needs = "    needs:\n      - fmt-check\n      - clippy\n      - test\n      - crate-rules\n      - sans-io\n      - ci-job-parity\n      - docker\n";
        let workflow = planted(WORKFLOW, needs, "    needs: docker\n");
        let found = problems(JUSTFILE, &workflow);
        assert_problem(&found, &["job `clippy`", "`ci-success`'s needs"]);
        assert!(
            !found.iter().any(|problem| problem.contains("job `docker`")),
            "`needs: docker` was not read: {found:#?}"
        );
    }

    #[test]
    fn job_that_cannot_fail() {
        let workflow = planted(
            WORKFLOW,
            "  clippy:\n    name: Clippy\n",
            "  clippy:\n    name: Clippy\n    continue-on-error: true\n",
        );
        assert_problem(
            &problems(JUSTFILE, &workflow),
            &["job `clippy`", "`continue-on-error: true`"],
        );
    }

    #[test]
    fn aggregator_without_always() {
        assert_problem(
            &problems(JUSTFILE, &planted(WORKFLOW, "    if: always()\n", "")),
            &["`ci-success`", "`if: always()`"],
        );
    }

    #[test]
    fn aggregator_not_reading_the_results() {
        let workflow = planted(WORKFLOW, "needs.*.result", "needs.docker.result");
        assert_problem(
            &problems(JUSTFILE, &workflow),
            &["`ci-success`", "`needs.*.result`"],
        );
    }

    #[test]
    fn missing_ci_recipe() {
        let justfile = planted(JUSTFILE, "\nci:", "\nall:");
        assert_problem(&problems(&justfile, WORKFLOW), &["no `ci:` recipe"]);
    }
}
