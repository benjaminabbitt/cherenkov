//! A directory planned language by language: what `plan` prints and what
//! `run` runs are the same plans, found by one function.

use std::path::Path;

use cherenkov_mutation::operator_set::OperatorSet;
use cherenkov_mutation::profile::Profile;
use cherenkov_run_application::session::ProjectPlan;
use cherenkov_syntax::TreeSitterSyntax;

use crate::selection::{Selection, plan_selected};
use cherenkov_cli::error::CliError;

/// One language's plan of a directory: the sets it was planned with and
/// what they planned.
pub(crate) struct LanguagePlan {
    pub language: String,
    pub sets: Vec<OperatorSet>,
    pub project: ProjectPlan,
}

impl LanguagePlan {
    /// Whether the language has any mutant after the selection: a language
    /// the selection leaves nothing of is not in the run.
    pub fn found(&self) -> bool {
        !self.project.plans.is_empty()
    }
}

/// `dir` planned for each language of `profiles`, in the order of the
/// languages' names. Each is planned with the sets asked for (`operators`)
/// or, when none were, its own default, and kept as `selection` says.
pub(crate) fn plan_by_language(
    dir: &Path,
    syntax: &TreeSitterSyntax,
    profiles: &[Profile],
    operators: Option<&str>,
    selection: &Selection,
) -> Result<Vec<LanguagePlan>, CliError> {
    let mut planned = Vec::new();
    for profile in profiles {
        let language = profile.lang.as_str();
        let sets = crate::operator_sets_for(operators, language)?;
        let project = plan_selected(dir, syntax, std::slice::from_ref(profile), &sets, selection)?;
        planned.push(LanguagePlan {
            language: language.to_string(),
            sets,
            project,
        });
    }
    planned.sort_by(|a, b| a.language.cmp(&b.language));
    Ok(planned)
}

#[cfg(test)]
#[path = "languages.test.rs"]
mod tests;
