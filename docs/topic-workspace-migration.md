# Preparing topic workspace migration

The existing conversation, owner, harness, native writer, history, goals and
unresolved receipts are the migration inputs. A migration operates on one idle
owned topic. Dry runs and qualification use a disposable topic. Production
selection starts with one CompAII topic at the end of the roadmap, then the
remaining CompAII topics, followed by one being at a time.

The owner can run `topics workspace plan TOPIC SESSION_ID [CANONICAL_REPO]`
through the existing Gateway control route. It reads the current claim and
working directory and, when supplied, pins the selected canonical Git HEAD.
It also reports the exact execution binding and retained output identity
available to Gateway and whether a writer is active or fenced.
It does not allocate a folder, clone, write checkpoints, or switch cwd.

## One folder per topic

With `interaction.topic_workspace_root` configured, every owned topic other
than the integrating entry starts in its own folder the first time Gateway
sees it (its creation event or its first message), whichever harness serves
it, instead of the shared `codex.default_cwd`. Workers whose directory is fixed
by their own profile (Qwen, MiniMax, Antigravity CLI, Goose stores) keep it.
Topics seen before this rule that already started work keep their directory
until the owner migrates them as described here.

Gateway refuses to bind a conversation to a directory another live
conversation uses: the same working directory, or one inside or containing a
folder another conversation has claimed. The check covers `/cwd`, the session
workspace control, `topics workspace set-cwd`, a migration `commit` and the
first-sight folder adoption. A retired topic holds no directory. A body
without a topic workspace root keeps creating topics in its default directory.

## Prepare, commit and abort

The local operator runs these through the same control route. The migration ID
is a canonical UUID chosen by the operator; reuse it for every retry.

- `topics workspace prepare TOPIC SESSION_ID MIGRATION_ID [CANONICAL_REPO]`
  refuses an active topic, a held writer, a fixed portable profile and harnesses
  other than Claude and Codex. It adopts the permanent folder through the owner
  adoption path. With a canonical repository it clones it into a staging
  directory inside the folder, detaches it at the canonical HEAD, publishes it
  as the checkout named after the repository, and verifies the origin, commit
  and a clean tree. It writes `CONTINUITY.md` only when the folder has none.
  It records the topic, session, harness, native session, previous and target
  directories in `topic_workspace_migrations`. It changes no execution state.
  A retry with the same ID reuses the folder and checkout, keeps the commit
  pinned by the first preparation and preserves an edited `CONTINUITY.md`. A
  different selection under the same ID, a second unfinished migration of the
  topic, or a checkout that differs from the selection is refused and preserved.
- `topics workspace commit TOPIC SESSION_ID MIGRATION_ID` re-reads the folder
  claim and checkout and then, in one SQLite transaction, requires an idle,
  unheld topic with the same directory and native session and switches its
  directory. The native session is not changed. A retry returns the committed
  record.
- `topics workspace abort TOPIC SESSION_ID MIGRATION_ID` withdraws a prepared
  migration, or restores the previous directory of a committed one while no turn
  has been admitted since the commit. After that, recover forward. Prepared
  folders and checkouts are kept.

The readback reports `native_resume_pending` until a turn of the same native
session completes from the new directory.

## Settle a Claude console topic

`commit` changes only Gateway's directory. A Claude topic on a resident
console also has a console profile naming its workspace, a console process
started in the previous directory and a native transcript under the previous
project key, possibly in several pool configuration directories (a pool move
copies the transcript into the new slot and keeps the earlier copy). The owner
finishes the move while the topic is idle:

- `topics workspace settle TOPIC SESSION_ID MIGRATION_ID` requires a
  committed Claude migration whose target is still the topic's directory, an
  idle unheld topic and an owner-selected console (`topics.json`) that names
  this profile for this topic only. Code Mode worker topics are refused; they
  relocate at their next turn. Gateway runs the selected Claude worker with
  `--console-workspace-settle`, which hands the request to
  `console-worker.py --workspace-settle`. Under the writer lease every
  console turn takes, the worker:
  1. refuses `console_writer_busy`, `console_turn_active`,
     `console_not_idle` (working, a dialog or text in the composer),
     `console_client_attached` (someone is attached and may type) or
     `console_subagents_active` for a console still started in the previous
     directory, and `console_workspace_source_ambiguous` when the profile,
     the recorded console directory and the migration name different previous
     directories;
  2. checks the directory serving the session (its pool pin) for a
     conflicting transcript before any effect
     (`claude_workspace_relocation_conflict`);
  3. stops that console and confirms no server remains
     (`console_stop_unconfirmed` otherwise), which also stops its forwarder;
  4. relocates the transcript and session directory in every configuration
     directory that holds them (same inode, link then unlink). An earlier
     slot copy that conflicts is kept and reported as `conflict`;
  5. points the forwarder cursor and `transcript-path` at the moved file
     with the same offset, so no reply is forwarded twice or skipped;
  6. names the new workspace in the console profile (atomic, mode 0600),
     after the move, so a retry after a crash finds the transcript already
     moved;
  7. restarts the console only when it was resident on that native session,
     with `--resume` on the pinned slot's configuration and binary and the
     system prompt options the stopped console ran with. Nothing is typed. A
     failed restart is recorded privately and the next Gateway turn starts the
     console.
  Before running the worker Gateway records `console_settle: settling` on
  the migration, and the readback upgrades it to `settled`. From the first
  record `abort` is refused: recover forward. A settle that failed, timed out
  or was refused is finished by rerunning it with the same ID, which is
  idempotent. A refusal before any effect (`effects: false`), or a worker
  that could not be launched, withdraws the fence only when this attempt
  placed it: a fence already there when the attempt began belongs to an
  earlier attempt, which may have moved the transcript before it died, so it
  stays whatever the refusal says and abort stays refused. The retry finishes
  the move as soon as the previous console's end is proven. If that end can
  never be proven (a console that survives every stop), an operator stops the
  console's systemd unit and ends any process still running Claude on that
  session, then reruns the settle; until then the topic's held messages name
  the same exits, and `/new` starts a fresh conversation in the topic. A person who attaches and types between the idle checks and the
  stop can lose that unsent draft; nothing that reached Claude is lost.
