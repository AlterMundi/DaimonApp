# Attention transfer fixtures (#1823 P6b)

The contract between the old engine's inventory export
(`src/store/heartbeat/transfer.rs`) and the new core's import
(`modules/attention/src/transfer.rs`, its inbox member in
`modules/attention/src/inbox.rs`). Both test suites read these files:

- `report.json`: a report as a host producer writes it.
- `old-export.json`: what the old engine exports for it, as
  `daimon.attention-inventory/v2`: the report's items with the module's
  own significant revision, a batch with no known outcome whole, and the
  inbox source `tribe` with its member (cursor, passed self-authored and
  excluded originals, and each open original with its page item, handling
  and reply). `CONVERSATION`, `BINDING`, `H`, `S`, `opened_at` and
  `settled_at` are normalized by the tests. The module's test imports it,
  verifies it clean and checks that its own projection of `report.json`
  offers nothing again.

Change both sides together. `ATTENTION_FIXTURE_WRITE=1 cargo test
--no-default-features -p telecodex the_export_is_the_shared_v2_fixture`
rewrites `old-export.json` from the old engine; then run the module's test
(`cargo test -p daimon-attention --test transfer`) before committing it.
