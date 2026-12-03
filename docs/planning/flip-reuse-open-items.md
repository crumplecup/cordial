# Cfg contexts as flips: open items

The running list for flip reuse, kept results and their save. An item closes with a minimal repro that failed first, and is then
removed from here. Wrong answers come before repeated work.

## Possible wrong answers (not yet reproduced)

1. **Derive helpers an expansion inherits.** A taken module brings the helpers of its items that have derives. An item an attribute macro made
   from one with helpers, with no derive of its own, is not looked up. Not reproduced.
2. **Reads outside salsa.** A kept result is matched by what it read through salsa. A query that depends on a process table (the last map
   of a crate, for one) has not been audited.

## Kept results

3. **A save costs the whole state, not its diff.** Verification walks only what is not current, and the table of sets is taken when no set is new.
   What is left on a specimen, where a write is 0.3 to 0.9 s and a restore 3 s:
   - Interned ids have no chunk reuse: one new value encodes the whole ingredient again (`MacroCallId`, `FunctionId`, `ImplId`,
     `SyntaxContextImpl`, some 0.4 s in a save that added a few).
   - One new set writes the whole table of its ingredient again (0.25 s for the trait impls).
17. **Tests load the real sysroot.** `cargo_config` always discovers it, so each whole run of a test restores and saves the state of
   `core`, `alloc` and `std`; analysing the specimen is under 1 s of an 18 s test of two runs. A small sysroot for tests would remove
   most of that.
4. **Cleanup.** At exit, or sooner under storage pressure: first what can never match again, then what has been idle longest.
5. **Chunk shortcut.** A chunk that holds kept results is hashed on every save before it is linked; a memo chunk is taken unread.
6. **Settling.** Only what a flip computes is kept. Undoing an edit in the ordinary build computes again.

## Repeated work

7. **Macro stamps are parsed for.** A file that defines a macro is parsed on each flip in to compare its stamp, which is not saved.
8. **Trait impl keys have no describer.** A result that read an impl's key is not matched.
9. **The root of each map is walked on every flip in.**
16. **A module that defines macros and has derive calls is still walked**, which keeping their helpers may make unnecessary.
10. **Item trees, ast ids and parses of real files are not saved**, nor is `extract_file`.
11. **`places_in` and `observability_file`** run in a flip pass that changes nothing.
12. **A dependency that exists only in a flip** and has nothing kept for it refuses what read it.
13. **The registry dump runs cargo** on any change of a token.
14. **Memos computed in a process are encoded again at its next save.**
15. **What only the flip declares is counted for a log line** in every context.
