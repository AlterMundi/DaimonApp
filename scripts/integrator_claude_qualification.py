#!/usr/bin/env python3
"""Qualify the integrating conversation's duties on a disposable Claude console.

Builds a private fixture (Gateway TOML and journal with a long synthetic
history, a Codex profile with MCP servers, goal store and skills, a console
profile, an account pool) and exercises what can run without a provider:
console launch (MCP servers, skills, standing identity, strict selection),
continuity seed bound and placement, goal preservation, account pool
assignment and attachment references. Gateway duties of a Claude-served
general are listed with their Rust end-to-end fixtures (run with --rust) or
reported as gaps with their code paths. No real message, provider call, Telegram or Matrix
traffic, and no file outside the fixture directory is written.

Exit status 0 means every exercised check behaved as recorded below; the
result's "ready" stays false while any duty is a gap.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'scripts'))
import topic_harness_migration as migration  # noqa: E402

CHAT, HUMAN, ENTRY_TOPIC, ENTRY_SESSION = 100, 7, 900, 28
LONG_HISTORY = 6200
IDENTITY = 'Fixture standing identity of the same being.'

# Gateway duties of the integrating conversation on a Claude-served general.
# "implemented" duties name the Rust end-to-end fixtures (fixture Claude worker,
# disposable database, no provider) that exercise them; --rust runs them.
# "gap" duties name the code path that still serves only Codex.
# See docs/general-conversation-harness.md and docs/general-conversation-cutover.md.
GATEWAY_DUTIES = {
    'entry_routing': {
        'status': 'implemented',
        'detail': 'interaction.general_harness = "claude" routes app and Telegram text originals of the '
                  'general through its Claude route, with the general topic and workspace.',
        'tests': ['claude_served_general_takes_originals_and_attributed_returns_in_one_session',
                  'fresh_claude_general_is_anchored_and_echoes_its_exchanges'],
        'paths': ['src/interaction.rs InteractionConfig::general_claude', 'src/app/conversation_inputs.rs submit',
                  'src/app/conversation_inputs.rs submit_general_telegram', 'src/app/foreground.rs run_portable_turn']},
    'fresh_binding_anchor': {
        'status': 'implemented',
        'detail': 'A fresh Claude general without a Codex thread gets one stable binding anchor at startup.',
        'tests': ['fresh_claude_general_is_anchored_and_echoes_its_exchanges'],
        'paths': ['src/store/general_deliveries.rs general_binding_anchor', 'src/app.rs bootstrap']},
    'returns_to_general': {
        'status': 'implemented',
        'detail': 'Every reserved return becomes one attributed next-turn input of the general session, '
                  'journaled in general_deliveries; uncertain is never replayed.',
        'tests': ['claude_served_general_takes_originals_and_attributed_returns_in_one_session',
                  'one_attributed_delivery_per_attempt_reaches_the_general_session_once',
                  'a_restart_keeps_unsent_deliveries_and_never_replays_a_sent_one',
                  'claude_general_routed_returns_survive_a_restart_without_replay',
                  'owner_settles_an_uncertain_delivery_and_the_general_continues'],
        'paths': ['src/app/workflows.rs deliver', 'src/app/general.rs deliver_claude',
                  'src/app/foreground/general_delivery.rs run_general_delivery']},
    'heartbeat_attention': {
        'status': 'implemented',
        'detail': 'The heartbeat waits while the Claude general is busy, then claims its execution and delivers '
                  'one attributed batch once, echoed once; a switch back to Codex (config + restart) keeps the '
                  'retained binding and dispatches through the Codex sink again.',
        'tests': ['claude_general_heartbeat_takes_mailbox_offers_once_on_a_fresh_anchor',
                  'claude_general_heartbeat_takes_mailbox_offers_once_on_a_retained_codex_thread',
                  'switching_the_general_back_to_codex_keeps_heartbeat_on_codex'],
        'paths': ['src/app/general.rs idle_readiness / deliver_claude', 'src/app/heartbeat.rs tick / recover_unsent',
                  'src/store/heartbeat/executions.rs claim_on']},
    'mailbox_intake': {
        'status': 'implemented',
        'detail': 'Mail is read and admitted model-free, keyed by the binding identity (fresh anchor or retained '
                  'Codex thread); its offer reaches the Claude general inside one heartbeat batch.',
        'tests': ['claude_general_heartbeat_takes_mailbox_offers_once_on_a_fresh_anchor',
                  'claude_general_heartbeat_takes_mailbox_offers_once_on_a_retained_codex_thread'],
        'paths': ['src/store/matrix/inbox.rs mailbox_admit', 'src/app/heartbeat.rs tick']},
    'tribu_originals': {
        'status': 'implemented',
        'detail': 'A Tribu original of a Claude-served general is one attributed delivery (not a human original, '
                  'no host access) of the general session, once, echoed once, never to the retained Codex thread; '
                  'a Codex general keeps its route.',
        'tests': ['claude_general_takes_a_tribu_original_once_as_attributed_input',
                  'codex_general_keeps_tribu_originals_on_the_codex_route'],
        'paths': ['src/app/conversation_inputs.rs admit_tribu', 'src/app/general.rs deliver_tribu',
                  'src/store/general_deliveries.rs general_tribu_capture']},
    'mandatory_echo': {
        'status': 'implemented',
        'detail': 'Completed Claude exchanges and duty deliveries are echoed once with their attribution.',
        'tests': ['fresh_claude_general_is_anchored_and_echoes_its_exchanges'],
        'paths': ['src/store/topic_publications.rs portable_general_exchange_on / PORTABLE_GENERAL_SCOPE']},
    'controller': {
        'status': 'implemented',
        'detail': 'Every integrating controller operation is open to Claude executions (PR #1289).',
        'tests': ['claude_integrating_execution_reaches_every_controller_operation'],
        'paths': ['src/app/dialogue.rs portable_operation / entry_bound']},
    'goal_controls': {
        'status': 'implemented',
        'detail': 'Telegram /goal set, status and clear in a Claude-served general reach its Claude route as '
                  'the native goal command, once per update, with the human recorded as author; pause and '
                  'resume get a plain notice and change nothing. A Codex general keeps the Codex goal RPC. '
                  'A goal round yields to waiting heartbeat, returns, Tribu '
                  'and quota deliveries, so they are served between rounds.',
        'tests': ['claude_general_forwards_telegram_goal_set_status_and_clear_once',
                  'codex_general_keeps_telegram_goal_on_the_codex_goal_rpc',
                  'claude_general_goal_rounds_yield_to_waiting_duties_in_order',
                  'claude_general_goal_rounds_yield_to_heartbeat_and_returns'],
        'paths': ['src/app/general.rs telegram_goal / take_telegram / goal_round', 'src/app.rs duty_before_goal_round',
                  'src/app/heartbeat.rs tick']},
    'session_goal_self': {
        'status': 'implemented',
        'detail': 'session_goal from any of the general\'s own Claude turns (human original, goal round, '
                  'heartbeat, return, Tribu or quota delivery) becomes one attributed goal delivery of the '
                  'general\'s native session, keyed by its anchor and request_id. Re-setting the active goal is '
                  'a no-op returning its receipt; more than five sets in ten minutes trip the repetition '
                  'guard with a structured receipt. Pause and resume are not available yet.',
        'tests': ['claude_general_session_goal_from_its_own_turns_reaches_its_native_goal_once',
                  'claude_general_goal_rearms_are_deduplicated_and_guarded_from_any_turn',
                  'claude_integrating_execution_reaches_every_controller_operation'],
        'paths': ['src/app/session_goal.rs plan', 'src/app/general.rs deliver_goal',
                  'src/app/foreground/general_delivery.rs run_general_delivery']},
    'steer_interrupt': {
        'status': 'implemented',
        'detail': 'When the worker negotiates steering, a paired human plain-text original (app or Telegram) and '
                  'attributed non-heartbeat returns enter the running general turn through the steer admission '
                  'and receipt journal (human priority kept); otherwise they queue as next turns. Heartbeat '
                  'waits for idle. Proven-unsent steers requeue; uncertain ones are never resent. A typed '
                  '/interrupt or stop order stops the running turn natively and is confirmed only from the '
                  'native receipt. Human originals record the native input receipt (a Telegram original gets the '
                  'accepted reaction, as in routed Claude topics) and stream live progress to the projected '
                  'Telegram general.',
        'tests': ['claude_general_takes_a_human_message_into_its_running_turn',
                  'claude_general_takes_an_attributed_return_into_its_running_turn',
                  'claude_general_queues_follow_ups_when_the_worker_offers_no_steering',
                  'codex_general_keeps_its_own_steer_path_when_claude_is_configured',
                  'claude_general_never_replays_an_unconfirmed_steer',
                  'claude_general_stop_order_interrupts_its_steering_turn_natively',
                  'claude_general_stop_phrase_without_a_running_turn_is_an_ordinary_message',
                  'claude_general_records_native_acceptance_of_a_human_original',
                  'claude_general_telegram_original_records_the_accepted_reaction',
                  'general_progress_follows_the_routed_gate_and_the_telegram_projection'],
        'paths': ['src/app/foreground.rs WorkerSteering::general / run_portable_turn / general_live_progress',
                  'src/app/foreground/general_delivery.rs run_general_delivery',
                  'src/app/conversation_inputs.rs steer_general / stop_general', 'src/app/general.rs steer_delivery',
                  'src/store/general_deliveries.rs settle_general_steers_on',
                  'src/store/conversation_inputs/portable.rs record_portable_input_acceptance']},
    'voice_and_files': {
        'status': 'implemented',
        'detail': 'Telegram voice transcripts, app voice originals (after transcription), app files/images and '
                  'direct Telegram documents/photos of a Claude-served general take its Claude route with the '
                  'routed Claude attachments contract and machine-transcription attribution; a Codex general '
                  'keeps its path.',
        'tests': ['telegram_voice_to_claude_general_takes_the_claude_route_with_transcript_attribution',
                  'app_voice_original_to_claude_general_takes_the_claude_route_after_transcription',
                  'app_file_submit_to_claude_general_reaches_the_worker_with_the_attachment',
                  'telegram_document_to_claude_general_reaches_the_worker_with_the_attachment',
                  'codex_general_keeps_voice_and_files_on_codex'],
        'paths': ['src/app/voice.rs handle', 'src/app/conversation_inputs.rs submit / voice_submit / '
                  'submit_general_telegram_original', 'src/app.rs general attachments',
                  'src/app/foreground.rs run_portable_turn']},
    'claude_quota_hold': {
        'status': 'implemented',
        'detail': 'A general original refused by Claude quota is retained and continued once on the same Claude '
                  'route after the reset or on another pool slot; never replayed after an uncertain submit. '
                  'Requires claude_quota_resume_topics = "all" (a topic list never covers the general); '
                  '--config checks it.',
        'tests': ['general_claude_original_refused_by_quota_continues_once_after_reset',
                  'general_claude_quota_refusal_moves_to_a_pool_slot_before_the_reset'],
        'paths': ['src/app/goal_recovery.rs', 'src/store/conversation_inputs/portable.rs',
                  'src/interaction.rs claude_quota_resume']},
    'observer_card_for_entry': {
        'status': 'not_required',
        'detail': 'The fresh Integradora boots from declared sources, not from the old history; no seed or '
                  'Observer card of IntegradoraCodex is carried.',
        'tests': [],
        'paths': ['docs/general-conversation-cutover.md']},
}
# Compatibility name for earlier readers.
GATEWAY_GAPS = {name: duty for name, duty in GATEWAY_DUTIES.items() if duty['status'] == 'gap'}


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def private(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    path.write_text(text)
    path.chmod(0o600)
    return path


def build(root, goal_status='paused', observer=False):
    """A disposable general conversation with a long synthetic history."""
    root = Path(root)
    db = root / 'gateway.sqlite3'
    identity = private(root / 'identity.md', IDENTITY + '\n')
    config = private(root / 'gateway.toml', f'''db_path = {json.dumps(str(db))}
[identity_prompt]
being_ref = "dm:being:v1:fixture"
file = {json.dumps(str(identity))}
claude_all_topics = true
claude_identity_first_topics = [{ENTRY_SESSION}]
[interaction]
human_id = {HUMAN}
chat_id = {CHAT}
topic_id = {ENTRY_TOPIC}
matrix_inbox_channel = "tribe"
[interaction.claude_foreground]
interaction_direct = true
worker_command = ["/usr/bin/node", "gateway-worker.mjs", "--profile", "p.json", "--topic-models-v1", "--session-selection-v1"]
''')
    conn = sqlite3.connect(db)
    conn.executescript('''
    CREATE TABLE sessions(id INTEGER PRIMARY KEY,chat_id INTEGER,thread_id INTEGER,session_title TEXT,codex_thread_id TEXT,
      force_fresh_thread INTEGER DEFAULT 0,cwd TEXT,model TEXT,reasoning_effort TEXT,topic_folder TEXT,busy INTEGER DEFAULT 0,
      creator_user_id INTEGER,updated_at TEXT);
    CREATE TABLE turns(id INTEGER PRIMARY KEY,session_id INTEGER,prompt TEXT,assistant_text TEXT,status TEXT,started_at TEXT,
      execution_harness TEXT DEFAULT 'codex',native_thread_id TEXT);
    CREATE TABLE conversation_inputs(id TEXT PRIMARY KEY,session_id INTEGER,phase TEXT,retired INTEGER DEFAULT 0,created_at TEXT);
    CREATE TABLE interaction_creations(id TEXT PRIMARY KEY,doc TEXT);
    CREATE TABLE interaction_enrollments(target_topic INTEGER,session_id INTEGER,creation_id TEXT);
    CREATE TABLE interaction_observer_attempts(id TEXT PRIMARY KEY,observed_at TEXT);
    CREATE TABLE interaction_observer_cards(session_id INTEGER,native_thread TEXT,revision INTEGER,attempt_id TEXT,doc TEXT);
    ''')
    workspace = root / 'workspace'
    workspace.mkdir(exist_ok=True)
    conn.execute('INSERT INTO sessions VALUES(?,?,?,?,?,0,?,"fixture-model","medium",NULL,0,?,"r")',
                 (ENTRY_SESSION, CHAT, ENTRY_TOPIC, 'General', 'thread-entry', str(workspace), HUMAN))
    filler = 'Synthetic exchange text for the bounded seed. ' * 9
    conn.executemany(
        'INSERT INTO turns(id,session_id,prompt,assistant_text,status,started_at) VALUES(?,?,?,?,"completed",?)',
        [(i, ENTRY_SESSION, f'Fixture question {i}. {filler}', f'Fixture answer {i}. [Gateway original x] {filler}',
          f'2026-11-{1 + i * 28 // LONG_HISTORY:02d}T00:00:{i % 60:02d}.{i:06d}Z') for i in range(1, LONG_HISTORY + 1)])
    if observer:
        conn.execute('INSERT INTO interaction_observer_attempts VALUES("att","2026-11-28T23:59:59Z")')
        conn.execute('INSERT INTO interaction_observer_cards VALUES(?,"thread-entry",1,"att",?)',
                     (ENTRY_SESSION, json.dumps({'summary': 'Purpose: fixture general conversation.',
                                                 'source_revision': 'rev', 'boundary': 'b', 'gap': False,
                                                 'bounded': True})))
    conn.commit()
    conn.close()
    codex = root / 'codex'
    codex.mkdir(exist_ok=True)
    private(codex / 'config.toml', '''[mcp_servers.hmk]
command = "/usr/bin/python3"
args = ["dmk_mcp.py", "--binding", "recall-binding.json"]
[mcp_servers.matrix]
command = "/usr/bin/python3"
args = ["-m", "onboarding_owner_client", "mcp"]
[mcp_servers.matrix_foundation]
command = "/usr/bin/python3"
args = ["-m", "onboarding_foundation_native", "mcp"]
[mcp_servers.fixtureDocs]
url = "https://docs.example.invalid/mcp"
[mcp_servers.fixtureTool]
command = "/usr/bin/true"
args = ["mcp"]
env = { FIXTURE_MODE = "1" }
''')
    goals = sqlite3.connect(codex / 'goals_1.sqlite')
    goals.execute('CREATE TABLE thread_goals(thread_id TEXT PRIMARY KEY,goal_id TEXT,objective TEXT,status TEXT,'
                  'token_budget INTEGER,tokens_used INTEGER,time_used_seconds INTEGER,created_at_ms INTEGER,updated_at_ms INTEGER)')
    if goal_status:
        goals.execute('INSERT INTO thread_goals VALUES("thread-entry","g1","Fixture objective",?,NULL,4321,90,1,2)',
                      (goal_status,))
    goals.commit()
    goals.close()
    skills = root / 'skills'
    for name in ('daimon-chat', 'daimon-gateway', 'daimon-memory-kit'):
        private(skills / name / 'SKILL.md', f'---\nname: {name}\n---\nFixture skill.\n')
    binding = private(root / 'dmk-binding.json', '{}')
    connection = private(root / 'matrix-connection.json', json.dumps(
        {'command': ['/usr/bin/python3', '-I', '-m', 'daimon_matrix.agent_chat', '--binding', str(root / 'b.json')]}))
    pool_state = root / 'pool-state'
    pool_state.mkdir(mode=0o700, exist_ok=True)
    slots = []
    for index in (1, 2):
        directory = root / f'slot-{index}'
        directory.mkdir(mode=0o700, exist_ok=True)
        slots.append({'email': f'slot-{index}@example.invalid', 'configurationDirectory': str(directory),
                      'slot': f'slot-{index}'})
    pool = private(root / 'account-pool.json', json.dumps(
        {'binary': '/usr/bin/false', 'stateDirectory': str(pool_state), 'accounts': slots, 'failover': True}))
    profile = {'binary': '/usr/bin/false', 'home': str(root), 'workspace': str(workspace),
               'topicId': str(ENTRY_SESSION), 'model': 'opus', 'effort': 'medium',
               'subscriptionEmail': 'slot-1@example.invalid', 'body': {'beingRef': 'dm:being:v1:fixture'},
               'codeMode': True, 'accountPoolFile': str(pool), 'strictMcpConfig': True,
               'sharedSkillsDirectory': str(skills),
               'sharedDmk': {'bindingFile': str(binding), 'command': ['/usr/bin/python3', 'dmk_mcp.py']},
               'matrixFoundation': {'command': ['/usr/bin/python3', '-m', 'onboarding_foundation_native', 'mcp']},
               'matrixMessaging': {'connection': str(connection)},
               'matrixStatusCommand': ['/usr/bin/true']}
    return {'root': root, 'config': config, 'codex': codex, 'skills': skills, 'profile': profile, 'pool': pool,
            'workspace': workspace}


def check(results, duty, status, evidence, exercised=True, paths=()):
    results.append({'duty': duty, 'status': status, 'exercised': exercised, 'evidence': evidence,
                    'paths': list(paths)})


def qualify(root, rust_results=None):
    console = load('console_worker', ROOT / 'adapters/claude/console-worker.py')
    cmw = console.cmw
    results, failures = [], []

    def expect(name, condition):
        if not condition:
            failures.append(name)
        return condition

    fx = build(root / 'long-history')
    profile = dict(fx['profile'])
    # MCP servers and skills: the console carries every Codex server.
    profile['mcpServers'] = migration.carry_servers(fx['codex'] / 'config.toml')
    profile_path = private(fx['root'] / 'console-entry.json', json.dumps(profile))
    loaded, _ = console.load_profile(profile_path)
    tools = migration.parity(fx['codex'] / 'config.toml', loaded, [fx['skills']])
    expect('tools_parity', tools['parity'] and set(profile['mcpServers']) == {'fixtureDocs', 'fixtureTool'})
    state = fx['root'] / 'console-state'
    state.mkdir(exist_ok=True)
    native = str(uuid.uuid4())
    start = {'standingIdentity': IDENTITY, 'standingIdentityFirst': True,
             'sessionInstructions': 'Fixture startup context.'}
    command = console.launch_command(loaded, native, False, state, start)
    servers = json.loads((state / 'mcp.json').read_text())['mcpServers']
    launched = {'hmk', 'matrix_foundation', 'matrix_chat', 'matrix', 'gateway', 'fixtureDocs', 'fixtureTool'}
    expect('console_mcp', set(servers) == launched and '--strict-mcp-config' in command)
    expect('console_skills', (state / 'shared-skills' / 'skills' / 'daimon-chat' / 'SKILL.md').is_file())
    check(results, 'matrix_tools_mcp_skills', 'ok' if not failures else 'gap',
          {'servers': sorted(servers), 'strict_mcp_config': '--strict-mcp-config' in command,
           'skills': tools['skills'], 'parity': tools['parity']},
          paths=['adapters/claude/console-worker.py mcp_config / launch_command',
                 'scripts/topic_harness_migration.py parity / carry_servers'])
    identity_ok = expect('identity_first', command[command.index('--system-prompt') + 1].startswith(IDENTITY.rstrip() + '\n\n')
                         and command[command.index('--append-system-prompt') + 1] == 'Fixture startup context.')
    readiness = migration.entry_readiness(
        migration.Gateway(fx['config'], fx['codex'], fx['root'] / 'topics.json'), loaded,
        fx['codex'] / 'config.toml', [fx['skills']])
    identity_ok = expect('identity_selected', identity_ok and readiness['checks']['standing_identity']['selected'])
    check(results, 'standing_identity', 'ok' if identity_ok else 'gap',
          {'selected': readiness['checks']['standing_identity']['selected'],
           'identity_first_as_system_prompt': identity_ok},
          paths=['src/identity_prompt.rs', 'adapters/claude/console-worker.py system_prompt_options'])
    # Continuity seed for a very long history.
    seed = readiness['checks']['continuity_seed']
    gw = migration.Gateway(fx['config'], fx['codex'], fx['root'] / 'topics.json')
    preview = {'migration_id': str(uuid.uuid4()), 'session': ENTRY_SESSION,
               'from': {'native_thread': 'thread-entry'}, 'to': {'workspace': str(fx['workspace'])},
               'goal': gw.goals({'thread-entry'}).get('thread-entry')}
    text = migration.seed_text(gw, preview)
    block = {'migrationId': preview['migration_id'], 'sha256': hashlib.sha256(text.encode()).hexdigest(),
             'text': text}
    packet = cmw.contextual_packet({'inputId': str(uuid.uuid4()), 'humanOriginal': True, 'continuitySeed': block},
                                   'Fixture original.')
    placed = packet.index('[Gateway continuity block') < packet.index('Fixture original.')
    expect('seed_bound', seed['within_bound'] and seed['history_turns'] == LONG_HISTORY and placed
           and '[Gateway original x]' not in text)
    card = build(root / 'observer-card', observer=True)
    with_card = migration.entry_readiness(migration.Gateway(card['config'], card['codex'], card['root'] / 'topics.json'))
    expect('seed_with_card', with_card['checks']['continuity_seed']['ok'])
    check(results, 'continuity_seed_long_history', 'ok' if seed['ok'] else 'gap',
          {k: seed[k] for k in ('history_turns', 'history_bytes', 'seed_bytes', 'bound', 'exchanges_in_seed',
                                'exchanges_omitted', 'observer_card')}
          | {'placed_before_original': placed, 'ok_with_observer_card': with_card['checks']['continuity_seed']['ok']},
          paths=['scripts/topic_harness_migration.py seed_text / entry_readiness',
                 'adapters/claude/code-mode-worker.py contextual_packet'])
    # Goal state: preserved as recorded, never resumed or recreated.
    goal = readiness['checks']['goal']
    active = build(root / 'active-goal', goal_status='active')
    refused = not migration.entry_readiness(
        migration.Gateway(active['config'], active['codex'], active['root'] / 'topics.json'))['checks']['goal']['ok']
    expect('goal_preserved', goal['ok'] and goal['codex_goal']['status'] == 'paused' and 'paused' in text and refused)
    check(results, 'goal_state_preservation', 'ok' if goal['ok'] and refused else 'gap',
          {'codex_goal': goal['codex_goal'], 'active_goal_refused': refused, 'seed_names_goal': 'paused' in text},
          paths=['scripts/topic_harness_migration.py entry_readiness', 'src/codex/goals.rs'])
    # Account pool: the entry's native session is pinned to one slot.
    pool_module = console.account_pool
    pool = pool_module.load_pool(fx['pool'])
    session = str(uuid.uuid4())

    def authenticated(*_):
        return True
    first = pool_module.select_account(pool, home=str(fx['root']), workspace=str(fx['workspace']), native=session,
                                       resumed=False, original={}, authenticate=authenticated)
    again = pool_module.select_account(pool_module.load_pool(fx['pool']), home=str(fx['root']),
                                       workspace=str(fx['workspace']), native=session, resumed=True,
                                       original={}, authenticate=authenticated)
    pooled = expect('account_pool', 'slot' in first and first['slot'] == again['slot'])
    check(results, 'account_pool_assignment', 'ok' if pooled else 'gap',
          {'slot': first.get('slot'), 'stable_on_resume': pooled},
          paths=['adapters/claude/account-pool.py select_account', 'adapters/claude/console-worker.py run_turn'])
    # Attachments reach the console as path references.
    attachment = private(fx['root'] / 'fixture.txt', 'fixture attachment\n')
    files = cmw.contextual_packet({'inputId': str(uuid.uuid4()), 'humanOriginal': True,
                                   'attachments': [{'name': 'fixture.txt', 'mime': 'text/plain',
                                                    'path': str(attachment)}]}, 'See the file.')
    expect('attachment_reference', str(attachment) in files)
    check(results, 'console_attachment_references', 'ok', {'path_reference': str(attachment) in files},
          paths=['adapters/claude/code-mode-worker.py contextual_packet'])
    check(results, 'quiescence_before_move', 'ok' if readiness['checks']['quiescence']['ok'] else 'gap',
          readiness['checks']['quiescence'], paths=['scripts/topic_harness_migration.py entry_readiness'])
    for duty, entry in GATEWAY_DUTIES.items():
        passed = rust_results is not None and entry['tests'] and all(rust_results.get(t) for t in entry['tests'])
        if rust_results is not None and entry['tests'] and not passed:
            failures.append(duty)
        status = ('ok' if passed else entry['status']) if entry['status'] == 'implemented' else entry['status']
        check(results, duty, status, {'detail': entry['detail'], 'tests': entry['tests']},
              exercised=bool(passed), paths=entry['paths'])
    return {'schema': 'telecodex.integrator-claude-qualification/v2', 'fixture': str(root),
            'duties': results, 'unexpected': failures,
            'ready': not failures and all(r['status'] in ('ok', 'not_required') for r in results)}


# Steering, progress and acceptance fixtures of the general live in their own module.
STEER_FIXTURES = frozenset(GATEWAY_DUTIES['steer_interrupt']['tests'])


def full_name(name):
    """Exact libtest path of a fixture."""
    if name in GATEWAY_DUTIES['voice_and_files']['tests']:
        return 'app::general_media_tests::' + name
    if name.startswith(('one_attributed', 'a_restart')):
        return 'store::general_deliveries::tests::' + name
    if name in STEER_FIXTURES:
        return 'app::general_steer_tests::' + name
    if name.startswith(('claude_general_', 'switching_the_general_', 'owner_settles_', 'codex_general_')):
        return 'app::general_fixtures_tests::' + name
    return 'app::tests::' + name


def run_rust(names):
    """Run the named Rust fixtures (exact names) once; map each to pass/fail."""
    import subprocess
    run = subprocess.run(['cargo', 'test', '--locked', '--', '--exact',
                          *[n for n in names]], cwd=ROOT, capture_output=True, text=True)
    outcome = {}
    for line in run.stdout.splitlines():
        if line.startswith('test ') and ' ... ' in line:
            name, result = line[5:].split(' ... ', 1)
            outcome[name.rsplit('::', 1)[-1]] = result.strip() == 'ok'
    return {name: outcome.get(name, False) for name in names}


def config_preflight(path):
    """Read-only checks of a receiving Gateway TOML for a Claude-served general.

    Reports booleans only (never paths, ids or commands), so the result can be
    shared from any daimon's host.
    """
    import tomllib
    config = tomllib.loads(Path(path).read_text())
    interaction = config.get('interaction') or {}
    claude = interaction.get('claude_foreground') or {}
    worker = [str(arg) for arg in claude.get('worker_command') or []]
    quota = interaction.get('claude_quota_resume_topics')
    source = (claude.get('transport') or {}).get('source') or {}
    checks = {
        'general_harness_claude': interaction.get('general_harness') == 'claude',
        'claude_interaction_direct': claude.get('interaction_direct') is True,
        'worker_names_general_topic': '--topic-models-v1' in worker,
        'worker_preflight_configured': bool(claude.get('worker_preflight_command')),
        'authenticated_body_source': source.get('kind') == 'body' and bool(source.get('embodiment_id')),
        'general_quota_hold': quota == 'all',
        'standing_identity': bool((config.get('identity_prompt') or {}).get('file')),
        'entry_configured': all(interaction.get(key) is not None for key in ('human_id', 'chat_id', 'topic_id')),
    }
    return {'schema': 'telecodex.integrator-claude-config/v1', 'checks': checks, 'ok': all(checks.values())}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--keep', help='fixture directory to create and keep (default: temporary)')
    parser.add_argument('--config',
                        help='read-only preflight of a receiving Gateway TOML (booleans only); no fixture is run')
    parser.add_argument('--rust', action='store_true',
                        help='also run the Rust end-to-end fixtures of every implemented duty (needs cargo)')
    args = parser.parse_args(argv)
    if args.config:
        result = config_preflight(args.config)
        json.dump(result, sys.stdout, indent=2, sort_keys=True)
        sys.stdout.write('\n')
        return 0 if result['ok'] else 1
    rust_results = None
    if args.rust:
        names = sorted({t for duty in GATEWAY_DUTIES.values() for t in duty['tests']})
        rust_results = run_rust([full_name(n) for n in names])
        rust_results = {k.rsplit('::', 1)[-1]: v for k, v in rust_results.items()}
    if args.keep:
        root = Path(args.keep)
        root.mkdir(parents=True, exist_ok=False, mode=0o700)
        result = qualify(root, rust_results)
    else:
        with tempfile.TemporaryDirectory(prefix='integrator-claude-') as temp:
            result = qualify(Path(temp), rust_results)
    json.dump(result, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write('\n')
    return 1 if result['unexpected'] else 0


if __name__ == '__main__':
    sys.exit(main())
