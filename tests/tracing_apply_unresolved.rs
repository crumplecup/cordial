//! Unavailable macro identity must not authorize an instrumentation edit.
#![cfg(feature = "tracing")]

use miette::{IntoDiagnostic, Result};

#[path = "support/tracing_apply_checklist.rs"]
mod tracing_apply_checklist;
#[path = "support/tracing_apply_crate.rs"]
mod tracing_apply_crate;

use tracing_apply_crate::{checklist_for, write_apply_fixture};

#[test]
fn legacy_attribute_identity_stays_unknown_until_reprojected() -> Result<()> {
    let mut encoded = serde_json::json!({
        "path": "observe", "meta": "observe", "range": null,
        "instrument": false, "instrument_syntax": null
    });
    let legacy: cordial::SourceAttribute =
        serde_json::from_value(encoded.clone()).into_diagnostic()?;
    assert!(legacy.instrument_unresolved());
    let restored: cordial::SourceAttribute =
        serde_json::from_value(serde_json::to_value(legacy).into_diagnostic()?)
            .into_diagnostic()?;
    assert!(restored.instrument_unresolved());

    encoded["instrument_unresolved"] = serde_json::json!(false);
    let resolved: cordial::SourceAttribute = serde_json::from_value(encoded).into_diagnostic()?;
    assert!(!resolved.instrument_unresolved());
    assert!(!resolved.instrument());
    Ok(())
}

#[test]
fn an_unresolved_alias_is_not_permission_to_insert_another_instrument() -> Result<()> {
    apply_unresolved_alias(None)
}

#[test]
fn skip_policy_does_not_claim_an_unresolved_alias_was_removed() -> Result<()> {
    apply_unresolved_alias(Some("[tracing]\napply_skip_crates = [\"fixture_crate\"]\n"))
}

fn apply_unresolved_alias(config: Option<&str>) -> Result<()> {
    cordial::init_tracing();
    let source =
        "use tracing::instrument as observe;\n#[cfg(any())]\n#[observe]\npub fn guarded() {}\n";
    let fixture = write_apply_fixture(source, &checklist_for(&[("guarded", 4)]))?;
    if let Some(config) = config {
        std::fs::write(fixture.workspace.join("cordial.toml"), config).into_diagnostic()?;
    }
    let summary = cordial::run_tracing_instrument_apply(
        &fixture.workspace,
        &fixture.checklist,
        Some("fixture_crate"),
        false,
    )
    .into_diagnostic()?;
    assert_eq!(summary.changed_functions(), 0, "{summary:?}");
    if config.is_some() {
        // Skip policy intentionally omits recipes with no known instrument.
        // This is a policy skip, not an applied edit or a resolved checklist gap.
        assert_eq!(summary.skipped_policy(), 1, "{summary:?}");
    } else {
        assert_eq!(summary.unresolved(), 1, "{summary:?}");
    }
    assert!(summary.applied_gaps().is_empty(), "{summary:?}");
    assert_eq!(
        std::fs::read_to_string(&fixture.src).into_diagnostic()?,
        source
    );
    Ok(())
}
