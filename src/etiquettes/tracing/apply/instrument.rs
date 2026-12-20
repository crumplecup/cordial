//! Insert or rewrite `#[instrument]` from a classified recipe.

use tracing::instrument;

use crate::error::{CordialError, CordialResult};

use super::super::types::InstrumentRecipe;
use super::super::types::TracingRuleKind;
use super::InstrumentGap;
use super::ir::ApplyInventory;
use super::lint_policy::ApplyLintPolicy;
use super::verifier_policy::{TracingApplyPolicy, gate_attr, gate_predicate};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GapApplyOutcome {
    Applied,
    AlreadyInstrumented,
    Unresolved,
    /// Left untouched on purpose: the real verifier toolchain for every
    /// crate that compiles this file can't tolerate `#[instrument]` at
    /// all, gated or not (see [`TracingApplyPolicy::Skip`]). The
    /// checklist item stays open when there was nothing to strip.
    SkippedPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InstrumentAttrStyle {
    Short,
    Path,
    CratePath,
}

/// A recipe read from the function inventory in the shared IR.
#[derive(Debug, derive_new::new, derive_getters::Getters)]
pub(super) struct ApplyRecipeRecord {
    qualified_name: String,
    file: String,
    #[getter(copy)]
    line: u32,
    recipe: InstrumentRecipe,
    attributes: Vec<crate::ir::SourceAttribute>,
}

/// Edits and locations stay with the source snapshot that authorized them.
pub(super) struct ApplyFile {
    inventory: ApplyInventory,
    lines: Vec<String>,
    style: InstrumentAttrStyle,
}

impl ApplyFile {
    #[instrument(level = "debug", skip(inventory))]
    pub(super) fn new(inventory: ApplyInventory) -> Self {
        let lines: Vec<_> = inventory
            .source()
            .source()
            .lines()
            .map(str::to_owned)
            .collect();
        let style = attr_style(&lines);
        Self {
            inventory,
            lines,
            style,
        }
    }

    #[instrument(level = "debug", skip(self), err(level = "warn"))]
    pub(super) fn matches_disk(&self) -> CordialResult<bool> {
        self.inventory.source().matches_disk()
    }

    #[instrument(level = "trace", skip(self))]
    pub(super) fn mixed_line_endings(&self) -> bool {
        let source = self.inventory.source().source();
        let crlf = source.matches("\r\n").count();
        crlf > 0 && crlf != source.bytes().filter(|byte| *byte == b'\n').count()
    }

    #[instrument(level = "trace", skip(self, gap, policy))]
    pub(super) fn needs_import(&self, gap: &InstrumentGap, policy: &TracingApplyPolicy) -> bool {
        self.style == InstrumentAttrStyle::Short
            && *policy == TracingApplyPolicy::Bare
            && recipe_for_gap(self.inventory.records(), gap)
                .is_some_and(|record| !record.attributes().iter().any(|attr| attr.instrument()))
    }

    #[instrument(level = "debug", skip(self, gap))]
    pub(super) fn strip(&mut self, gap: &InstrumentGap) -> GapApplyOutcome {
        recipe_for_gap(self.inventory.records(), gap)
            .map_or(GapApplyOutcome::SkippedPolicy, |record| {
                strip_instrument(&mut self.lines, self.inventory.source().source(), record)
            })
    }

    #[instrument(
        level = "debug",
        skip(self, gap, policy, controls),
        err(level = "warn")
    )]
    pub(super) fn apply(
        &mut self,
        gap: &InstrumentGap,
        policy: &TracingApplyPolicy,
        controls: &ApplyLintPolicy<'_>,
    ) -> CordialResult<Option<GapApplyOutcome>> {
        let Some(record) = recipe_for_gap(self.inventory.records(), gap) else {
            return Ok(None);
        };
        apply_gap(
            &mut self.lines,
            self.inventory.source().source(),
            gap,
            record,
            self.style,
            policy,
            controls,
        )
        .map(Some)
    }

    #[instrument(level = "debug", skip(self), err(level = "warn"))]
    pub(super) fn finish(
        mut self,
        needs_import: bool,
    ) -> CordialResult<crate::source_write::SourceWrite> {
        if needs_import {
            self.lines = ensure_use_instrument(self.lines);
        }
        let source = self.inventory.source().source();
        let newline = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let mut replacement = self.lines.join(newline);
        if source.ends_with('\n') {
            replacement.push_str(newline);
        }
        if let Some(error) =
            ra_ap_syntax::SourceFile::parse(&replacement, ra_ap_syntax::Edition::CURRENT)
                .errors()
                .first()
        {
            return Err(CordialError::rust_parse(
                self.inventory.source().path().display().to_string(),
                error.clone(),
            ));
        }
        Ok(crate::source_write::SourceWrite::new(
            self.inventory.source().path().to_path_buf(),
            source.to_owned(),
            replacement,
        ))
    }
}