- `topics workspace repair TOPIC SESSION_ID MIGRATION_ID NATIVE_SESSION PREVIOUS_DIRECTORY`
  is for a Claude topic whose Gateway directory already names its own folder
  while its transcript and console still use another directory, without a
  migration record. It requires the exact latest native session, an existing previous directory
  and an idle topic and records a committed migration from the previous directory. The
  turn-time relocation, `native_resume_pending` and settle then apply.

A console turn that arrives with a relocation while its profile still names
the relocation's previous directory adopts the new workspace under its writer
lease instead of refusing with `console_workspace_mismatch`, so a committed
but unsettled topic continues on its next turn. A relocation turn never moves
the session to another pool slot.

## Claude resume from the new directory

Claude stores a native transcript under the configuration directory, in
`projects/<cwd with non-alphanumeric characters replaced by ->/<session>.jsonl`.
While a committed Claude migration is pending, Gateway adds
`relocation: {sessionId, from}` to the routed Claude start frame with the
selected new `workspace` and the usual `resume` candidates. The worker then:

1. Selects only the named session among Gateway's resume candidates. The SDK
   worker accepts its recorded scope recomputed with the previous directory.
   The console and Code Mode workers accept it by session ID because their
   profile, and hence their scope, moves with the topic.
2. Closes the previous writer. The console worker stops a resident console
   that was started in another directory, refuses when it is still working, and
   records the directory of each console it starts.
3. Relocates the transcript: it hard-links the file into the new project
   directory and then unlinks the previous name, moving the session directory
   alongside. The transcript keeps its inode and contents. A retry finishes a
   partly completed move. A different transcript for the same session in both
   places is refused with `claude_workspace_relocation_conflict` and both are
   kept.
4. Resumes the same native session in the new directory. The next
   `prepare_submission` reports the new workspace and the scope Gateway
   records for later turns.

The console and Code Mode workers have a fixed private workspace. Select the
new workspace in the worker profile at the commit, before the next turn. A
relocation whose `from` equals the profile workspace or whose `workspace`
differs from it is refused. For Codex, the committed directory is the cwd of
the next turn on the same thread.

## The paired chat's root conversation

The paired chat's root conversation is thread 0. It is not the general
conversation: the validated interaction profile requires its `topic_id`, and
so `entry()`, to be a topic above 0, and every routed target is a topic above
0. Thread 0 therefore has no portable route and is served by Codex. This
migration does not change that routing.

`topics workspace status|plan|prepare|commit|abort 0 SESSION_ID ...` accept
thread 0 only for the paired chat, without a repository, while the plan
reports Codex, no fixed worker or empty-topic profile applies and the session
retains no Claude transcript. Any other selection is refused. `adopt` and
`set-cwd` keep requiring a topic above 0.

The folder is `Root chat--<chat>-root` under `topic_workspace_root`. The
`-root` suffix is not a number, so neither the topic folder pattern
`--<chat>-<thread>` used by the Claude console worker nor a topic allocation
can produce or parse it. `CONTINUITY.md` names the root chat as its source.
The commit switches the session's directory and keeps the same Codex thread;
the next turn resumes that thread with the new cwd, and the readback reports
`native_resume_pending` until it completes. Abort before input restores the
previous directory and keeps the folder.

## Operation contract

1. Resolve the immutable logical topic and signed owner, current harness,
   generation, native session, current directory, permanent workspace claim
   and last confirmed output. Require a concrete canonical repository
   selection when the topic works in a repository. A shared working directory
   alone is insufficient evidence of project ownership. Report a projectless
   folder plan when appropriate.
