#!/usr/bin/env python3
"""Qualify the integrating conversation's duties on a disposable Claude console.

Builds a private fixture (Gateway TOML and journal with a long synthetic
history, a Codex profile with MCP servers, goal store and skills, a console
profile, an account pool) and exercises what can run without a provider:
console launch (MCP servers, skills, standing identity, strict selection),
continuity seed bound and placement, goal preservation, account pool
assignment and attachment references. Gateway duties that a Claude-served
entry cannot perform yet are reported as gaps with their code paths; they
are not exercised. No real message, provider call, Telegram or Matrix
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

# Gateway duties of the integrating conversation that depend on Codex today.
# Each names the code path that would have to accept a Claude-served entry.
GATEWAY_GAPS = {
    'entry_routing': {
        'gap': 'The entry is always served by Codex: portable_route() resolves only interaction.targets, '
               'whose validation refuses the entry topic, and portable_topic() adds only created-topic profiles.',
        'paths': ['src/interaction.rs InteractionConfig::portable_route', 'src/interaction.rs validate (targets)',
                  'src/app/routing.rs portable_topic', 'src/interaction.rs codex_visible_handoff',
                  'src/app/conversation_inputs.rs submit (private Claude route: plain text only)']},
    'mailbox_intake': {
        'gap': 'Mail is read and admitted model-free, but admission and the offer to the model need the entry '
               'Codex thread: mailbox_admit matches sessions.codex_thread_id, heartbeat tick needs it and '
               'delivers through a Codex dynamic-tool output.',
        'paths': ['src/store/matrix/inbox.rs mailbox_admit', 'src/app/heartbeat.rs tick',
                  'src/app/workflows.rs deliver', 'src/app/turns.rs with_tool_output']},
    'mandatory_echo': {
        'gap': "The echo of the entry's own exchanges and app inputs is scoped by sessions.codex_thread_id and "
               'registered only by the Codex runner; portable exchange echo skips input.target == entry.',
        'paths': ['src/store/topic_publications.rs ENTRY_INPUT_SCOPE / accepted_portable_original_on',
                  'src/app/turns.rs topic_projection_register', 'src/app/topic_publications.rs enabled']},
    'heartbeat_attention': {
        'gap': 'tick/recover_unsent need codex_thread_id and bounded_idle_readiness; returns and heartbeat '
               'delegation are Codex NativeToolOutput with idle-only admission; no Claude delivery exists.',
        'paths': ['src/app/heartbeat.rs tick / recover_unsent / recover_terminals', 'src/app/workflows.rs deliver',
                  'src/app/turns.rs heartbeat_delegation']},
    'controller': {
        'gap': 'A non-Codex controller is limited to capabilities, topic_workspace, candidates (no refresh), '
               'target_inputs, inputs, dispatch, conversation, conversation_part and coordination_graph. '
               'create, questions, pending_routes, goal_*, workflow_*, matrix_*, heartbeat_* are refused; the '
               "entry's session_request branch (portable_local) is unreachable behind that filter.",
        'paths': ['src/app/dialogue.rs portable_operation / tool_call', 'src/app/session_requests.rs tool_call']},
    'returns_to_general': {
        'gap': 'Routed and workflow returns reserve against the entry Codex thread and are injected as a Codex '
               'tool output or steer; there is no portable return turn.',
        'paths': ['src/app/workflows.rs returned / attention / deliver',
                  'src/store/workflows/native_returns.rs workflow_native_link_mode']},
    'goal_controls': {
        'gap': 'Telegram /goal in the entry and the integrator goal tools use the Codex goal RPCs and steer '
               'channel of the entry; Claude has no native goal pause.',
        'paths': ['src/app/goals.rs command', 'src/app/goal_controls.rs tool', 'src/codex/goals.rs']},
    'steer_interrupt': {
        'gap': 'run_portable_turn passes steering: None for the entry, so follow-ups queue instead of steering '
               'and aggressive steer is inert; interrupt is a hard cancel only.',
        'paths': ['src/app/foreground.rs run_portable_turn', 'src/app/conversation_inputs.rs submit (steer)']},
    'voice_and_files': {
        'gap': 'Voice and attachments to the entry select Codex; the private Claude route accepts plain text '
               'only. The console itself passes files as path references (no 4 MiB inline images/PDF).',
        'paths': ['src/app/voice.rs handle', 'src/app/conversation_inputs.rs submit',
                  'adapters/claude/code-mode-worker.py contextual_packet']},
    'observer_card_for_entry': {
        'gap': 'Observer cards are produced for interaction targets only, so a long entry history has no card '
               'and the continuity seed keeps only the newest bounded exchanges.',
        'paths': ['src/app/observer.rs', 'scripts/topic_harness_migration.py delta / seed_text']},
}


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


def qualify(root):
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
    for duty, gap in GATEWAY_GAPS.items():
        check(results, duty, 'gap', gap['gap'], exercised=False, paths=gap['paths'])
    return {'schema': 'telecodex.integrator-claude-qualification/v1', 'fixture': str(root),
            'duties': results, 'unexpected': failures,
            'ready': not failures and all(r['status'] == 'ok' for r in results)}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--keep', help='fixture directory to create and keep (default: temporary)')
    args = parser.parse_args(argv)
    if args.keep:
        root = Path(args.keep)
        root.mkdir(parents=True, exist_ok=False, mode=0o700)
        result = qualify(root)
    else:
        with tempfile.TemporaryDirectory(prefix='integrator-claude-') as temp:
            result = qualify(Path(temp))
    json.dump(result, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write('\n')
    return 1 if result['unexpected'] else 0


if __name__ == '__main__':
    sys.exit(main())
