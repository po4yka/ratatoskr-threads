## 1. The lock key is the service's own

- [x] 1.1 RED: add `another_services_advisory_lock_does_not_block_relations` to `crates/threads-archive/tests/public_resolution.rs`; another session holds every surveyed key of the other services, and the operation must finish within 10 seconds; run only this test and confirm it fails with `Elapsed`, because `ratatoskr-knowledge`'s key `0x7261_7461_736b_7204` is in the list
- [x] 1.2 GREEN: set `RELATION_LOCK` in `crates/threads-archive/src/public_resolution.rs` to `0x7261_7461_7468_7202` and replace the comment with the real guarantee; rerun 1.1 and observe green

## 2. Gate

- [x] 2.1 Run the complete `DEVELOPMENT.md` gate, `cargo deny check`, and `openspec validate separate-relation-lock-key --strict`, and observe green
