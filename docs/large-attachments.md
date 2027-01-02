# Attachment receipt and large recordings

The entry of each conversation downloads what its messages bring, through its
relay (`scripts/telegram_relay.py`, [runbook](runbooks/core-rewrite-switch-on.md)),
and keeps it in the workspace's `incoming/`. The Gateway downloads nothing. A
caption alone is not successful attachment delivery.

## Cloud limit and local Bot API

The cloud Telegram Bot API caps getFile downloads at 20 MB. See [Telegram getFile](https://core.telegram.org/bots/api#getfile) and [local Bot API](https://core.telegram.org/bots/api#using-a-local-bot-api-server).

`telegram.api_base` and the relay's `--download-api` take a local Bot API endpoint. Use the official [telegram-bot-api server](https://github.com/tdlib/telegram-bot-api), bound to loopback, with application api_id/api_hash obtained through my.telegram.org. These are distinct from the existing bot token. Protect credentials and server state locally, and keep the endpoint out of shared body-specific deployment records.

Run the server **with --local**: this is the official mode that removes the
cloud download limit, and getFile returns an absolute filesystem path, which the
relay copies, streamed, up to its `--max-download`.

Store application credentials in owner-private files (0600) in an owner-private
directory (0700). The official server supports TELEGRAM_API_ID and
TELEGRAM_API_HASH environment variables; a private launcher can read the files
without placing values in command arguments or logs. Never paste these values
into chat or shared records. Keep server state private and bind HTTP to loopback. Set separate `--dir`,
`--files-dir` and `--temp-dir` directories.

Before moving an established bot, qualify a test server, stop the one existing polling consumer while idle, follow Telegram's logOut migration procedure, update only the authorized bot's api_base, and start exactly one consumer. Preserve and verify a SQLite backup, native bindings, waiting inputs and polling offset. Capture the exact server/binary versions and rollback configuration locally. Do not reset offsets or automatically retry older failed submissions. Credentials and Bot API server availability are prerequisites, not something a Rust patch invents.

Qualification must include getMe, private-topic support on the chosen server version, a real large recording received intact, and the native model receiving its path. Loopback HTTP tests establish streaming/error behavior, not live bot migration. A deployment rollback restores software/configuration, not an old input database.
After cloud logOut, Telegram prevents cloud login for ten minutes. Do not promise
an immediate cloud rollback or run simultaneous cloud/local consumers. If local
qualification fails after migration, stop polling, preserve all journals and
local server state, and follow the official close/logOut timing before restoring
the cloud endpoint; never restore an older offset/database.