#[instrument(level = "debug")]
#[hotpath::measure]
pub(super) fn attr_style(lines: &[String]) -> InstrumentAttrStyle {
    if file_declares_mod(lines, "tracing") {
        InstrumentAttrStyle::CratePath
    } else if file_declares_mod(lines, "instrument") {
        InstrumentAttrStyle::Path
    } else {
        InstrumentAttrStyle::Short
    }
}

#[instrument(
    level = "debug",
    skip(lines, source, gap, record, style, policy, controls),
    err(level = "warn")
)]
#[hotpath::measure]
fn apply_gap(
    lines: &mut Vec<String>,
    source: &str,
    gap: &InstrumentGap,
    record: &ApplyRecipeRecord,
    style: InstrumentAttrStyle,
    policy: &TracingApplyPolicy,
    controls: &ApplyLintPolicy<'_>,
) -> CordialResult<GapApplyOutcome> {
    let recipe = record.recipe();
    let existing: Vec<_> = record
        .attributes()
        .iter()
        .filter(|attr| attr.instrument())
        .collect();
    if !existing.is_empty() {
        return Ok(match existing.as_slice() {
            [attr] => super::preserve::repair(lines, source, attr, recipe, policy, controls),
            _ => GapApplyOutcome::Unresolved,
        });
    }
    if !controls.enabled(TracingRuleKind::MissingInstrument) {
        return Ok(GapApplyOutcome::SkippedPolicy);
    }
    let Some(fn_idx) = find_fn_line(lines, gap.line(), gap.qualified_name()) else {
        tracing::warn!(
            path = %gap.rel_path().display(),
            line = gap.line(),
            qualified_name = %gap.qualified_name(),
            "no fn near checklist line"
        );
        return Ok(GapApplyOutcome::Unresolved);
    };

    // Skip is not a write policy: the caller strips via `strip_instrument`.
    // Returning an error keeps control in that decision chain instead of aborting.
    let attr = match policy {
        TracingApplyPolicy::Bare => recipe_attr(recipe, style),
        TracingApplyPolicy::Gated(cfgs) => {
            // Always fully qualified (`tracing::instrument`, or
            // `::tracing::instrument` when `tracing` itself is
            // shadowed), never the short form -- a gated function is
            // often nested inside an outer `#[cfg(<verifier>)]` item
            // (a real Kani proof harness/contract wrapper, say), so
            // it's never reachable under an ordinary build at all;
            // relying on a plain `use tracing::instrument;` for it
            // would make that import `unused_imports`-flagged in any
            // file where nothing else needs the short form. The
            // qualified form never depends on that import existing.
            let qualified = if style == InstrumentAttrStyle::CratePath {
                recipe.as_crate_path_attribute()
            } else {
                recipe.as_path_attribute()
            };
            gate_attr(&qualified, &gate_predicate(cfgs))
        }
        TracingApplyPolicy::Skip => {
            return Err(CordialError::apply_gap_write_only());
        }
    };
    if let Some((start, end)) = instrument_attr_range(lines, fn_idx) {
        if attrs_match_recipe(&lines[start..=end], &attr) {
            return Ok(GapApplyOutcome::AlreadyInstrumented);
        }
        // Existing syntax without shared evidence is not permission to replace it.
        return Ok(GapApplyOutcome::Unresolved);
    }

    let attr_indices = collect_attr_indices(lines, fn_idx);
    let indent = leading_indent(&lines[fn_idx]);
    let indent = attr_indices
        .first()
        .map(|idx| leading_indent(&lines[*idx]))
        .unwrap_or(indent);
    let insert_at = insert_after_track_caller(lines, &attr_indices).unwrap_or(fn_idx);
    lines.insert(insert_at, format!("{indent}{attr}"));
    Ok(GapApplyOutcome::Applied)
}

