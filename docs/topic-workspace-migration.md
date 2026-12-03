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
Changing a present topic's cwd is still a distinct owner operation. A pinned
Claude topic created with an older shared-directory binding (such as Bridge)
must keep that binding until exact relocation is qualified. Newly created
empty Claude topics with a configured permanent root can begin directly in
their own folder, before a native transcript exists.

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
