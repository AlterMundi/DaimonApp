//! Handoffs start work in their first turn. Earlier releases could retain a
//! preliminary acknowledgement; its original still resumes once with this
//! work framing in the same native session.

pub(super) fn work_prompt(packet: &str) -> String {
    format!(
        "[Gateway: handoff work]\n\
         Proceed with the original request below. Resolve ordinary uncertainties from the available context, \
         and consult the requesting session or the relevant collaborator through existing authorized channels when needed. \
         Keep working on independent parts within scope. If an essential prerequisite remains missing, \
         explain precisely what is blocked and what is needed. Do not assume the paired human is available.\n\n{packet}"
    )
}