/// Remove an existing `#[instrument]` / `#[cfg_attr(.., instrument)]` from
/// `gap` — attenuation for proof-only functions and skip-policy files.
#[instrument(level = "debug", skip(lines, source, record))]
#[hotpath::measure]
fn strip_instrument(
    lines: &mut Vec<String>,
    source: &str,
    record: &ApplyRecipeRecord,
) -> GapApplyOutcome {
    let attributes: Vec<_> = record
        .attributes()
        .iter()
        .filter(|attr| attr.instrument())
        .collect();
    match attributes.as_slice() {
        [] => GapApplyOutcome::SkippedPolicy,
        [attribute] => super::preserve::strip(lines, source, attribute),
        _ => GapApplyOutcome::Unresolved,
    }
}

#[instrument(level = "debug", skip(recipe, style))]
#[hotpath::measure]
fn recipe_attr(recipe: &InstrumentRecipe, style: InstrumentAttrStyle) -> String {
    match style {
        InstrumentAttrStyle::Short => recipe.as_attribute(),
        InstrumentAttrStyle::Path => recipe.as_path_attribute(),
        InstrumentAttrStyle::CratePath => recipe.as_crate_path_attribute(),
    }
}

#[instrument(level = "debug", skip(records, gap))]
#[hotpath::measure]
fn recipe_for_gap<'a>(
    records: &'a [ApplyRecipeRecord],
    gap: &InstrumentGap,
) -> Option<&'a ApplyRecipeRecord> {
    let rel = gap.rel_path().to_string_lossy().replace('\\', "/");
    let named: Vec<_> = records
        .iter()
        .filter(|record| record.qualified_name() == gap.qualified_name())
        .collect();
    let matching: Vec<_> = named
        .iter()
        .copied()
        .filter(|record| file_matches(record.file(), &rel))
        .collect();
    match matching.as_slice() {
        [record] => return Some(record),
        [] => {}
        _ => {
            let exact: Vec<_> = matching
                .into_iter()
                .filter(|record| record.line() == gap.line())
                .collect();
            return match exact.as_slice() {
                [record] => Some(*record),
                _ => None,
            };
        }
    }

    let local = local_fn_name(gap.qualified_name());
    let local_matches: Vec<_> = records
        .iter()
        .filter(|record| {
            local_fn_name(record.qualified_name()) == local && file_matches(record.file(), &rel)
        })
        .filter(|record| record.line().abs_diff(gap.line()) <= 24)
        .collect();
    match local_matches.as_slice() {
        [record] => Some(*record),
        _ => None,
    }
}