2. Prepare under a stable migration ID with an exact expected state. On a
   retry, observe that ID's prepared or committed state before creating anything.
   Reject an active writer, uncertain native transition or changed selection.
   Acquire the existing scoped admission fence before staging and keep the
   active account, model and native identity selected.
3. Reuse the owner workspace adoption path. Allocate an owned staging
   checkout inside that folder, pin a full canonical commit and set its
   Git origin to the absolute canonical repository. Existing matching
   clean staging state is reusable. Preserve an unexpected or dirty checkout
   and report the conflict. A projectless topic uses the claimed folder.
4. Use the project checkpoint writer with the exact workspace, repository
   and project UUIDs, Git locator, commit and cited sources. Prepare
   CONTINUITY.md from retained source references and the local title, repository
   and commit. Preserve an existing authored file. Issue references retain an
   issue UUID, provider/locator and provenance. A GitHub URL is one locator,
   and using another issue backend must not require a GitHub ID.
   The roadmap's issue contract additionally requires collaborators to recover
   open issues, discussions and commit links without GitHub or the originating
   server, and to reconcile offline edits by stable ID with explicit conflicts.
   Qualification for repository migration cannot substitute for that check.
5. Qualify the existing native writer at the new path before selecting it.
   For Claude, verify the exact same native ID, prior exchanges, user/project
   directory mapping and receiving scope. Reading history in the old directory
   or reproducing an old scope by itself is insufficient. Prove that the new
   writer extends the same transcript with the original closed to writes;
   preserve the sole-writer guarantee and verify the paired SDK and Code Mode
   routes separately. For Codex, verify the exact thread loads and its next
   native turn reports the new cwd. Fixed portable profiles require a supported
   per-topic profile transition and the same resume proof, with no harness
   fallback.
6. Commit the workspace claim, selected cwd and native placement fence at
   one receiving boundary, with a recovery record for any durable preparation
   outside Gateway's SQLite writer. Read back the exact owner, folder, checkout,
   project link, continuity source and native ID. Restore the preceding
   directory before admission if preparation fails. After the successor
   receives input, use its retained receipt to recover forward; never replay
   or automatically revert an uncertain native effect.

The actor holding an attributed result can inspect its own workspace status.
Use `capabilities` in the turn to read the available actions. A regular
paired Claude work turn advertises whether its profile pins cwd and includes
the checkpoint control. An attributed return advertises workspace status
only. Git checkout creation uses the shell in an authorized work turn, and the
checkpoint writer validates the result against the workspace claim.
Changing a present topic's cwd is still a distinct owner operation. A Claude
topic created empty with an older shared-directory binding (such as Bridge) is
pinned to its worker's configured directory, and the Claude route accepts
exactly its permanent folder instead. A projectless migration targets that
folder, so it is that topic's per-topic transition: `prepare` and `commit`
accept it, select the folder in the topic's console or Code Mode worker
profile at the commit, and the relocation above resumes the same native
session there. A repository migration would move such a topic outside its
folder and stays refused, as do fixed workers. Newly created
empty Claude topics with a configured permanent root can begin directly in
their own folder, before a native transcript exists.

## Qualification status

Synthetic fixtures cover idempotent preparation with a canonical Git
repository, refusal of other owners, IDs, selections, an active topic, a held
writer and a dirty checkout, commit and restart readback, abort before input,
the start-frame relocation, and same-session resume from the new directory in
the SDK, console and Code Mode workers. Console fixtures also cover settle on a
two-slot pool (both copies moved, the served transcript keeping its inode and
bytes), every idle refusal leaving the profile, transcript and console
unchanged, a conflicting earlier slot copy kept, restart on the pinned slot
with `--resume` and the carried identity, a crash between move and profile
rewrite finished by a retry, and the fixture CLI resuming the same native
session from the moved transcript after a settle and after an unsettled
relocation turn. Store tests cover repair and the abort fence after settle.
`tests/workspace_settle_io.py` runs an isolated Gateway (synthetic Telegram,
Codex app server and Claude worker with a fake transcript keyed by cwd):
a Claude turn in the shared directory, `plan`, `prepare`, `commit`,
`settle` (one exact worker request, abort then refused), and a routed turn
that carries the relocation and resumes the same native session from the moved
transcript in the topic folder. A real Claude CLI resume from a moved
transcript and the project checkpoint writer for the new checkout have not been
qualified. No live topic has been migrated.

## First isolated acceptance

Use one disposable topic and a synthetic repository and issue backend.
Confirm a second invocation with the same migration ID produces the same
workspace, project link and checkout, leaves CONTINUITY.md intact and creates no
second native thread. Check active-turn refusal, crash between preparation and
commit, old-path rollback before input, and idempotent readback after commit.
Then use the same disposable topic to demonstrate a post-migration turn in
Claude SDK and Code Mode or Codex as appropriate. Retain exact pre- and
post-migration thread/turn receipts. A real topic remains pending until this
qualification passes.
