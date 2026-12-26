# ADR 0006: Decisions the core plan already makes

Status: accepted (recorded in M2, 2026-12-11)

Each of these is a decision of docs/core-spec.md, recorded here so a later
change supersedes an ADR rather than editing prose (§7.6). Each is enforced
by a core test named in parentheses.

1. There is no default harness; the harness changes only by an attributed
   `select_harness`, which opens a new seeded session (F9; `f9_no_default_harness`,
   `harness_change_keeps_continuity`).
2. No automatic provider fallback: quota is `refused_before_work` or, after
   work, reconciliation (F3, I2; `f3_quota_never_changes_provider`).
3. Stop is per conversation, with a durable goal pause (F4,
   B4; `f4_stop_is_per_conversation`, `continuation_check_and_durable_pause`).
   Amended on 26 December 2026: the person may also pause everything on a host
   for a time that ends by itself (`docs/session-stop.md`). No epoch comes back
   with it.
4. No captured epochs (F1; `f1_no_captured_epoch`).
5. An outcome is written once and a proven fact is never relabeled
   `uncertain` (F10; `outcome_written_once`, `f10_proven_fact_never_relabeled`,
   property tests).
6. Delivery is separate from Result (B2; `delivery_is_separate_from_result`).
7. One steer rule, with the same attempt states as submit (F13, B2;
   `f13_one_steer_rule`, `steer_attempt_states_and_late_ack`).
8. No module on a turn's critical path; the last verified identity binding is
   used and rechecked asynchronously (F11; `f11_module_never_on_the_critical_path`).
9. Every retained record has a bound; reservations end at any terminal phase
   (F12; `f12_bounded_retention`).
10. Human replies before projections on a shared surface budget (F15;
    `f15_replies_before_projections`).