#[instrument(level = "debug")]
#[hotpath::measure]
pub(super) fn file_matches(record_file: &str, gap_file: &str) -> bool {
    record_file == gap_file || record_file.ends_with(gap_file) || gap_file.ends_with(record_file)
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn find_fn_line(lines: &[String], target_line: u32, qualified_name: &str) -> Option<usize> {
    let idx = target_line.saturating_sub(1) as usize;
    let expected_name = local_fn_name(qualified_name);

    let mut named: Vec<(usize, usize)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim().starts_with("//") {
            continue;
        }
        let Some(name) = extract_fn_name(line) else {
            continue;
        };
        if name != expected_name {
            continue;
        }
        named.push((i.abs_diff(idx), i));
    }
    named.sort_by_key(|candidate| candidate.0);
    named.first().map(|candidate| candidate.1)
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn local_fn_name(qualified_name: &str) -> &str {
    qualified_name.rsplit("::").next().unwrap_or(qualified_name)
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn extract_fn_name(line: &str) -> Option<&str> {
    let fn_idx = line.find("fn ")?;
    let rest = &line[fn_idx + 3..];
    let end = rest.find(['(', '<']).unwrap_or(rest.len());
    let name = rest[..end].trim();
    if name.is_empty()
        || !name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
    {
        return None;
    }
    Some(name)
}

/// Net `)`/`]` minus `(`/`[` on one line -- positive means the line closes
/// more delimiters than it opens (a mid/tail continuation line of a
/// multi-line attribute, e.g. `not(kani),` or the trailing `)]`).
#[instrument(level = "trace", ret)]
fn closes_minus_opens(line: &str) -> i32 {
    let mut delta = 0i32;
    for ch in line.chars() {
        match ch {
            '(' | '[' => delta -= 1,
            ')' | ']' => delta += 1,
            _ => {}
        }
    }
    delta
}

/// Every line spanned by the attribute block directly above `fn_idx`,
/// including every physical line of a multi-line `#[cfg_attr(\n  ...,\n
/// ...\n)]` (bracket-depth aware, not just lines literally starting with
/// `#[` -- a continuation line like `not(kani),` or the attribute's own
/// `tracing::instrument(...)` payload line never does).
#[instrument(level = "debug")]
#[hotpath::measure]
fn collect_attr_indices(lines: &[String], fn_idx: usize) -> Vec<usize> {
    let mut indices = Vec::new();
    let mut i = fn_idx;
    let mut pending: i32 = 0;
    while i > 0 {
        i -= 1;
        let stripped = lines[i].trim();
        let delta = closes_minus_opens(stripped);
        if pending > 0 {
            // Still inside an unmatched multi-line attribute opened
            // (in file order) below this line.
            indices.insert(0, i);
            pending += delta;
            continue;
        }
        if stripped.starts_with("#[") {
            indices.insert(0, i);
            pending += delta;
            continue;
        }
        if stripped.is_empty() || stripped.starts_with("///") || stripped.starts_with("//") {
            continue;
        }
        if delta > 0 {
            // A closing-only tail line (e.g. bare `)]`) that doesn't itself
            // start with `#[` belongs to the attribute above it, but only if
            // such an attribute exists. The `];` ending a `const` array closes
            // brackets too and is not an attribute.
            let Some(opening) = attribute_opening(lines, i, delta) else {
                break;
            };
            indices.splice(0..0, opening..=i);
            i = opening;
            continue;
        }
        break;
    }
    indices
}

/// The line of the `#[` that opens the attribute whose tail is line `tail`,
/// found by walking up until the brackets balance. `None` when the walk meets
/// something that cannot be inside an attribute first.
#[instrument(level = "debug")]
#[hotpath::measure]
fn attribute_opening(lines: &[String], tail: usize, tail_delta: i32) -> Option<usize> {
    let mut depth = tail_delta;
    let mut i = tail;
    while i > 0 {
        i -= 1;
        let stripped = lines[i].trim();
        depth += closes_minus_opens(stripped);
        if stripped.starts_with("#[") {
            return (depth <= 0).then_some(i);
        }
        if stripped.is_empty() || stripped.starts_with("//") || depth <= 0 {
            return None;
        }
    }
    None
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn instrument_attr_range(lines: &[String], fn_idx: usize) -> Option<(usize, usize)> {
    let attrs = collect_attr_indices(lines, fn_idx);
    for &start in &attrs {
        if !lines[start].trim_start().starts_with("#[") {
            continue;
        }
        // The block of lines this specific attribute (starting at
        // `start`) owns, out of every attribute line collected above --
        // walk forward accumulating bracket depth until it returns to
        // zero, not just "the next line containing `]`" (a nested `[`
        // inside the attribute's own arguments, e.g. `fields(x = ?v[0])`,
        // would otherwise close too early).
        let mut end = start;
        let mut depth = -closes_minus_opens(lines[start].trim());
        while depth > 0 && end + 1 < fn_idx {
            end += 1;
            depth -= closes_minus_opens(lines[end].trim());
        }
        if depth > 0 {
            continue;
        }
        let block = lines[start..=end].join(" ");
        if !block.contains("instrument") {
            continue;
        }
        return Some((start, end));
    }
    None
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn attrs_match_recipe(attr_lines: &[String], recipe_attr: &str) -> bool {
    normalize_attr(&attr_lines.join(" ")) == normalize_attr(recipe_attr)
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn normalize_attr(text: &str) -> String {
    text.split_whitespace()
        .collect::<String>()
        .replace("#[::tracing::instrument", "#[instrument")
        .replace("#[tracing::instrument", "#[instrument")
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn insert_after_track_caller(lines: &[String], attr_indices: &[usize]) -> Option<usize> {
    for idx in attr_indices.iter().rev() {
        if lines[*idx].contains("track_caller") {
            return Some(idx + 1);
        }
    }
    attr_indices.first().copied()
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn leading_indent(line: &str) -> String {
    line.chars()
        .take_while(|ch| *ch == ' ' || *ch == '\t')
        .collect()
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn file_declares_mod(lines: &[String], name: &str) -> bool {
    lines.iter().any(|line| is_mod_decl(line.trim(), name))
}

#[instrument(level = "trace", ret)]
fn is_mod_decl(stripped: &str, name: &str) -> bool {
    let rest = stripped
        .strip_prefix("pub(crate) ")
        .or_else(|| stripped.strip_prefix("pub(super) "))
        .or_else(|| stripped.strip_prefix("pub "))
        .unwrap_or(stripped);
    rest == format!("mod {name};") || rest.starts_with(&format!("mod {name} {{"))
}

#[instrument(level = "debug")]
#[hotpath::measure]
pub(super) fn ensure_use_instrument(lines: Vec<String>) -> Vec<String> {
    if attr_style(&lines) != InstrumentAttrStyle::Short || tracing_use_includes_instrument(&lines) {
        return lines;
    }

    let mut insert_at = 0usize;
    let mut i = 0usize;
    while i < lines.len() {
        let stripped = lines[i].trim();
        if stripped.starts_with("///") || stripped.starts_with("#[") {
            break;
        }
        if stripped.starts_with("#!")
            || stripped.starts_with("//!")
            || stripped.starts_with("//")
            || stripped.is_empty()
        {
            insert_at = i + 1;
            i += 1;
            continue;
        }
        if stripped.starts_with("use ") {
            while i < lines.len() && !lines[i].contains(';') {
                i += 1;
            }
            insert_at = i + 1;
            i += 1;
            continue;
        }
        break;
    }

    let mut out = lines;
    out.insert(insert_at, "use tracing::instrument;".to_string());
    out
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn tracing_use_includes_instrument(lines: &[String]) -> bool {
    let mut i = 0usize;
    while i < lines.len() {
        let stripped = lines[i].trim();
        if stripped.starts_with("use tracing::") {
            let mut block = stripped.to_string();
            while i < lines.len() && !lines[i].contains(';') {
                i += 1;
                if i < lines.len() {
                    block.push(' ');
                    block.push_str(lines[i].trim());
                }
            }
            if import_names_include_instrument(&block) {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn import_names_include_instrument(block: &str) -> bool {
    if block.contains("use tracing::instrument;") || block.contains("use tracing::instrument as ") {
        return true;
    }
    let Some(start) = block.find('{') else {
        return false;
    };
    let Some(end) = block[start + 1..].find('}') else {
        return false;
    };
    block[start + 1..start + 1 + end]
        .split(',')
        .any(|name| name.trim() == "instrument")
}
