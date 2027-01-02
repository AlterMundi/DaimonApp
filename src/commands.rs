use crate::telegram::BotCommand;

/// The menu where the new core serves: only what a conversation of it answers
/// (`command` in crates/daimon-entry/src/ingress.rs, and Stop). Telegram has a
/// menu for each chat and none for each topic of it, so the topics the old
/// engine still has show this one too; the rest is answered there when typed.
pub fn new_core_bot_commands() -> Vec<BotCommand> {
    [
        (
            "status",
            "/status - what this conversation is doing, its goal and its limits",
        ),
        (
            "goal",
            "/goal [objective|edit objective|pause|resume|clear] - no argument shows the goal",
        ),
        (
            "stop",
            "/stop - stop this conversation; /resume lets it go on",
        ),
        ("resume", "/resume - let a stopped conversation go on"),
        (
            "pending",
            "/pending [done NUMBER] - what waits for you here",
        ),
        ("model", "/model [name|default] - show or choose the model"),
        (
            "effort",
            "/effort [level|default] - show or choose the effort",
        ),
        (
            "renew",
            "/renew [reason] - go on in a fresh session with its context carried over",
        ),
        (
            "new",
            "/new [name] - open a new session here, with a new name if given",
        ),
        ("clear", "/clear - open a new session here"),
        ("rename", "/rename <name> - rename this topic"),
        ("icon", "/icon [emoji|default] - change this topic's icon"),
    ]
    .map(|(command, description)| bot_command(command, description))
    .into()
}

fn bot_command(command: &str, description: &str) -> BotCommand {
    BotCommand {
        command: command.to_string(),
        description: description.to_string(),
    }
}
