//! The identity codec must retain existing saved keys without inventing source provenance.

#[path = "../src/loader/database/item_key/descriptor.rs"]
mod descriptor;

use descriptor::{Descriptor, Origin, Site, SiteRoute};
use miette::{IntoDiagnostic, Result};

#[test]
fn stored_strings_keep_their_encoding_and_recover_structured_provenance() -> Result<()> {
    let mut descriptions = vec![
        "1|real|mod m/fn run||||/project/a|b.rs".to_owned(),
        "1|virtual|fn run||||/virtual.rs".to_owned(),
        "1|gated|fn proof||||/project/lib.rs".to_owned(),
        "1|real|call make|9,42|||/project/lib.rs".to_owned(),
        "1|real|struct S||Clone::clone||/project/lib.rs".to_owned(),
        "1|real|call make|9,42|Clone::clone|/project/lib.rs|/project/shared.rs".to_owned(),
        "crate|/project/a|b.rs".to_owned(),
        "file|real|/project/a|b.rs".to_owned(),
        "file|virtual|/virtual.rs".to_owned(),
        "volatile|process|definition".to_owned(),
        String::new(),
    ];
    for kind in 2..=8 {
        descriptions.push(format!("{kind}|real|an item||||/project/lib.rs"));
    }
    for text in descriptions {
        let value = Descriptor::from(text.clone());
        assert_eq!(value.text(), text);
        // Compare against the old type's bytes, rather than just testing a new
        // encoder against its own decoder. Native interned fields and portable
        // dictionaries have both used these string representations.
        let old = rmp_serde::to_vec(&text).into_diagnostic()?;
        assert_eq!(rmp_serde::to_vec(&value).into_diagnostic()?, old);
        assert_eq!(
            rmp_serde::from_slice::<Descriptor>(&old).into_diagnostic()?,
            value
        );
        let old_json = serde_json::to_vec(&text).into_diagnostic()?;
        assert_eq!(serde_json::to_vec(&value).into_diagnostic()?, old_json);
        assert_eq!(
            serde_json::from_slice::<Descriptor>(&old_json).into_diagnostic()?,
            value
        );
    }
    assert!(matches!(
        Descriptor::from("1|real|call make|9,42|||/project/lib.rs".to_owned()),
        Descriptor::Item(Site { origin: Origin::Expanded { first: 9, rest }, .. }) if rest == [42]
    ));
    assert!(matches!(
        Descriptor::from("1|gated|fn proof||||/project/lib.rs".to_owned()),
        Descriptor::Item(Site {
            route: SiteRoute::Gated,
            origin: Origin::Written,
            ..
        })
    ));
    Ok(())
}

#[test]
fn malformed_or_noncanonical_keys_remain_unresolved_and_distinct() {
    for text in [
        "9|real|fn run||||/project/lib.rs",
        "01|real|fn run||||/project/lib.rs",
        "1|unknown|fn run||||/project/lib.rs",
        "1|real|fn run|09|||/project/lib.rs",
        "1|real|fn run|4294967296|||/project/lib.rs",
        "1|real|fn run|2,,3|||/project/lib.rs",
        "1|real|fn run|2|missing fields",
        "file|unknown|/project/lib.rs",
    ] {
        let value = Descriptor::from(text.to_owned());
        assert!(matches!(&value, Descriptor::Unresolved(_)), "{text}");
        assert_eq!(
            value.text(),
            text,
            "a failed decode must not normalize into another key"
        );
    }
}

#[test]
fn derivation_retains_expansion_ancestry_and_identity_distinctions() {
    let origin = Origin::expanded(vec![9, 42]).derived("Clone::clone".to_owned());
    assert_eq!(
        origin,
        Origin::Derived {
            member: "Clone::clone".to_owned(),
            chain: vec![9, 42]
        }
    );
    assert_eq!(Origin::expanded(Vec::new()), Origin::Written);
    let descriptions = [
        "1|real|fn run||||/project/lib.rs",
        "1|gated|fn run||||/project/lib.rs",
        "1|virtual|fn run||||/project/lib.rs",
        "1|real|fn run|9|||/project/lib.rs",
        "1|real|fn run|10|||/project/lib.rs",
        "1|real|fn run|9|Clone::clone||/project/lib.rs",
        "1|real|fn run|9|Clone::clone|/project/test.rs|/project/lib.rs",
    ];
    let distinct: std::collections::HashSet<_> = descriptions
        .into_iter()
        .map(|text| Descriptor::from(text.to_owned()))
        .collect();
    assert_eq!(distinct.len(), descriptions.len());
}
