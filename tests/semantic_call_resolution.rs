//! Resolution states preserve applicable evidence and reject contradictory payloads.

use cordial::{SemanticCall, SemanticCallResolution, SemanticCallTarget, SemanticReturnContract};
use serde_json::{Value, json};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn call(resolution: Value) -> Value {
    json!({"origin": {"Written": {"start": 2, "end": 7}}, "resolution": resolution})
}

#[test]
fn function_identity_and_output_survive_unavailable_callee_details() -> Result {
    let complete: SemanticCall = serde_json::from_value(call(json!({"Function": {
        "definition": 19,
        "callee": {"name": "read", "krate": "library", "path": "library::read"},
        "output": {"Result": {"definition": 23, "success": "Unit", "error": "Unknown"}}
    }})))?;
    let mut identity_only = serde_json::to_value(&complete)?;
    let mut evidence = identity_only["resolution"]["Function"].take();
    evidence
        .as_object_mut()
        .ok_or("function evidence")?
        .remove("callee");
    identity_only["resolution"] = json!({"FunctionWithoutCallee": evidence});
    let identity_only: SemanticCall = serde_json::from_value(identity_only)?;
    assert!(matches!(
        identity_only.resolution(),
        SemanticCallResolution::FunctionWithoutCallee { .. }
    ));
    assert_eq!(identity_only.target(), complete.target());
    assert!(matches!(
        identity_only.target(),
        SemanticCallTarget::Function(_)
    ));
    assert_eq!(identity_only.output(), complete.output());
    assert!(complete.callee().is_some());
    assert!(identity_only.callee().is_none());
    let bytes = rmp_serde::to_vec(&identity_only)?;
    assert_eq!(
        rmp_serde::from_slice::<SemanticCall>(&bytes)?,
        identity_only
    );
    Ok(())
}

#[test]
fn other_callables_keep_outputs_and_unresolved_calls_have_no_evidence() -> Result {
    let callable: SemanticCall = serde_json::from_value(call(json!({"OtherCallable": {
        "output": {"Other": {"Scalar": "u32"}}
    }})))?;
    assert_eq!(callable.target(), SemanticCallTarget::OtherCallable);
    assert!(matches!(
        callable.output(),
        SemanticReturnContract::Other(_)
    ));
    assert!(callable.callee().is_none());
    let unresolved: SemanticCall = serde_json::from_value(call(json!("Unresolved")))?;
    assert_eq!(unresolved.target(), SemanticCallTarget::Unresolved);
    assert_eq!(unresolved.output(), &SemanticReturnContract::Unavailable);
    assert!(unresolved.callee().is_none());
    Ok(())
}

#[test]
fn contradictory_or_split_resolution_evidence_is_rejected() {
    for resolution in [
        json!({"Function": {"definition": 19, "output": "Unavailable"}}),
        json!({"FunctionWithoutCallee": {"definition": 19, "output": "Unavailable", "callee": null}}),
        json!({"OtherCallable": {"output": "Unavailable", "definition": 19}}),
        json!({"OtherCallable": {"output": "Unavailable", "callee": {"name": "read", "krate": null, "path": "read"}}}),
        json!({"Unresolved": {"output": {"Other": "Unit"}}}),
    ] {
        assert!(
            serde_json::from_value::<SemanticCall>(call(resolution.clone())).is_err(),
            "{resolution}"
        );
    }
    let mut split = call(json!("Unresolved"));
    split
        .as_object_mut()
        .expect("call object")
        .remove("resolution");
    split["target"] = json!({"Function": 19});
    split["output"] = json!("Unavailable");
    split["callee"] = json!(null);
    assert!(serde_json::from_value::<SemanticCall>(split).is_err());
}
