# Apply confuses native normalized text with original file bytes

Status: open. Reproduced in tracing apply during capability integration.

## Failures

Two existing tests in `tests/tracing_apply_existing.rs` fail:

- `apply_preserves_crlf_and_missing_final_newline`
- `apply_rejects_stale_cfg_identity_and_mixed_line_endings`

Both report `source changed after collection` at the initial disk check in
`src/etiquettes/tracing/apply/plan.rs`, even though the test did not change the
file. The second test reaches its mixed-ending case after successfully rejecting
the stale checklist identity. The target completed in 240.57 s: seven passed,
two failed. These assertions remain useful: consistent CRLF should survive an
edit, while mixed endings should remain unchanged and unresolved.

## Diagnosis

`SourceLoadView::source_text` calls `SourceDatabase::captured_text`, which reads
`db.file_text(file).text(&db)` for a VFS input. RA normalizes CRLF to LF before
supplying that text. Native projections hash that normalized text, and
`SourceLoadView::edit_file` correctly checks it against the IR digest.

`SourceEditView::matches_disk` then hashes raw disk bytes and compares them with
the normalized digest. A CRLF file fails that comparison without any concurrent
edit. The original bytes are also needed later: tracing's newline policy examines
`source`, and `SourceWrite` requires an exact original for transaction checks and
rollback. Merely normalizing the disk check would still lose that information.

The same normalized/raw check existed before the snapshot-bound tracing apply
refactor (`a5351cc2`); this is not evidence that unresolved-identity handling
caused the failure. A baseline executable has not been run.

Neighboring RA code confirms the boundary: `crates/vfs/src/line_endings.rs`
defines normalization, and `crates/vfs/src/lib.rs` retains line-ending metadata.
Commit `c26d8ae9f1` explicitly preserves normalized text and line endings through
VFS changes; RA's CLI consumers reapply that policy when writing files. Check
the pinned implementation before depending on newer fork interfaces.

## Preferred solution

Introduce a source edit capability that keeps native text identity and original
disk identity separate and binds them after verifying their correspondence.
Native byte ranges apply to normalized text. The transaction must retain exact
original bytes and render the replacement with the original supported newline
policy. Uniform LF and CRLF can be supported; mixed endings need either a
byte-preserving mapping or an explicit unresolved outcome.

Capture the original byte identity at shared-loader ingestion, where its
association with the native text can be established. Reading the original only
at apply time and accepting normalized equality would miss a newline-only disk
change since collection. Distinct digest types would help prevent the present
accidental comparison of native-text identity with original-byte identity.

Make the edit's finalization method produce `SourceWrite` so callers cannot
accidentally use normalized text as the transaction's original. Audit the other
`SourceEditView` consumers (`crate_attrs` and `internal_error_chain`) at the same
boundary. Their CRLF behavior has not been tested in this investigation.

An alternative is to carry an explicit native-to-original offset map and edit
the original bytes directly. That handles mixed endings but costs more machinery
and must map every location-bearing fact consistently.

## Verification needed

Keep both failing tests. Add a small native normalization/disk identity test,
including Unicode before a located attribute. Preserve rejection of actual
concurrent edits, exact transaction rollback, and the missing-final-newline
contract. Do not make a normalized digest stand in for byte identity.
