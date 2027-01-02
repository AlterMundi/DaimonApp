//! Atomically decide retained handoffs without starting a model to evaluate them.
use super::*;

/// Gateway's own result for a request that ended without a helper answer:
/// origin, status, detail and canonical result id.
pub(super) fn gateway_result(
    request: &SessionRequest,
) -> Option<(&'static str, &'static str, &'static str, Option<Uuid>)> {
    if let Some(quota) = &request.quota_return {
        return Some((
            "gateway_quota",
            "provider_quota",
            if quota.before_work {
                "Provider quota reached in the target topic: nothing was answered. Ask again later."
            } else {
                "The target topic stopped at its provider quota. Any work it did is unconfirmed and there is no final result; check before asking again."
            },
            Some(quota.result_id),
        ));
    }
    let hold = request.hold.as_ref()?;
    match hold.phase {
        HoldPhase::Expired => Some((
            "gateway_hold",
            "hold_expired",
            "The start condition was still pending when the hold expired.",
            hold.result_id,
        )),
        HoldPhase::Canceled => Some((
            "gateway_hold",
            "hold_canceled",
            "The hold was canceled before native submission.",
            hold.result_id,
        )),
        _ => None,
    }
}

/// An operator decision is structured Gateway evidence. It does not impersonate
/// an adapter or invent a native turn/result.
pub(super) fn return_allowed_on(
    conn: &Connection,
    request: &SessionRequest,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    let Some((origin, status, _, result)) = gateway_result(request) else {
        return Ok(false);
    };
    if author["result_origin"] != origin
        || author["result_status"] != status
        || author["canonical_result"] != json!(result)
        || request.return_instruction.as_deref() != Some(input.id.as_str())
        || request.caller != input.target
        || input.admission_epoch.as_deref() != Some(request.epoch.as_str())
        || current_epoch(conn, request.human)? != request.epoch
    {
        return Ok(false);
    }
    let parent = instruction_on(conn, &request.parent_instruction, request.human)?;
    Ok(bound_accepted_original_turn_on(conn, &parent)?
        && !super::super::stopping::fenced_on(conn, parent.target)?
        && !super::super::maintenance_writer_held_on(conn, parent.target)?)
}
