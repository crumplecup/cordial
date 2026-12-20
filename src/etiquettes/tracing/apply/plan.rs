//! Plan file-local tracing edits before the caller writes the full transaction.

use std::path::Path;

use crate::PathInclusionFacts;
use crate::config::CordialConfig;
use crate::error::CordialResult;
use crate::ir::WorkspaceIr;
use crate::loader::SourceLoadView;
use crate::source_write::SourceWrite;

use super::super::CallGraphFacts;
use super::super::types::TracingRuleKind;
use super::instrument::{ApplyFile, GapApplyOutcome};
use super::ir::inventory_for_file;
use super::lint_policy::ApplyLintPolicy;
use super::{
    InstrumentApplySummary, InstrumentGap, TracingApplyPolicy, dedupe_gaps,
    resolve_tracing_apply_policy,
};

#[derive(derive_new::new)]
pub(super) struct FilePlanner<'a> {
    project_root: &'a Path,
    source_view: &'a SourceLoadView,
    workspace: &'a WorkspaceIr,
    config: &'a CordialConfig,
    facts: &'a PathInclusionFacts,
    call_graph: &'a CallGraphFacts,
}

impl FilePlanner<'_> {
    #[tracing::instrument(level = "debug", skip(self, file_gaps, summary), err(level = "warn"))]
    #[hotpath::measure]
    pub(super) fn plan_file(
        &self,
        crate_name: &str,
        crate_root: &Path,
        rel_path: &Path,
        mut file_gaps: Vec<InstrumentGap>,
        summary: &mut InstrumentApplySummary,
    ) -> CordialResult<Option<(SourceWrite, Vec<InstrumentGap>)>> {
        let path = crate_root.join(rel_path);
        let controls = ApplyLintPolicy::new(
            self.config,
            crate::LintLocation::new(self.project_root, Some(crate_root), crate_name, Some(&path)),
        );
        if !path.is_file() {
            tracing::warn!(
                path = %path.display(),
                crate_name = %crate_name,
                "checklist path does not exist"
            );
            summary.unresolved += file_gaps.len();
            return Ok(None);
        }

        let Some(inventory) = inventory_for_file(
            self.workspace,
            self.source_view,
            crate_name,
            &path,
            rel_path,
        )?
        else {
            summary.unresolved += file_gaps.len();
            return Ok(None);
        };
        let mut edit = ApplyFile::new(inventory);
        if !edit.matches_disk()? {
            return Err(crate::CordialError::stale_source_snapshot(&path));
        }
        if edit.mixed_line_endings() {
            tracing::warn!(path = %path.display(), "mixed line endings require a byte-preserving edit path");
            summary.unresolved += file_gaps.len();
            return Ok(None);
        }
        let never_instrument = self.call_graph.never_instrument(crate_name);
        dedupe_gaps(&mut file_gaps);
        file_gaps.sort_by_key(|right| std::cmp::Reverse(right.line()));
        let policy = resolve_tracing_apply_policy(
            crate_name,
            &path,
            crate_root,
            self.config.tracing(),
            self.facts,
        );
        if policy == TracingApplyPolicy::Skip {
            tracing::info!(
                path = %path.display(),
                crate_name = %crate_name,
                "skip-policy file: apply strips existing #[instrument], never writes one"
            );
        }

        let mut file_changed = false;
        let mut needs_import = false;
        let mut file_applied = Vec::new();
        for gap in file_gaps {
            let strip = never_instrument.contains(gap.qualified_name())
                || policy == TracingApplyPolicy::Skip;
            let strip_kind = if never_instrument.contains(gap.qualified_name()) {
                TracingRuleKind::ProofInstrument
            } else {
                TracingRuleKind::SkipInstrument
            };
            let outcome = if strip && !controls.enabled(strip_kind) {
                GapApplyOutcome::SkippedPolicy
            } else if strip {
                // Proof/skip-only functions may intentionally have no recipe.
                // Without a located annotation there is no authorized edit.
                edit.strip(&gap)
            } else if let Some(outcome) = edit.apply(&gap, &policy, &controls)? {
                if outcome == GapApplyOutcome::Applied {
                    needs_import |= edit.needs_import(&gap, &policy);
                }
                outcome
            } else {
                tracing::warn!(
                    path = %gap.rel_path().display(),
                    line = gap.line(),
                    qualified_name = %gap.qualified_name(),
                    "no classified recipe for checklist item"
                );
                GapApplyOutcome::Unresolved
            };
            match outcome {
                GapApplyOutcome::Applied => {
                    summary.changed_functions += 1;
                    file_changed = true;
                    file_applied.push(gap);
                }
                GapApplyOutcome::AlreadyInstrumented => summary.skipped_existing += 1,
                GapApplyOutcome::Unresolved => summary.unresolved += 1,
                GapApplyOutcome::SkippedPolicy => summary.skipped_policy += 1,
            }
        }

        if file_changed {
            let write = edit.finish(needs_import)?;
            summary.changed_files += 1;
            return Ok(Some((write, file_applied)));
        }
        Ok(None)
    }
}
