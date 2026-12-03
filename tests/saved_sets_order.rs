//! What is saved is written the same way when it is equal: a number for a value is taken from what it is written as.

use ra_ap_cfg::CfgOptions;
use ra_ap_hir::Symbol;

fn options(names: impl Iterator<Item = usize>) -> CfgOptions {
    let mut options = CfgOptions::default();
    for name in names {
        options.insert_atom(Symbol::intern(&format!("atom_{name}")));
    }
    options
}

#[test]
#[tracing::instrument(level = "debug")]
fn equal_cfg_options_are_written_the_same() -> Result<(), rmp_serde::encode::Error> {
    let forward = options(0..200);
    let backward = options((0..200).rev());
    assert!(forward == backward);
    assert!(!forward.get_cfg_keys().eq(backward.get_cfg_keys()), "not vacuous: the sets give their atoms in different orders");
    assert_eq!(rmp_serde::to_vec(&forward)?, rmp_serde::to_vec(&backward)?);
    Ok(())
}
