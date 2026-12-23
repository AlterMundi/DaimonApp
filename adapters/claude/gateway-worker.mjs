// One foreground turn on a Gateway-owned pair of pipes.
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { constants } from 'node:fs';
import { request as httpRequest } from 'node:http';
import { access, mkdir, mkdtemp, open, readFile, readdir, realpath, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { homedir, tmpdir } from 'node:os';
import { basename, dirname, isAbsolute, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

import { defaultConsoleSelection, validConsoleDefault } from './console-default.mjs';
import { bodyMatches, createMatrixStatusBroker } from './matrix-broker.mjs';
import { projectSlug, RelocationConflict, relocateTranscript } from './transcript-relocation.mjs';
import { quotaStoppedAgents, runClaudeTurn, SKILL_NAMESPACE, validContinuitySeed } from './turn.mjs';

import { homePublisherRegistration, validHomePublisherSelection } from '../home/registration.mjs';
import { SESSION_GOAL } from '../session-goal.mjs';
import { closed, frames, privateBytes, UUID, writeFrame } from '../worker-pipes.mjs';

const VERSION = 'daimon-gateway.claude-turn/v2';
const HOST_TOOLS = ['Bash', 'Read', 'Write', 'Edit', 'Glob', 'Grep', 'NotebookEdit'];
const exec = promisify(execFile);
const POOL_HELPER = fileURLToPath(new URL('./account-pool.py', import.meta.url));

async function subscriptionPool(profile, operation, request, signal) {
  const process = spawn('/usr/bin/python3', ['-B', POOL_HELPER, operation, profile.accountPoolFile], {
    stdio: ['pipe', 'pipe', 'ignore'], signal: AbortSignal.any([signal, AbortSignal.timeout(20_000)]),
  });
  const done = once(process, 'close');
  let response = '';
  process.stdout.setEncoding('utf8');
  process.stdout.on('data', chunk => { response += chunk; });
  process.stdin.on('error', () => {});
  process.stdin.end(JSON.stringify(request));
  if ((await done)[0] !== 0) throw new Error('Private Claude subscription pool unavailable');
  return response ? JSON.parse(response) : undefined;
}

function withSubscription(profile, account) {
  return { ...profile, binary: account.binary, subscriptionEmail: account.email,
    configurationDirectory: account.configurationDirectory ?? undefined };
}

const SCOPE_HASH = /^[a-f0-9]{64}$/;

function validSkillContinuity(value) {
  const fields = ['layoutRevision'];
  if (Object.hasOwn(value ?? {}, 'previousRevision')) fields.push('previousRevision');
  if (Object.hasOwn(value ?? {}, 'layoutMembers')) fields.push('layoutMembers');
  if (Object.hasOwn(value ?? {}, 'inventoryRevision')) fields.push('inventoryRevision');
  if (!closed(value, fields) || typeof value.layoutRevision !== 'string'
    || !SCOPE_HASH.test(value.layoutRevision)
    || ['previousRevision', 'inventoryRevision'].some(field => fields.includes(field)
      && (typeof value[field] !== 'string' || !SCOPE_HASH.test(value[field])))) return false;
  if (!fields.includes('layoutMembers')) return true;
  const members = value.layoutMembers;
  return members && typeof members === 'object' && !Array.isArray(members)
    && Object.keys(members).length >= 1 && Object.keys(members).length <= 128
    && Object.entries(members).every(([name, hash]) =>
      /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$/.test(name)
      && typeof hash === 'string' && SCOPE_HASH.test(hash));
}

// Earlier DMK server commands (for example the previous runtime release path).
// Sessions recorded under one of them resume; the current command serves them.
function validDmkResumeCommands(value) {
  const commands = value.dmkResumeCommands;
  const current = JSON.stringify(value.sharedDmk?.command);
  return Array.isArray(commands) && commands.length >= 1 && commands.length <= 4
    && new Set(commands.map(command => JSON.stringify(command))).size === commands.length
    && commands.every(command => Array.isArray(command) && command.length >= 2 && command.length <= 8
      && command.every(arg => typeof arg === 'string' && arg.length > 0 && arg.length <= 4096)
      && isAbsolute(command[0]) && JSON.stringify(command) !== current);
}

function turnScope(profile, bytes, skills, foundation, hostTools, fullAccess, controller, sessionInstructions, messaging) {
  const selector = profile.sharedDmk;
  return createHash('sha256')
    .update(JSON.stringify([
      profile.home, profile.cwd, profile.subscriptionEmail ?? null,
      profile.configurationDirectory ?? null, profile.apiKeyFile ?? null,
      selector?.command ?? null, selector?.bodyRef ?? null,
      profile.sharedSkillsDirectory ?? null, skills,
      foundation?.revision ?? null,
      hostTools, fullAccess ? 'bypassPermissions' : false,
      ...(fullAccess ? [{ controller }] : []),
      ...(hostTools.includes('Bash') && profile.hostToolDirectory ? [profile.hostToolDirectory] : []),
      ...(sessionInstructions ? [{ sessionInstructions }] : []),
      ...(messaging ? [{ messaging: messaging.revision }] : []),
    ]))
    .update(bytes)
    .digest('hex');
}

// Resident workers start with an empty environment; resolve home from passwd.
const CONSOLE_TOPICS = join(homedir(), '.config/dm-claude-console/topics.json');

/** Owner-selected console profile for this topic, or undefined. */
async function consoleSelection(topicId) {
  if (typeof topicId !== 'string') return undefined;
  let selected;
  try {
    selected = JSON.parse(await privateBytes(CONSOLE_TOPICS, 16 * 1024));
  } catch {
    return undefined;
  }
  const path = selected?.[topicId];
  return typeof path === 'string' && isAbsolute(path) ? path : undefined;
}

/** Hand this turn to console-worker.py: replay the start frame, then pipe both ways. */
async function runConsole(profilePath, first, input) {
  const child = spawn('/usr/bin/python3', ['-B', join(dirname(new URL(import.meta.url).pathname), 'console-worker.py'),
    '--profile', profilePath], { stdio: ['pipe', 'pipe', 'inherit'] });
  child.stdin.write(JSON.stringify(first) + '\n');
  child.stdout.pipe(process.stdout);
  const forward = (async () => {
    try {
      for await (const frame of input) child.stdin.write(JSON.stringify(frame) + '\n');
    } catch { /* Gateway closed its side */ }
    child.stdin.end();
  })();
  const [code] = await once(child, 'exit');
  void forward;
  process.exitCode = code ?? 1;
}

// A seat-proxied body holds no seat credential: its Claude Code reaches the
// shared pool's seat proxy through a private socket with a placeholder bearer,
// and keeps its transcripts in its own configuration directory.
const SEAT_PROXY_PLACEHOLDER = 'seat-proxy-placeholder-not-a-credential';
const SUBSCRIPTION_TYPES = ['pro', 'max', 'team', 'enterprise'];

function validSeatProxy(value) {
  return closed(value, ['socket', 'subscriptionType']) && typeof value.socket === 'string'
    && isAbsolute(value.socket) && !value.socket.includes('\0') && SUBSCRIPTION_TYPES.includes(value.subscriptionType);
}

function subscribed(profile) {
  return !!(profile?.subscriptionEmail || profile?.seatProxy);
}

async function ownerProfile(path) {
  const value = JSON.parse(await privateBytes(path, 16 * 1024));
  const proxied = Object.hasOwn(value ?? {}, 'seatProxy');
  const subscription = Object.hasOwn(value ?? {}, 'subscriptionEmail');
  const authFields = proxied ? ['seatProxy', 'configurationDirectory']
    : subscription ? ['subscriptionEmail'] : ['configurationDirectory', 'apiKeyFile'];
  const paths = proxied ? [value?.configurationDirectory] : subscription ? [] : [value?.configurationDirectory, value?.apiKeyFile];
  const pool = Object.hasOwn(value ?? {}, 'accountPoolFile') ? ['accountPoolFile'] : [];
  const effort = Object.hasOwn(value ?? {}, 'effort') ? ['effort'] : [];
  const topicModels = Object.hasOwn(value ?? {}, 'topicModels') ? ['topicModels'] : [];
  const validEffort = effort => ['low', 'medium', 'high', 'xhigh', 'max'].includes(effort);
  const validTopicModel = item => closed(item, ['topicId', 'model', 'effort',
    ...(Object.hasOwn(item ?? {}, 'subagentModel') ? ['subagentModel'] : []),
    ...(Object.hasOwn(item ?? {}, 'separateSeat') ? ['separateSeat'] : [])])
    && (!Object.hasOwn(item, 'separateSeat') || item.separateSeat === true)
    && typeof item.topicId === 'string' && /^[1-9][0-9]{0,18}$/.test(item.topicId)
    && typeof item.model === 'string' && /^[a-zA-Z0-9._-]{1,160}$/.test(item.model)
    && validEffort(item.effort)
    && (!Object.hasOwn(item, 'subagentModel') || validSubagentModel(item.subagentModel));
  const displayName = Object.hasOwn(value ?? {}, 'displayName') ? ['displayName'] : [];
  const guidance = Object.hasOwn(value ?? {}, 'bodyGuidanceFile') ? ['bodyGuidanceFile'] : [];
  const memory = Object.hasOwn(value ?? {}, 'sharedDmk') ? ['sharedDmk'] : [];
  const memoryAnchor = Object.hasOwn(value ?? {}, 'dmkResumeCommands') ? ['dmkResumeCommands'] : [];
  const skills = Object.hasOwn(value ?? {}, 'sharedSkillsDirectory') ? ['sharedSkillsDirectory'] : [];
  const skillAnchor = Object.hasOwn(value ?? {}, 'skillResumeAnchor') ? ['skillResumeAnchor'] : [];
  const skillContinuity = Object.hasOwn(value ?? {}, 'skillContinuity') ? ['skillContinuity'] : [];
  const foundation = Object.hasOwn(value ?? {}, 'matrixFoundation') ? ['matrixFoundation'] : [];
  const messaging = Object.hasOwn(value ?? {}, 'matrixMessaging') ? ['matrixMessaging'] : [];
  const homePublisher = Object.hasOwn(value ?? {}, 'homePublisher') ? ['homePublisher'] : [];
  const hostTools = Object.hasOwn(value ?? {}, 'hostTools') ? ['hostTools'] : [];
  const hostToolDirectory = Object.hasOwn(value ?? {}, 'hostToolDirectory') ? ['hostToolDirectory'] : [];
  const budget = Object.hasOwn(value ?? {}, 'maxBudgetUsd') ? ['maxBudgetUsd'] : [];
  const consoleDefault = Object.hasOwn(value ?? {}, 'consoleDefault') ? ['consoleDefault'] : [];
  if (!closed(value, ['sdk', 'binary', 'cwd', 'home', ...authFields, ...pool, ...consoleDefault,
      'cliVersion', 'model', ...effort, ...topicModels, ...displayName, ...guidance, ...memory, ...memoryAnchor, ...skills, ...skillAnchor, ...skillContinuity, ...foundation, ...messaging, ...homePublisher, ...hostTools,
      ...hostToolDirectory, ...budget, 'matrixStatusCommand', 'body'])
      || !closed(value.body, ['beingRef', 'embodimentId', 'incarnationId', 'manifestHash'])
      || (proxied && (subscription || pool.length || !validSeatProxy(value.seatProxy)))
      || (pool.length && (!subscription || typeof value.accountPoolFile !== 'string'
        || !isAbsolute(value.accountPoolFile)))
      || ![value.sdk, value.binary, value.cwd, value.home, ...paths]
        .every(item => typeof item === 'string' && isAbsolute(item))
      || (skills.length > 0 && (typeof value.sharedSkillsDirectory !== 'string'
        || !isAbsolute(value.sharedSkillsDirectory)))
      || (skillAnchor.length > 0 && (!skills.length
        || !Array.isArray(value.skillResumeAnchor)
        || value.skillResumeAnchor.length < 2 || value.skillResumeAnchor.length > 16
        || new Set(value.skillResumeAnchor).size !== value.skillResumeAnchor.length
        || !value.skillResumeAnchor.every(hash => typeof hash === 'string' && /^[a-f0-9]{64}$/.test(hash))))
      || (skillContinuity.length > 0 && (!skills.length || !validSkillContinuity(value.skillContinuity)))
      || (memoryAnchor.length > 0 && (!memory.length || !validDmkResumeCommands(value)))
      || (messaging.length > 0 && !(typeof value.matrixMessaging === 'string'
        ? isAbsolute(value.matrixMessaging)
        : closed(value.matrixMessaging, ['connection', 'objectToolSchemas'])
          && typeof value.matrixMessaging.connection === 'string'
          && isAbsolute(value.matrixMessaging.connection)
          && value.matrixMessaging.objectToolSchemas === true))
      || (homePublisher.length > 0 && !validHomePublisherSelection(value.homePublisher))
      || (hostTools.length > 0 && (!Array.isArray(value.hostTools)
        || value.hostTools.length !== new Set(value.hostTools).size
        || !value.hostTools.every(name => HOST_TOOLS.includes(name))))
      || (hostToolDirectory.length > 0 && (typeof value.hostToolDirectory !== 'string'
        || !isAbsolute(value.hostToolDirectory) || /[:\0\r\n]/.test(value.hostToolDirectory)))
      || (subscription && (typeof value.subscriptionEmail !== 'string'
        || value.subscriptionEmail.length > 254 || !/^[^\s@]+@[^\s@]+$/.test(value.subscriptionEmail)))
      || (guidance.length > 0 && (typeof value.bodyGuidanceFile !== 'string'
        || !isAbsolute(value.bodyGuidanceFile)))
      || (effort.length > 0 && !validEffort(value.effort))
      || (topicModels.length > 0 && (!Array.isArray(value.topicModels)
        || value.topicModels.length > 8 || !value.topicModels.every(validTopicModel)
        || new Set(value.topicModels.map(item => item.topicId)).size !== value.topicModels.length))
      || (displayName.length > 0 && (typeof value.displayName !== 'string'
        || value.displayName !== value.displayName.trim()
        || !/^[\p{L}\p{M}\p{N} .@·_-]{1,80}$/u.test(value.displayName)))
      || (budget.length > 0 && (!Number.isFinite(value.maxBudgetUsd) || value.maxBudgetUsd <= 0))
      || (consoleDefault.length > 0 && !validConsoleDefault(value.consoleDefault))
      || ![value.cliVersion, value.model, ...Object.values(value.body)]
        .every(item => typeof item === 'string' && item.length > 0 && item.length <= 240)
      || !Array.isArray(value.matrixStatusCommand)
      || value.matrixStatusCommand.length < 1 || value.matrixStatusCommand.length > 16
      || !value.matrixStatusCommand.every(item => typeof item === 'string' && item.length <= 4096)
      || !isAbsolute(value.matrixStatusCommand[0])) {
    throw new Error('Invalid owner profile');
  }
  return value;
}

async function bodyGuidance(profile, fullAccess) {
  if (!fullAccess || !profile.bodyGuidanceFile) return undefined;
  const bytes = await privateBytes(profile.bodyGuidanceFile, 16 * 1024);
  const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes).trim();
  if (!text || text.includes('\0')) throw new Error('Invalid body guidance');
  return text;
}

async function sharedDmkBinding(profile) {
  if (!Object.hasOwn(profile, 'sharedDmk')) return undefined;
  if (!closed(profile.sharedDmk, ['command', 'bindingFile', 'bodyRef'])) {
    throw new Error('Invalid shared DMK selection');
  }
  const { command, bindingFile, bodyRef } = profile.sharedDmk;
  if (!Array.isArray(command) || command.length < 2 || command.length > 8
      || !command.every(value => typeof value === 'string' && value.length > 0 && value.length <= 4096)
      || !isAbsolute(command[0]) || typeof bindingFile !== 'string' || !isAbsolute(bindingFile)
      || typeof bodyRef !== 'string' || bodyRef.length < 1 || bodyRef.length > 240) {
    throw new Error('Invalid shared DMK selection');
  }
  const bytes = await privateBytes(bindingFile, 16 * 1024);
  const binding = JSON.parse(bytes);
  if (binding?.schema !== 'hmk.deep-recall.binding/v1'
      || binding.being_ref !== profile.body.beingRef || binding.body_ref !== bodyRef) {
    throw new Error('Shared DMK differs from selected body or being');
  }
  return bytes;
}

async function sharedDmkServer(profile, bytes, directory) {
  const { command } = profile.sharedDmk;
  const snapshot = join(directory, 'binding.json');
  await writeFile(snapshot, bytes, { mode: 0o600, flag: 'wx' });
  return nativeStdio(profile.home, [...command, '--binding', snapshot]);
}

function nativeStdio(home, command) {
  return { type: 'stdio', command: '/usr/bin/env',
    args: ['-i', 'PATH=/usr/bin:/bin', `HOME=${home}`, ...command], alwaysLoad: true };
}

async function matrixFoundation(profile) {
  if (!Object.hasOwn(profile, 'matrixFoundation')) return undefined;
  const selection = profile.matrixFoundation;
  if (!closed(selection, ['command', 'tools'])) throw new Error('Invalid Matrix Foundation selection');
  const { command, tools } = selection;
  if (!Array.isArray(command) || command.length > 32
      || !command.every(arg => typeof arg === 'string' && arg.length > 0 && arg.length <= 8192)
      || typeof command[0] !== 'string' || !isAbsolute(command[0])
      || !Array.isArray(tools) || !tools.length || tools.length > 64
      || !tools.includes('daimon_status')
      || new Set(tools).size !== tools.length
      || !tools.every(name => typeof name === 'string' && /^[a-z][a-z0-9_]{0,63}$/.test(name))) {
    throw new Error('Invalid Matrix Foundation command or catalog');
  }
  const rootAt = command.indexOf('--runtime-root');
  const root = command[rootAt + 1];
  if (rootAt < 1 || command.lastIndexOf('--runtime-root') !== rootAt || !root || !isAbsolute(root)) {
    throw new Error('Matrix Foundation runtime root required');
  }
  const bytes = await privateBytes(join(root, 'client.json'), 16 * 1024);
  const { schema, expected_server, capability } = JSON.parse(bytes);
  const now = Date.now();
  if (schema !== 'dm.local.client-config/v3'
      || expected_server?.embodiment_id !== profile.body.embodimentId
      || expected_server?.incarnation_id !== profile.body.incarnationId
      || capability?.status !== 'active'
      || !Number.isSafeInteger(capability.not_before_ms) || capability.not_before_ms > now
      || !Number.isSafeInteger(capability.not_after_ms) || capability.not_after_ms <= now) {
    throw new Error('Matrix Foundation grant differs from the selected live body');
  }
  const revision = createHash('sha256').update(JSON.stringify([command, [...tools].sort()])).update(bytes).digest('hex');
  return { server: nativeStdio(profile.home, command), tools, revision };
}

async function matrixMessaging(profile, fullAccess) {
  if (!fullAccess || !profile.matrixMessaging) return undefined;
  const selection = profile.matrixMessaging;
  const objectToolSchemas = typeof selection !== 'string';
  const connectionBytes = await privateBytes(objectToolSchemas ? selection.connection : selection, 128 * 1024);
  const { command } = JSON.parse(connectionBytes);
  const bindingFile = Array.isArray(command) ? command.at(-1) : undefined;
  const moduleArgs = ['-I', '-m', 'daimon_matrix.agent_chat', '--binding'];
  if (!Array.isArray(command) || command.length !== 6
      || !command.every(arg => typeof arg === 'string' && arg.length > 0 && arg.length <= 4096)
      || !isAbsolute(command[0]) || !isAbsolute(bindingFile)
      || !moduleArgs.every((arg, index) => command[index + 1] === arg)) {
    throw new Error('Invalid native Matrix messaging connection');
  }
  const bindingBytes = await privateBytes(bindingFile, 16 * 1024);
  const binding = JSON.parse(bindingBytes);
  if (binding.schema !== 'dm.agent-chat.binding/v1'
      || typeof binding.client_config !== 'string' || !isAbsolute(binding.client_config)) {
    throw new Error('Invalid native Matrix messaging binding');
  }
  const clientBytes = await privateBytes(binding.client_config, 16 * 1024);
  const { schema, expected_server, capability, runtime_id } = JSON.parse(clientBytes);
  const observerArgs = profile.matrixStatusCommand;
  const observerIndex = observerArgs.indexOf('--binding');
  if (observerIndex < 1 || observerArgs.lastIndexOf('--binding') !== observerIndex
      || !observerArgs.includes('--body-status')) {
    throw new Error('Messaging requires an authenticated Matrix observation binding');
  }
  const observerBytes = await privateBytes(observerArgs[observerIndex + 1], 32 * 1024);
  const observer = JSON.parse(observerBytes);
  const observed = observer.observation;
  if (!observed?.client_config || typeof binding.socket !== 'string' || !isAbsolute(binding.socket)
      || typeof observed.socket !== 'string' || !isAbsolute(observed.socket)) {
    throw new Error('Matrix messaging and identity observation socket selections required');
  }
  const [messagingSocket, observationSocket] = await Promise.all([
    realpath(binding.socket), realpath(observed.socket),
  ]);
  // Cluster serves the signed Tribe view alongside the base Matrix view under
  // the same runtime writer. Keep both clients bound to that exact runtime.
  const standaloneTribe = basename(observationSocket) === 'matrix.sock'
    && messagingSocket === join(dirname(observationSocket), 'tribe.sock');
  if ((messagingSocket !== observationSocket && !standaloneTribe)
      || !(await stat(messagingSocket)).isSocket() || !(await stat(observationSocket)).isSocket()) {
    throw new Error('Matrix messaging and identity observation must use the same runtime');
  }
  const observedClient = JSON.parse(await privateBytes(observed.client_config, 16 * 1024));
  const methods = ['messaging.delivery', 'messaging.inbox', 'messaging.reply', 'messaging.send'];
  const now = Date.now();
  const timed = capability?.schema === 'dm.local.capability/v1';
  const validity = timed ? capability : capability?.validity;
  const valid = Number.isSafeInteger(validity?.not_before_ms) && validity.not_before_ms <= now
    && (timed ? Number.isSafeInteger(validity.not_after_ms) && now < validity.not_after_ms
      : capability?.schema === 'dm.local.capability/v2'
        && closed(validity, ['mode', 'not_before_ms']) && validity.mode === 'until-revoked');
  if (schema !== 'dm.local.client-config/v3'
      || observedClient.schema !== schema
      || observer.source?.being_ref !== profile.body.beingRef
      || observer.source?.embodiment_id !== profile.body.embodimentId
      || typeof runtime_id !== 'string' || runtime_id !== observedClient.runtime_id
      || expected_server?.embodiment_id !== profile.body.embodimentId
      || expected_server?.incarnation_id !== profile.body.incarnationId
      || !['body_ref', 'embodiment_id', 'incarnation_id', 'principal_id'].every(name =>
        typeof expected_server?.[name] === 'string'
        && expected_server[name] === observedClient.expected_server?.[name])
      || !valid || capability?.status !== 'active' || !Array.isArray(capability.methods)
      || JSON.stringify([...capability.methods].sort()) !== JSON.stringify(methods)) {
    throw new Error('Matrix messaging grant differs from the selected live body');
  }
  return {
    server: nativeStdio(profile.home, [command[0], ...moduleArgs, bindingFile, 'mcp',
      ...(objectToolSchemas ? ['--object-tool-schemas'] : [])]),
    objectToolSchemas,
    tools: methods.map(method => method.replace('.', '_')),
    revision: createHash('sha256').update(connectionBytes).update(bindingBytes).update(clientBytes)
      .update(observerBytes).digest('hex'),
  };
}

async function probeFoundation(server, body, cwd, signal) {
  const deadline = AbortSignal.any([signal, AbortSignal.timeout(8_000)]);
  const child = spawn(server.command, server.args, { cwd, signal: deadline, stdio: ['pipe', 'pipe', 'ignore'] });
  const exited = once(child, 'close').catch(() => undefined);
  const input = frames(child.stdout);
  const send = request => writeFrame(child.stdin, { jsonrpc: '2.0', ...request }, deadline);
  child.stdin.on('error', () => child.kill());
  try {
    await send({ id: 1, method: 'initialize', params: {
      protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'daimon-gateway', version: '2' },
    } });
    const { value: initialized } = await input.next();
    if (initialized?.id !== 1 || initialized.result?.protocolVersion !== '2025-06-18') return false;
    await send({ method: 'notifications/initialized' });
    await send({ id: 2, method: 'tools/call', params: { name: 'daimon_status', arguments: {} } });
    const { value: observed } = await input.next();
    const status = observed?.result;
    return observed?.id === 2 && status?.isError === false && status.structuredContent?.ok === true
      && bodyMatches(status.structuredContent.result, body);
  } finally {
    child.stdin.end();
    child.kill();
    await exited;
  }
}

function skillFrontmatter(bytes, digest) {
  const text = bytes.toString('utf8');
  // Preserve unknown native metadata verbatim. Only the conventional
  // metadata.version string is ignored. Malformed headers stay revision-bound.
  if (!/^\uFEFF?---/.test(text)) return null;
  const header = /^---\r?\n([\s\S]*?)^---[ \t]*(?:\r?\n|$)/m.exec(text);
  if (!header || header.index !== 0) return digest;
  const lines = header[1].split(/\r?\n/);
  const validScalar = value => /^"(?:[^"\\]|\\.)*"$/.test(value)
    || /^'(?:[^']|'')*'$/.test(value)
    || /^[A-Za-z0-9_./@%+()][^\r\n]*$/.test(value);
  let metadata = false;
  const topKeys = new Set();
  const metadataKeys = new Set();
  for (const [index, line] of lines.entries()) {
    if (!line) continue;
    const field = /^( {2})?([A-Za-z0-9_-]+):(?: (.+))?$/.exec(line);
    if (!field) return header[1];
    const [, indent, key, value] = field;
    const keys = indent ? metadataKeys : topKeys;
    if (keys.has(key) || (indent && !metadata)) return header[1];
    keys.add(key);
    if (!indent) metadata = key === 'metadata' && value === undefined;
    if (value === undefined ? !!indent || !metadata : !validScalar(value)) return header[1];
    if (indent && key === 'version' && /^"[0-9]+(?:\.[0-9]+)+(?:[-+][A-Za-z0-9.]+)?"$/.test(value)) {
      lines[index] = ['metadata.version', 'semver'];
    }
  }
  return lines;
}

async function sharedSkillInventory(root) {
  if (!root) return { names: [], revision: null, layoutRevision: null };
  const names = [];
  const revision = createHash('sha256');
  const layout = createHash('sha256');
  const layoutMembers = Object.create(null);
  for (const name of (await readdir(root)).sort()) {
    if (name.startsWith('.')) continue;
    const file = join(root, name, 'SKILL.md');
    const entry = await stat(file).catch(error => {
      if (error.code === 'ENOENT' || error.code === 'ENOTDIR') return null;
      throw error;
    });
    if (!entry?.isFile()) continue;
    const path = await realpath(file);
    const bytes = await readFile(path);
    const digest = createHash('sha256').update(bytes).digest('hex');
    revision.update(JSON.stringify([name, path, digest]));
    const member = JSON.stringify([name, path, skillFrontmatter(bytes, digest)]);
    layout.update(member);
    layoutMembers[name] = createHash('sha256').update(member).digest('hex');
    names.push(`${SKILL_NAMESPACE}:${name}`);
  }
  if (!names.length) throw new Error('Selected shared skills directory is empty');
  return { names, revision: revision.digest('hex'), layoutRevision: layout.digest('hex'), layoutMembers };
}

function compatibleSkillLayout(continuity, inventory) {
  return continuity && (continuity.layoutRevision === inventory.layoutRevision
    || (continuity.layoutMembers && Object.entries(continuity.layoutMembers)
      .every(([name, hash]) => inventory.layoutMembers?.[name] === hash)));
}

function skillScopeRevision(profile, inventory) {
  const continuity = profile.skillContinuity;
  if (compatibleSkillLayout(continuity, inventory)) {
    return continuity.previousRevision ?? 'skill-layout/v1:' + continuity.layoutRevision;
  }
  const anchor = profile.skillResumeAnchor;
  return anchor?.includes(inventory.revision) ? anchor[0] : inventory.revision;
}

async function sharedSkillPlugin(root, names, directory) {
  const path = join(directory, 'shared-skills');
  const manifest = join(path, '.claude-plugin');
  await mkdir(manifest, { recursive: true });
  await writeFile(join(manifest, 'plugin.json'), JSON.stringify({ name: SKILL_NAMESPACE, version: '1.0.0' }),
    { mode: 0o600, flag: 'wx' });
  await symlink(root, join(path, 'skills'), 'dir');
  return { path, names };
}

// A proxied session's turn answers a person's message: its Gateway input id
// is the pool brake's proof for the seat proxy (seat-proxy.py turn-origin).
async function declareProof(profile, native, proof) {
  if (!profile.seatProxy) return false;
  const body = JSON.stringify({ session: native, proof });
  return new Promise(resolve => {
    const request = httpRequest({ socketPath: profile.seatProxy.socket, method: 'POST', path: '/daimon/turn-origin',
      headers: { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) }, timeout: 3000 },
    response => { response.resume(); resolve(response.statusCode === 204); });
    request.on('error', () => resolve(false));
    request.on('timeout', () => { request.destroy(); resolve(false); });
    request.end(body);
  });
}

async function providerEnvironment(profile, signal) {
  const env = {
    PATH: '/usr/bin:/bin', HOME: profile.home, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1',
  };
  if (profile.seatProxy) {
    Object.assign(env, {
      CLAUDE_CONFIG_DIR: profile.configurationDirectory,
      ANTHROPIC_UNIX_SOCKET: profile.seatProxy.socket, ANTHROPIC_BASE_URL: 'http://localhost',
      CLAUDE_CODE_OAUTH_TOKEN: SEAT_PROXY_PLACEHOLDER,
      CLAUDE_CODE_SUBSCRIPTION_TYPE: profile.seatProxy.subscriptionType,
    });
  } else if (profile.apiKeyFile) {
    const key = (await privateBytes(profile.apiKeyFile, 4096)).toString('utf8').trim();
    if (!/^[!-~]+$/.test(key)) throw new Error('Invalid provider credential');
    env.ANTHROPIC_API_KEY = key;
    env.CLAUDE_CONFIG_DIR = profile.configurationDirectory;
  } else if (profile.configurationDirectory) {
    env.CLAUDE_CONFIG_DIR = profile.configurationDirectory;
  }
  const { stdout } = await exec(profile.binary, ['auth', 'status'], {
    cwd: profile.cwd, env, signal, timeout: 5000, maxBuffer: 8192,
  });
  const auth = JSON.parse(stdout);
  const selected = profile.seatProxy
    ? auth.authMethod === 'oauth_token' && auth.apiKeySource == null
    : profile.subscriptionEmail
    ? auth.authMethod === 'claude.ai' && auth.email === profile.subscriptionEmail && auth.apiKeySource == null
    : auth.authMethod === 'api_key' && auth.apiKeySource === 'ANTHROPIC_API_KEY';
  if (auth.loggedIn !== true || auth.apiProvider !== 'firstParty' || !selected) {
    throw new Error('Selected Claude authentication unavailable');
  }
  return env;
}

// A topic's subagent model: a cheaper model its native subagents must use.
// Fable is refused here, so an expensive topic can never fan out to Fable.
function validSubagentModel(model) {
  return typeof model === 'string' && /^[a-zA-Z0-9._-]{1,160}$/.test(model) && !/fable/i.test(model);
}

function topicProfile(profile, topicId) {
  const selection = profile.topicModels?.find(item => item.topicId === topicId);
  return selection ? {
    ...profile, model: selection.model, effort: selection.effort,
    ...(selection.subagentModel ? { subagentModel: selection.subagentModel } : {}),
    ...(selection.separateSeat === true ? { separateSeat: true } : {}),
  } : profile;
}

// CLAUDE_CODE_SUBAGENT_MODEL alone is only the default; with
// CLAUDE_CODE_SUBAGENT_MODEL_FORCE Claude Code ignores the Agent tool's model
// argument, "inherit" and agent definitions, so every subagent uses it.
function applySubagentModel(env, profile) {
  if (!profile.subagentModel) return env;
  env.CLAUDE_CODE_SUBAGENT_MODEL = profile.subagentModel;
  env.CLAUDE_CODE_SUBAGENT_MODEL_FORCE = '1';
  return env;
}

const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];
const MODEL_LABEL = /^[a-zA-Z0-9._[\]-]{1,160}$/;

// The owner's per-session choice, sent by Gateway for this turn only. It
// changes neither the native session nor its continuity scope.
function validSelection(selection) {
  const fields = ['model', 'effort'].filter(key => Object.hasOwn(selection ?? {}, key));
  return fields.length > 0 && closed(selection, fields)
    && (!fields.includes('model') || (typeof selection.model === 'string' && MODEL_LABEL.test(selection.model)))
    && (!fields.includes('effort') || EFFORTS.includes(selection.effort));
}

function selectedProfile(profile, selection) {
  if (selection === undefined) return profile;
  return {
    ...profile,
    ...(selection.model === undefined ? {} : { model: selection.model }),
    ...(selection.effort === undefined ? {} : { effort: selection.effort }),
  };
}

/**
 * The account whose capacity a quota continuation depends on. With the
 * account pool, that is the slot pinned to the native session, not the
 * profile account; `failover` selects the slot a resume would be offered
 * instead (only when the owner enabled failover and the pinned slot is
 * limited). Read-only: nothing is pinned or moved.
 */
async function capacityAccount(profile, native, failover) {
  if (native === undefined) return failover ? undefined : { profile };
  if (!UUID.test(native)) throw new Error('Invalid Claude session identity');
  if (!profile.accountPoolFile) return failover ? undefined : { profile };
  // A decision checks candidate logins in turn; the pool call bounds it.
  const status = await subscriptionPool(profile, 'capacity', {
    native, home: profile.home, workspace: profile.cwd,
    original: { email: profile.subscriptionEmail, configurationDirectory: profile.configurationDirectory ?? null,
      binary: profile.binary },
  }, AbortSignal.timeout(failover ? 20_000 : 8000));
  const account = failover ? status?.failover : status?.pinned;
  if (typeof account?.email !== 'string' || typeof account.binary !== 'string') return undefined;
  const slot = typeof account.slot === 'string' && /^[a-z0-9][a-z0-9-]{0,31}$/.test(account.slot)
    ? account.slot : undefined;
  return { profile: withSubscription(profile, account), slot,
    ...(failover && status?.decision ? { decision: status.decision } : {}) };
}

async function observeRuntime(path, topicId, native, failover = false) {
  const owner = topicProfile(await ownerProfile(path), topicId);
  if (!owner.subscriptionEmail) return {};
  if (failover) return observeFailover(owner, native);
  const target = await capacityAccount(owner, native, failover);
  if (!target) return {};
  const usage = await observeUsage(target.profile);
  return target.slot && Object.keys(usage).length ? { ...usage, slot: target.slot } : usage;
}

// Each pool slot is tried at most once per probe.
const FAILOVER_CANDIDATES = 7;
// Gateway waits up to 60 s for the whole probe; a new candidate starts only
// while a full usage read still fits.
const FAILOVER_PROBE_MS = 25_000;

function usageObservations(usage) {
  const rows = [];
  for (const [field, window] of [['session', 'five_hour'], ['weekly', 'seven_day']]) {
    const reading = usage[field];
    if (!Number.isFinite(reading?.available) || !Number.isSafeInteger(reading.resets_at)) continue;
    rows.push({ window, utilization: (100 - reading.available) / 100, resetsAt: reading.resets_at,
      status: reading.available > 0 ? 'allowed' : 'rejected' });
  }
  return rows;
}

// Verify the broker's decision with each chosen slot's own /usage reading.
// A reading is recorded for that slot, so an exhausted candidate is excluded
// from the next decision and the following candidate is tried, until one has
// room in both windows or the authorized slots are exhausted.
async function observeFailover(owner, native) {
  const deadline = Date.now() + FAILOVER_PROBE_MS;
  for (let attempt = 0; attempt < FAILOVER_CANDIDATES && Date.now() < deadline; attempt += 1) {
    const target = await capacityAccount(owner, native, true);
    if (!target?.slot || target.decision?.schema !== 'claude-pool-decision/v1') return {};
    const usage = await observeUsage(target.profile);
    const observations = usageObservations(usage);
    if (observations.length) {
      await subscriptionPool(owner, 'observe', {
        configurationDirectory: target.profile.configurationDirectory, observations,
      }, AbortSignal.timeout(8000));
    }
    if (observations.length === 2 && observations.every(row => row.status === 'allowed')) {
      return { ...usage, slot: target.slot, decision: { schema: target.decision.schema,
        revision: target.decision.revision, action: target.decision.action, target: target.decision.target } };
    }
    if (!observations.length) return {};
  }
  return {};
}

async function observeUsage(profile) {
  // A proxied body's usage is recorded centrally by the seat proxy.
  if (profile.seatProxy) return {};
  const deadline = AbortSignal.timeout(10000);
  const env = await providerEnvironment(profile, deadline);
  // The SDK suppresses account-limit retrieval under this option. The
  // observer explicitly reads /usage and does not submit model work.
  delete env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC;
  const { query } = await import(pathToFileURL(profile.sdk));
  const abortController = new AbortController();
  const cancel = () => abortController.abort();
  deadline.addEventListener('abort', cancel, { once: true });
  let permit;
  const ready = new Promise(resolve => { permit = resolve; });
  const prompt = (async function* () {
    if (!await ready) return;
    // This is a fixed account query. No caller text can enter this session.
    yield { type: 'user', parent_tool_use_id: null, message: { role: 'user', content: '/usage' } };
  })();
  const native = query({ prompt, options: {
    abortController, env, cwd: profile.cwd, pathToClaudeCodeExecutable: profile.binary,
    model: profile.model, effort: profile.effort, tools: [], settingSources: [],
    persistSession: false, strictMcpConfig: true,
  } });
  try {
    const { account, claude_code_version: cliVersion } = await native.initializationResult();
    if (cliVersion !== profile.cliVersion || account?.email !== profile.subscriptionEmail
        || account.apiProvider !== 'firstParty' || !account.subscriptionType || account.apiKeySource != null
        || !(await native.supportedCommands()).some(command => /^\/?usage$/.test(command.name))) return {};
    permit(true);
    let model, weekly, session;
    for await (const event of native) {
      if (event.type === 'system' && event.subtype === 'init'
          && typeof event.model === 'string' && /^claude-[a-z0-9-]{1,96}$/.test(event.model)) {
        model = event.model;
      }
      if (event.type === 'assistant') {
        const limits = event.usage_report?.rate_limits?.limits;
        if (Array.isArray(limits)) {
          const readWindow = (kind, group) => {
            const matches = limits.filter(window => window?.kind === kind && window.group === group
              && window.scope == null && Number.isFinite(window.percent) && window.percent >= 0 && window.percent <= 100);
            if (matches.length !== 1) return;
            const reset = Date.parse(matches[0].resets_at);
            if (Number.isFinite(reset) && reset > Date.now()) {
              return { available: 100 - matches[0].percent, resets_at: Math.floor(reset / 1000) };
            }
          };
          weekly = readWindow('weekly_all', 'weekly');
          session = readWindow('session', 'session');
        }
      }
      if (event.type === 'result') {
        if (event.subtype === 'success' && event.is_error === false && event.local_command === 'usage'
            && event.duration_api_ms === 0) return { model, weekly, session };
        return {};
      }
    }
    return {};
  } finally {
    permit(false);
    native.close();
    deadline.removeEventListener('abort', cancel);
  }
}

async function observeCommands(path) {
  const profile = await ownerProfile(path);
  const deadline = AbortSignal.timeout(4500);
  const env = await providerEnvironment(profile, deadline);
  const { query } = await import(pathToFileURL(profile.sdk));
  const abortController = new AbortController();
  const cancel = () => abortController.abort();
  deadline.addEventListener('abort', cancel, { once: true });
  // The SDK can report its command metadata during initialization, before any prompt.
  const native = query({ prompt: (async function* () {})(), options: {
    abortController, env, cwd: profile.cwd, pathToClaudeCodeExecutable: profile.binary,
    model: profile.model, effort: profile.effort, tools: [], settingSources: [],
    persistSession: false, strictMcpConfig: true,
  } });
  try {
    const { claude_code_version: version } = await native.initializationResult();
    if (version !== profile.cliVersion) throw new Error('Selected Claude version changed');
    const commands = (await native.supportedCommands())
      .map(({name}) => typeof name === 'string' ? name.replace(/^\//, '') : '')
      .filter(name => /^[a-z0-9][a-z0-9_-]{0,63}$/.test(name));
    return [...new Set(commands)].sort().slice(0, 128);
  } finally {
    native.close();
    deadline.removeEventListener('abort', cancel);
  }
}

async function observeModels(path) {
  const profile = await ownerProfile(path);
  const deadline = AbortSignal.timeout(9000);
  const env = await providerEnvironment(profile, deadline);
  const { query } = await import(pathToFileURL(profile.sdk));
  const abortController = new AbortController();
  const cancel = () => abortController.abort();
  deadline.addEventListener('abort', cancel, { once: true });
  // Catalog metadata only: no prompt is ever submitted to this query.
  const native = query({ prompt: (async function* () {})(), options: {
    abortController, env, cwd: profile.cwd, pathToClaudeCodeExecutable: profile.binary,
    model: profile.model, effort: profile.effort, tools: [], settingSources: [],
    persistSession: false, strictMcpConfig: true,
  } });
  try {
    const { claude_code_version: version } = await native.initializationResult();
    if (version !== profile.cliVersion) throw new Error('Selected Claude version changed');
    return modelCatalog(await native.supportedModels());
  } finally {
    native.close();
    deadline.removeEventListener('abort', cancel);
  }
}

const VERSION_LABEL = /^\d{1,4}\.\d{1,4}\.\d{1,6}(?:[-+][0-9A-Za-z.-]{1,32})?$/;

/** The selected Claude Code CLI version, as the native binary reports it. */
async function binaryVersion(binary, home) {
  try {
    const { stdout } = await exec(binary, ['--version'], {
      env: { PATH: '/usr/bin:/bin', HOME: home, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1' },
      timeout: 4000, maxBuffer: 1024,
    });
    const version = stdout.trim().split(/\s/)[0];
    return VERSION_LABEL.test(version) ? version : undefined;
  } catch {
    return undefined;
  }
}

/** Context occupied by the latest main-chain reply in the native transcript. */
async function transcriptContext(configDirectory, workspace, sessionId) {
  const path = join(configDirectory, 'projects', projectSlug(workspace), sessionId + '.jsonl');
  const LIMIT = 512 * 1024;
  let file;
  try {
    file = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW);
    const { size } = await file.stat();
    const length = Math.min(size, LIMIT);
    const bytes = Buffer.alloc(length);
    await file.read({ buffer: bytes, offset: 0, length, position: size - length });
    const lines = bytes.toString('utf8').split('\n');
    for (let index = lines.length - 1; index >= (size > LIMIT ? 1 : 0); index--) {
      let record;
      try { record = JSON.parse(lines[index]); } catch { continue; }
      const usage = record?.message?.usage;
      if (record?.type !== 'assistant' || record.isSidechain === true || record.message.model === '<synthetic>'
          || !usage || typeof usage !== 'object') continue;
      const counts = ['input_tokens', 'cache_creation_input_tokens', 'cache_read_input_tokens', 'output_tokens']
        .map(key => usage[key] ?? 0);
      if (!counts.every(count => Number.isSafeInteger(count) && count >= 0)) return undefined;
      return { tokens: counts.reduce((sum, count) => sum + count, 0) };
    }
  } catch {
    // A missing or unreadable transcript only omits context usage.
  } finally {
    await file?.close();
  }
  return undefined;
}

function poolWindows(windows) {
  const limits = {};
  for (const name of ['five_hour', 'seven_day']) {
    const window = windows?.[name];
    if (!window || !Number.isSafeInteger(window.resetsAt) || window.resetsAt * 1000 <= Date.now()) continue;
    const used = window.status === 'rejected' ? 100
      : Number.isFinite(window.utilization) && window.utilization >= 0 ? Math.min(window.utilization * 100, 100)
        : undefined;
    if (used !== undefined) {
      limits[name] = { usedPercent: Math.round(used * 10) / 10, resetsAt: window.resetsAt,
        ...(Number.isSafeInteger(window.observedAt) && window.observedAt > 0 ? { observedAt: window.observedAt } : {}) };
    }
  }
  return Object.keys(limits).length ? limits : undefined;
}

const CONSOLE_STATE = join(homedir(), '.local/state/dm-claude-console');

/** Windows the console's own status line last reported, with the time each was seen. */
async function consoleWindows(topicId) {
  let record;
  try {
    record = JSON.parse(await privateBytes(join(CONSOLE_STATE, topicId, 'statusline.json'), 16 * 1024));
  } catch {
    return {};
  }
  const limits = {};
  for (const name of ['five_hour', 'seven_day']) {
    const window = record?.limits?.[name];
    if (Number.isFinite(window?.usedPercent) && window.usedPercent >= 0 && window.usedPercent <= 100
        && Number.isSafeInteger(window.resetsAt) && window.resetsAt * 1000 > Date.now()
        && Number.isSafeInteger(window.observedAt) && window.observedAt > 0) {
      limits[name] = { usedPercent: window.usedPercent, resetsAt: window.resetsAt, observedAt: window.observedAt };
    }
  }
  return { limits, sessionId: UUID.test(record?.sessionId ?? '') ? record.sessionId : undefined,
    model: typeof record?.model === 'string' && MODEL_LABEL.test(record.model) ? record.model : undefined };
}

const BACKGROUND_READER = fileURLToPath(new URL('./console-background.py', import.meta.url));
const BACKGROUND_KINDS = ['agent', 'shell'];

/**
 * Running background agents and commands of this topic's resident console,
 * read from its transcript by console-background.py. Read-only and bounded;
 * undefined when nothing runs or the reading is unavailable.
 */
async function consoleBackground(topicId, sessionId) {
  const child = spawn('/usr/bin/python3', ['-B', BACKGROUND_READER, join(CONSOLE_STATE, topicId)],
    { stdio: ['ignore', 'pipe', 'ignore'], env: { PATH: '/usr/bin:/bin' }, timeout: 5000 });
  let out = '';
  child.stdout.on('data', chunk => { if (out.length <= 64 * 1024) out += chunk; });
  const [code] = await once(child, 'close');
  let value;
  try {
    value = code === 0 && out.length <= 64 * 1024 ? JSON.parse(out) : undefined;
  } catch {
    return undefined;
  }
  if (value?.schema !== 'dm.claude.background/v1' || value.resident !== true || !Array.isArray(value.items)
      || (sessionId && value.sessionId !== sessionId) || value.items.length > 10
      || !Number.isSafeInteger(value.overflow) || value.overflow < 0) return undefined;
  const items = value.items.filter(item => BACKGROUND_KINDS.includes(item?.kind)
    && typeof item.description === 'string' && item.description.length > 0 && [...item.description].length <= 80
    && (item.startedAt === null || Number.isSafeInteger(item.startedAt)))
    .map(({ kind, description, startedAt }) => ({ kind, description, ...(startedAt ? { startedAt } : {}) }));
  if (items.length !== value.items.length || !items.length) return undefined;
  return { items, overflow: value.overflow };
}

/** The newer reading of each window. */
function newest(...sources) {
  const limits = {};
  for (const source of sources) {
    for (const [name, window] of Object.entries(source ?? {})) {
      if (!limits[name] || (window.observedAt ?? 0) > (limits[name].observedAt ?? 0)) limits[name] = window;
    }
  }
  return Object.keys(limits).length ? limits : undefined;
}

/**
 * Read-only status of one topic's selected Claude execution. It starts no
 * Claude session and submits nothing. It names a pool slot, never an account.
 */
async function observeStatus(path, request) {
  if (!closed(request, ['topicId', 'sessionId', 'workspace']) || typeof request.topicId !== 'string'
      || !/^[1-9][0-9]{0,18}$/.test(request.topicId)
      || (request.sessionId !== null && !UUID.test(request.sessionId ?? ''))
      || typeof request.workspace !== 'string' || !isAbsolute(request.workspace)) {
    throw new Error('Invalid status request');
  }
  const base = await ownerProfile(path);
  const label = value => typeof value === 'string' && MODEL_LABEL.test(value) ? value : undefined;
  const effort = value => EFFORTS.includes(value) ? value : undefined;
  const consolePath = await consoleSelection(request.topicId);
  let status;
  let configDirectory;
  let workspace = request.workspace;
  if (consolePath) {
    const selected = JSON.parse(await privateBytes(consolePath, 16 * 1024));
    if (String(selected?.topicId) !== request.topicId || typeof selected.binary !== 'string'
        || !isAbsolute(selected.binary) || typeof selected.home !== 'string' || !isAbsolute(selected.home)) {
      throw new Error('Selected console does not match this topic');
    }
    status = {
      // Code Mode is the console default; a profile opts out with false.
      mode: selected.codeMode !== false ? 'code_mode' : 'console',
      model: label(selected.model), effort: effort(selected.effort),
      cliVersion: await binaryVersion(selected.binary, selected.home),
      sameAccount: typeof base.subscriptionEmail === 'string'
        && selected.subscriptionEmail === base.subscriptionEmail,
    };
    configDirectory = typeof selected.configurationDirectory === 'string' && isAbsolute(selected.configurationDirectory)
      ? selected.configurationDirectory : join(selected.home, '.claude');
    if (typeof selected.workspace === 'string' && isAbsolute(selected.workspace)) workspace = selected.workspace;
    const reported = await consoleWindows(request.topicId);
    let pooled;
    if (typeof selected.accountPoolFile === 'string' && isAbsolute(selected.accountPoolFile) && request.sessionId) {
      // A pooled console pins each native session to one slot, as the SDK worker does.
      const pinned = await subscriptionPool({ accountPoolFile: selected.accountPoolFile }, 'session',
        { native: request.sessionId, email: base.subscriptionEmail }, AbortSignal.timeout(8000)).catch(() => undefined);
      if (typeof pinned?.slot === 'string' && /^[a-z0-9][a-z0-9-]{0,31}$/.test(pinned.slot)) {
        status.slot = pinned.slot;
        status.sameAccount = pinned.sameAccount === true;
        configDirectory = typeof pinned.configurationDirectory === 'string'
          ? pinned.configurationDirectory : join(selected.home, '.claude');
        pooled = poolWindows(pinned.windows);
      }
    } else if (base.accountPoolFile && typeof selected.configurationDirectory === 'string') {
      // A console is pinned to one configuration directory, which is one pool slot.
      const slot = await subscriptionPool(base, 'config', { configurationDirectory: selected.configurationDirectory,
        email: selected.subscriptionEmail }, AbortSignal.timeout(8000)).catch(() => undefined);
      if (slot?.sameAccount === true && typeof slot.slot === 'string' && /^[a-z0-9][a-z0-9-]{0,31}$/.test(slot.slot)) {
        status.slot = slot.slot;
        pooled = poolWindows(slot.windows);
      }
    }
    status.limits = newest(pooled, reported.limits);
    if (reported.model && reported.sessionId === request.sessionId) status.model = reported.model;
    // Background work outlives the turn only in a resident console.
    status.background = await consoleBackground(request.topicId, request.sessionId);
  } else {
    const profile = topicProfile(base, request.topicId);
    status = { mode: 'sdk', model: label(profile.model), effort: effort(profile.effort),
      cliVersion: VERSION_LABEL.test(profile.cliVersion ?? '') ? profile.cliVersion : undefined, sameAccount: true };
    configDirectory = profile.configurationDirectory ?? join(profile.home, '.claude');
    if (profile.accountPoolFile && request.sessionId) {
      const pinned = await subscriptionPool(profile, 'session',
        { native: request.sessionId, email: profile.subscriptionEmail }, AbortSignal.timeout(8000));
      if (typeof pinned?.slot === 'string' && /^[a-z0-9][a-z0-9-]{0,31}$/.test(pinned.slot)) {
        status.slot = pinned.slot;
        status.sameAccount = pinned.sameAccount === true;
        configDirectory = typeof pinned.configurationDirectory === 'string'
          ? pinned.configurationDirectory : join(profile.home, '.claude');
        status.limits = poolWindows(pinned.windows);
      }
    }
  }
  if (request.sessionId) status.context = await transcriptContext(configDirectory, workspace, request.sessionId);
  return Object.fromEntries(Object.entries(status).filter(([, value]) => value !== undefined));
}

function modelCatalog(models) {
  const rows = [];
  for (const model of Array.isArray(models) ? models : []) {
    if (typeof model?.value !== 'string' || !MODEL_LABEL.test(model.value)
        || rows.some(row => row.value === model.value)) continue;
    rows.push({
      value: model.value,
      ...(typeof model.resolvedModel === 'string' && MODEL_LABEL.test(model.resolvedModel)
        ? { resolved: model.resolvedModel } : {}),
      efforts: Array.isArray(model.supportedEffortLevels)
        ? EFFORTS.filter(level => model.supportedEffortLevels.includes(level)) : [],
    });
  }
  return rows.slice(0, 32);
}

async function main() {
  const [flag, path, ...extra] = process.argv.slice(2);
  if (flag === '--console-inventory' && path === undefined) {
    const child = spawn('/usr/bin/python3', ['-B',
      join(dirname(new URL(import.meta.url).pathname), 'console-worker.py'), flag],
      { stdio: ['ignore', 'inherit', 'inherit'] });
    const [code] = await once(child, 'exit');
    process.exitCode = code ?? 1;
    return;
  }
  if (flag === '--console-lifecycle' && extra.length === 0) {
    const request = (await frames(process.stdin).next()).value;
    const observe = request?.action === 'observe_original';
    const keys = ['topicId', 'sessionId', 'workspace', 'action'];
    if (observe) keys.push('inputId', 'originalText', 'attemptFinishedUnix');
    if (!closed(request, keys)
        || !/^[1-9][0-9]{0,18}$/.test(request.topicId ?? '')
        || !UUID.test(request.sessionId) || typeof request.workspace !== 'string'
        || !isAbsolute(request.workspace) || !['health', 'park', 'observe_original'].includes(request.action)
        || (observe && (!UUID.test(request.inputId) || typeof request.originalText !== 'string'
          || !request.originalText.trim() || Buffer.byteLength(request.originalText) > 12 * 1024
          || !Number.isSafeInteger(request.attemptFinishedUnix) || request.attemptFinishedUnix <= 0))) {
      throw new Error('Invalid console lifecycle coordinates');
    }
    const profile = await consoleSelection(request.topicId);
    if (!profile) throw new Error('No owner-selected console for this topic');
    const { topicId, ...coordinates } = request;
    const child = spawn('/usr/bin/python3', ['-B',
      join(dirname(new URL(import.meta.url).pathname), 'console-worker.py'), flag, profile],
      { stdio: ['pipe', 'inherit', 'inherit'] });
    const finished = once(child, 'exit');
    child.stdin.end(JSON.stringify(coordinates) + '\n');
    const [code] = await finished;
    process.exitCode = code ?? 1;
    return;
  }
  if (['--console-terminal-receipt', '--console-input-receipt', '--console-unanswered-receipt', '--console-correction-receipt'].includes(flag) && extra.length === 0) {
    const request = (await frames(process.stdin).next()).value;
    if (!closed(request, ['topicId', 'inputId', 'sessionId', 'workspace'])
        || !UUID.test(request.inputId) || !UUID.test(request.sessionId)
        || typeof request.workspace !== 'string' || !isAbsolute(request.workspace)) {
      throw new Error('Invalid console receipt coordinates');
    }
    const profile = await consoleSelection(request.topicId);
    if (!profile) throw new Error('No owner-selected console for this receipt');
    const { topicId, ...coordinates } = request;
    const child = spawn('/usr/bin/python3', ['-B',
      join(dirname(new URL(import.meta.url).pathname), 'console-worker.py'),
      flag.replace('--console-', '--'), profile],
      { stdio: ['pipe', 'inherit', 'inherit'] });
    const finished = once(child, 'exit');
    child.stdin.end(JSON.stringify(coordinates) + '\n');
    const [code] = await finished;
    process.exitCode = code ?? 1;
    return;
  }
  if (flag === '--console-workspace-settle' && extra.length === 0) {
    // An owner settle of a committed topic workspace move: the selected
    // console worker moves its profile, transcript and resident console.
    const request = (await frames(process.stdin).next()).value;
    const fields = ['topicId', 'workspace', 'from', 'sessionId'];
    if (request === null || typeof request !== 'object' || Array.isArray(request)
        || !Object.keys(request).every(key => fields.includes(key))
        || typeof request.topicId !== 'string' || !/^[1-9][0-9]{0,18}$/.test(request.topicId)
        || typeof request.workspace !== 'string' || !isAbsolute(request.workspace)
        || typeof request.from !== 'string' || !isAbsolute(request.from)
        || ('sessionId' in request && (typeof request.sessionId !== 'string' || !UUID.test(request.sessionId)))) {
      throw new Error('Invalid workspace settle request');
    }
    const profile = await consoleSelection(request.topicId);
    if (!profile) throw new Error('No owner-selected console for this topic');
    const child = spawn('/usr/bin/python3', ['-B',
      join(dirname(new URL(import.meta.url).pathname), 'console-worker.py'), '--workspace-settle', profile],
      { stdio: ['pipe', 'inherit', 'inherit'] });
    const finished = once(child, 'exit');
    child.stdin.end(JSON.stringify(request) + '\n');
    const [code] = await finished;
    process.exitCode = code ?? 1;
    return;
  }
  if (flag === '--sdk-topic-receipt' && extra.length === 0) {
    const request = (await frames(process.stdin).next()).value;
    if (!closed(request, ['topicId', 'inputId', 'sessionId', 'workspace'])
        || !/^[1-9][0-9]{0,18}$/.test(request.topicId) || !UUID.test(request.inputId)
        || !UUID.test(request.sessionId) || typeof request.workspace !== 'string'
        || !isAbsolute(request.workspace)) {
      throw new Error('Invalid SDK topic receipt coordinates');
    }
    const consoleTopics = JSON.parse(await privateBytes(CONSOLE_TOPICS, 16 * 1024));
    // false keeps a topic on the SDK worker (an opt-out of the console default).
    if (typeof consoleTopics[request.topicId] === 'string') {
      throw new Error('This topic is selected for an interactive console');
    }
    const profile = await ownerProfile(path);
    if (!(await stat(request.workspace)).isDirectory()) throw new Error("Invalid SDK topic workspace");
    await providerEnvironment(profile, AbortSignal.timeout(5000));
    process.stdout.write(JSON.stringify({...request, mode: 'sdk'}) + '\n');
    return;
  }
  if (flag === '--check-profile' && extra.length === 0) {
    const profile = await ownerProfile(path);
    await access(profile.binary, constants.X_OK);
    if (!(await stat(profile.cwd)).isDirectory() || !(await stat(profile.home)).isDirectory()) {
      throw new Error('Invalid Claude profile directories');
    }
    const sdk = await import(pathToFileURL(profile.sdk));
    if (![sdk.query, sdk.createSdkMcpServer, sdk.tool].every(value => typeof value === 'function')) {
      throw new Error('Required Claude SDK exports are missing');
    }
    return;
  }
  if (flag === '--observe-commands' && extra.length === 0) {
    process.stdout.write(JSON.stringify(await observeCommands(path)) + '\n');
    return;
  }
  if (flag === '--observe-models' && extra.length === 0) {
    process.stdout.write(JSON.stringify(await observeModels(path)) + '\n');
    return;
  }
  if (flag === '--observe-status' && extra.length === 0) {
    const request = (await frames(process.stdin).next()).value;
    process.stdout.write(JSON.stringify(await observeStatus(path, request)) + '\n');
    return;
  }
  if (flag === '--observe-runtime' && extra.length <= 2) {
    process.stdout.write(JSON.stringify(await observeRuntime(path, extra[0], extra[1])) + '\n');
    return;
  }
  if (flag === '--observe-failover' && extra.length === 2) {
    process.stdout.write(JSON.stringify(await observeRuntime(path, extra[0], extra[1], true)) + '\n');
    return;
  }
  if (flag === '--skill-resume-anchor'
    && (extra.length === 0 || (extra.length === 1 && extra[0] === '--layout-members'))) {
    const profile = await ownerProfile(path);
    if (!profile.sharedSkillsDirectory) throw new Error('Shared skill selection required');
    const { revision, layoutRevision, layoutMembers } = await sharedSkillInventory(profile.sharedSkillsDirectory);
    process.stdout.write(JSON.stringify({ revision, layoutRevision,
      ...(extra.length ? { layoutMembers } : {}) }) + '\n');
    return;
  }
  const declared = new Set(extra);
  const topicSelection = declared.has('--topic-models-v1');
  const sessionSelection = declared.has('--session-selection-v1');
  if (flag !== '--profile' || declared.size !== extra.length
      || extra.some(item => !['--topic-models-v1', '--session-selection-v1'].includes(item))) {
    throw new Error('Owner profile required');
  }
  const stop = new AbortController();
  const timeout = setTimeout(() => stop.abort(), 125_000);
  stop.signal.addEventListener('abort', () => process.stdin.destroy(), { once: true });
  const input = frames(process.stdin);
  let scratch;
  try {
    let profile = await ownerProfile(path);
    const first = (await input.next()).value;
    // Topics selected for the persistent interactive console run there. A new
    // topic (no native session yet) is selected for a Code Mode console when
    // the owner profile names a console template.
    const consoleProfile = await consoleSelection(first?.topicId)
      ?? await defaultConsoleSelection(profile, first, CONSOLE_TOPICS);
    if (consoleProfile) {
      clearTimeout(timeout);
      return await runConsole(consoleProfile, first, input);
    }
    const subscriptionRequired = first?.subscriptionRequired === true;
    const controllerSelected = first?.controller === true;
    const nativeGoalCommand = first?.nativeGoalCommand === true;
    const sessionInstructions = first?.sessionInstructions;
    const workspace = first?.workspace;
    // An owner-committed topic migration: resume this exact session from the
    // new workspace after moving its transcript out of the previous one.
    const relocation = first?.relocation;
    // Gateway names the topic on every Claude turn; only full-access turns in
    // a workspace use it for topic model selection here.
    const namedTopic = first?.topicId;
    const topicId = first?.humanOriginal === true || first?.routedHostAccess === true ? namedTopic : undefined;
    const selection = first?.selection;
    const outputDirectory = first?.outputDirectory;
    const historySeed = first?.historySeed;
    const interruption = first?.interruption;
    const projectCheckpoint = first?.projectCheckpoint;
    const continuitySeed = first?.continuitySeed;
    const validExchange = exchange => closed(exchange, ['turn', 'human', 'assistant', 'harness', 'nativeThread'])
      && ['codex', 'claude'].includes(exchange.harness)
      && typeof exchange.nativeThread === 'string' && exchange.nativeThread.length <= 128
      && (exchange.harness !== 'claude' || UUID.test(exchange.nativeThread))
      && Number.isSafeInteger(exchange.turn) && exchange.turn >= 1
      && [exchange.human, exchange.assistant].every(text => typeof text === 'string' && text.trim());
    const multipleExchanges = closed(historySeed, ['exchanges']) && Array.isArray(historySeed.exchanges)
      && historySeed.exchanges.length >= 2 && historySeed.exchanges.length <= 3
      && historySeed.exchanges.every(validExchange);
    const referencedExchanges = closed(historySeed, ['exchanges', 'matchedReference'])
      && Array.isArray(historySeed.exchanges) && historySeed.exchanges.length >= 1
      && historySeed.exchanges.length <= 3 && historySeed.exchanges.every(validExchange)
      && typeof historySeed.matchedReference === 'string' && !!historySeed.matchedReference.trim()
      && Buffer.byteLength(historySeed.matchedReference) <= 256;
    const singleExchange = validExchange(historySeed);
    const fromCodex = closed(historySeed, ['turn', 'human', 'assistant', 'harness'])
      && historySeed.harness === 'codex';
    const exactQuote = closed(historySeed, ['source', 'revision', 'assistant'])
      && typeof historySeed.source === 'string'
      && (/^native:[1-9][0-9]{0,18}$/.test(historySeed.source)
        || ['delivery:', 'telegram-result:'].some(prefix =>
          historySeed.source.startsWith(prefix) && UUID.test(historySeed.source.slice(prefix.length))))
      && typeof historySeed.revision === 'string' && /^[a-f0-9]{64}$/.test(historySeed.revision)
      && typeof historySeed.assistant === 'string' && !!historySeed.assistant.trim();
    const attachments = first?.attachments;
    const standingIdentity = first?.standingIdentity;
    const standingIdentityFirst = first?.standingIdentityFirst === true;
    const routedHuman = first?.routedHuman === true;
    const routedHostAccess = first?.routedHostAccess === true;
    const fullAccess = first?.humanOriginal === true || routedHostAccess;
    const handoffAcknowledgement = first?.handoffAcknowledgement === true;
    const progressOffered = fullAccess && first?.progressStream === true;
    const alternates = Object.hasOwn(first ?? {}, 'resumeAlternates') ? first.resumeAlternates : [];
    const validResume = prior => closed(prior, ['sessionId', 'scope',
      ...(prior?.quotaBoundary === true ? ['quotaBoundary'] : [])])
      && typeof prior.sessionId === 'string' && UUID.test(prior.sessionId)
      && prior.sessionId !== first.freshNativeSessionId
      && typeof prior.scope === 'string' && /^[a-f0-9]{64}$/.test(prior.scope);
    if (!closed(first, ['schema', 'type', 'inputId', 'sessionId', 'freshNativeSessionId', 'resume', 'humanOriginal', 'text', 'body',
      ...(Object.hasOwn(first ?? {}, 'resumeAlternates') ? ['resumeAlternates'] : []),
      ...(subscriptionRequired ? ['subscriptionRequired'] : []),
      ...(controllerSelected ? ['controller'] : []), ...(routedHuman ? ['routedHuman'] : []), ...(routedHostAccess ? ['routedHostAccess'] : []),
      ...(nativeGoalCommand ? ['nativeGoalCommand'] : []),
      ...(handoffAcknowledgement ? ['handoffAcknowledgement'] : []),
      ...(progressOffered ? ['progressStream'] : []),
      ...(attachments === undefined ? [] : ['attachments']),
      ...(sessionInstructions === undefined ? [] : ['sessionInstructions']),
      ...(standingIdentity === undefined ? [] : ['standingIdentity']),
      ...(standingIdentityFirst ? ['standingIdentityFirst'] : []),
      ...(workspace === undefined ? [] : ['workspace']),
      ...(relocation === undefined ? [] : ['relocation']),
      ...(namedTopic === undefined ? [] : ['topicId']),
      ...(selection === undefined ? [] : ['selection']),
      ...(outputDirectory === undefined ? [] : ['outputDirectory']),
      ...(historySeed === undefined ? [] : ['historySeed']),
      ...(interruption === undefined ? [] : ['interruption']),
      ...(projectCheckpoint === undefined ? [] : ['projectCheckpoint']),
      ...(continuitySeed === undefined ? [] : ['continuitySeed'])])
      || (handoffAcknowledgement && (!routedHostAccess
        || nativeGoalCommand || progressOffered || attachments !== undefined
        || outputDirectory !== undefined))
      || (subscriptionRequired && !subscribed(profile))
      || (standingIdentityFirst && standingIdentity === undefined)
      || (standingIdentity !== undefined && (typeof standingIdentity !== 'string'
        || !standingIdentity.trim() || standingIdentity.includes('\0')
        || Buffer.byteLength(standingIdentity) > 16 * 1024))
      || (workspace !== undefined && (!fullAccess || typeof workspace !== 'string'
        || !isAbsolute(workspace) || workspace.includes('\0') || Buffer.byteLength(workspace) > 4096))
      || (relocation !== undefined && (workspace === undefined || !closed(relocation, ['sessionId', 'from'])
        || typeof relocation.sessionId !== 'string' || !UUID.test(relocation.sessionId)
        || typeof relocation.from !== 'string' || !isAbsolute(relocation.from) || relocation.from.includes('\0')
        || Buffer.byteLength(relocation.from) > 4096 || relocation.from === workspace))
      || (namedTopic !== undefined && (typeof namedTopic !== 'string' || !/^[1-9][0-9]{0,18}$/.test(namedTopic)))
      || (topicId !== undefined && (!topicSelection || workspace === undefined))
      || (selection !== undefined && (!sessionSelection || !validSelection(selection)))
      || (outputDirectory !== undefined && (!fullAccess || nativeGoalCommand
        || typeof workspace !== 'string' || typeof outputDirectory !== 'string'
        || outputDirectory.includes('\0') || Buffer.byteLength(outputDirectory) > 4096
        || (dirname(dirname(outputDirectory)) !== join(workspace, '.telecodex', 'turns')
          && (namedTopic === undefined
            || dirname(dirname(outputDirectory)) !== join(workspace, '.telecodex', 'topic-turns', namedTopic)))
        || basename(outputDirectory) !== 'out'))
      || (historySeed !== undefined && (!fullAccess
        || (!exactQuote && !singleExchange && !multipleExchanges && !referencedExchanges
          && ((!fromCodex && !closed(historySeed, ['turn', 'human', 'assistant']))
          || !Number.isSafeInteger(historySeed.turn) || historySeed.turn < 1
          || ![historySeed.human, historySeed.assistant].every(text => typeof text === 'string' && text.trim())))
        || Buffer.byteLength(JSON.stringify(historySeed)) > 12 * 1024))
      || (interruption !== undefined && (!fullAccess || nativeGoalCommand
        || !closed(interruption, ['turn', 'human'])
        || !Number.isSafeInteger(interruption.turn) || interruption.turn < 1
        || typeof interruption.human !== 'string' || !interruption.human.trim()
        || Buffer.byteLength(interruption.human) > 16 * 1024))
      || (projectCheckpoint !== undefined && (!fullAccess || nativeGoalCommand
        || typeof projectCheckpoint !== 'string' || !projectCheckpoint.trim()
        || projectCheckpoint.includes('\0') || Buffer.byteLength(projectCheckpoint) > 8 * 1024))
      || (continuitySeed !== undefined && (!fullAccess || nativeGoalCommand || handoffAcknowledgement
        || !validContinuitySeed(continuitySeed)))
      || (routedHostAccess && !routedHuman)
      || (routedHuman && first.humanOriginal)
      || (controllerSelected && !fullAccess)
      || (nativeGoalCommand && !fullAccess)
      || (nativeGoalCommand && (typeof first.text !== 'string' || !/^\/goal(?: |$)/.test(first.text.trimEnd())))
      || first.schema !== VERSION || first.type !== 'start'
      || typeof first.humanOriginal !== 'boolean'
      || ![first.inputId, first.sessionId, first.freshNativeSessionId]
        .every(value => typeof value === 'string' && UUID.test(value))
      || first.freshNativeSessionId === first.sessionId
      || (first.resume !== null && !validResume(first.resume))
      || !Array.isArray(alternates) || alternates.length > 7 || !alternates.every(validResume)
      || (attachments !== undefined && (!fullAccess || nativeGoalCommand
        || !Array.isArray(attachments) || attachments.length === 0 || attachments.length > 10
        || !attachments.every(file => closed(file, ['path', 'name', 'mime'])
          && typeof file.path === 'string' && isAbsolute(file.path) && file.path.length <= 4096
          && typeof file.name === 'string' && file.name.length <= 240
          && typeof file.mime === 'string' && file.mime.length <= 128)))
      || typeof first.text !== 'string' || (!first.text.trim() && attachments === undefined)
      || Buffer.byteLength(first.text) > 16 * 1024
      || (sessionInstructions !== undefined && (typeof sessionInstructions !== 'string'
        || Buffer.byteLength(sessionInstructions) > 16 * 1024))
      || !closed(first.body, Object.keys(profile.body))
      || !Object.keys(profile.body).every(key => first.body[key] === profile.body[key])) {
      throw new Error('Invalid foreground start');
    }
    const correlation = { schema: VERSION, inputId: first.inputId, sessionId: first.sessionId };
    const profileCwd = profile.cwd;
    async function directoryIdentity(directory) {
      const info = await stat(directory, { bigint: true });
      if (!info.isDirectory()) throw new Error('Selected Claude workspace is not a directory');
      return `${info.dev}:${info.ino}`;
    }
    let selectedDirectory;
    if (workspace !== undefined) {
      try {
        selectedDirectory = await directoryIdentity(workspace);
      } catch {
        await writeFrame(process.stdout, { ...correlation, type: 'outcome',
          outcome: { phase: 'not_submitted', reason: 'claude_workspace_unavailable' },
        }, stop.signal);
        return;
      }
      profile = { ...profile, cwd: workspace };
    }
    profile = selectedProfile(topicProfile(profile, topicId), selection);
    let account;
    let poolSelection;
    let handoff;
    if (profile.accountPoolFile) {
      poolSelection = {
        home: profile.home, workspace: profile.cwd,
        native: first.resume?.sessionId ?? first.freshNativeSessionId,
        resumed: !!first.resume, scope: first.resume?.scope,
        sdk: true,
        // An arbiter topic keeps off the slots other sessions are using.
        ...(profile.separateSeat === true ? { separate: true } : {}),
        // An early (headroom) move that cannot commit continues on the usable origin.
        allowProactive: true,
        // A workspace relocation moves history inside one slot; do not combine it with a slot move.
        allowHandoff: !relocation && !handoffAcknowledgement && !nativeGoalCommand,
        // Gateway's turn marker arms the pool breaker (account-pool.py select_account).
        humanOriginal: first?.humanOriginal === true,
        // The person's message (Gateway's input id): the pool brake's proof.
        ...(first?.humanOriginal === true ? { humanProof: first.inputId } : {}),
        original: { email: profile.subscriptionEmail,
          configurationDirectory: profile.configurationDirectory ?? null, binary: profile.binary },
      };
      account = await subscriptionPool(profile, 'select', poolSelection, stop.signal);
      if (account.reason && account.handoff && first.resume) {
        // The pinned slot is unavailable and the owner enabled failover. Use
        // the offered slot only after the retained scope is proven below.
        handoff = account.handoff;
        account = handoff.to;
      }
      if (account.reason) {
        await writeFrame(process.stdout, { ...correlation, type: 'outcome',
          outcome: { phase: 'not_submitted', reason: account.reason,
            ...(account.resetsAt ? { nextAccountReset: account.resetsAt } : {}) },
        }, stop.signal);
        return;
      }
      profile = withSubscription(profile, account);
    }
    let env;
    try {
      env = await providerEnvironment(profile, stop.signal);
    } catch {
      await writeFrame(process.stdout, { ...correlation, type: 'outcome',
        outcome: { phase: 'not_submitted', reason: subscribed(profile)
          ? 'claude_subscription_auth_unverified' : 'claude_api_auth_unverified' },
      }, stop.signal);
      return;
    }
    const { query, createSdkMcpServer, tool } = await import(pathToFileURL(profile.sdk));
    const expectedBody = profile.body;
    const [binding, skills, foundation, guidance, messaging, homePublisher] = await Promise.all([
      sharedDmkBinding(profile), sharedSkillInventory(profile.sharedSkillsDirectory), matrixFoundation(profile),
      bodyGuidance(profile, fullAccess), matrixMessaging(profile, fullAccess),
      fullAccess ? homePublisherRegistration(profile.homePublisher, topicId, profile.home) : undefined,
    ]);
    if (binding || skills.names.length) scratch = await mkdtemp(join(tmpdir(), 'daimon-claude-'));
    const sharedDmk = binding ? await sharedDmkServer(profile, binding, scratch) : undefined;
    const sharedSkills = skills.names.length
      ? await sharedSkillPlugin(profile.sharedSkillsDirectory, skills.names, scratch) : undefined;
    const hostTools = fullAccess ? [...(profile.hostTools ?? HOST_TOOLS)].sort() : [];
    const hostEnvironment = () => {
      if (!hostTools.includes('Bash')) return;
      // The API-key path needs subprocess credential isolation. The paired
      // subscription environment contains no provider credential variables.
      // On Linux the scrub option also confines Bash in a user namespace.
      if (!subscribed(profile)) env.CLAUDE_CODE_SUBPROCESS_ENV_SCRUB = '1';
      if (profile.hostToolDirectory) env.PATH += `:${profile.hostToolDirectory}`;
    };
    hostEnvironment();
    applySubagentModel(env, profile);
    let sharedDmkWriter;
    if (sharedDmk && hostTools.includes('Bash') && profile.hostToolDirectory) {
      const command = join(profile.hostToolDirectory, 'dmk');
      const executable = await access(command, constants.X_OK).then(() => true, () => false);
      if (executable) sharedDmkWriter = command;
    }
    // The acknowledgement presents no controller to the SDK. Use the
    // ordinary routed worker's scope so the two turns share native history.
    const scopeController = controllerSelected || handoffAcknowledgement;
    const forSkills = (revision, chat, selected = profile) => turnScope(selected, binding ?? '', revision,
      foundation, hostTools, fullAccess, scopeController, sessionInstructions, chat);
    let selectedSkillRevision, continuityScope, activeScope, resumeScopes;
    const selectScopes = () => {
      selectedSkillRevision = skillScopeRevision(profile, skills);
      continuityScope = forSkills(selectedSkillRevision);
      activeScope = messaging ? forSkills(selectedSkillRevision, messaging) : continuityScope;
      resumeScopes = new Set([continuityScope, activeScope]);
      // Topics started before an owner selected the compatible layout may be
      // indexed by its exact inventory digest. Keep the original scope for
      // those sessions. All other scope coordinates are still recomputed.
      const revisions = new Set([selectedSkillRevision]);
      if (compatibleSkillLayout(profile.skillContinuity, skills)) {
        for (const revision of new Set([skills.revision, profile.skillContinuity.inventoryRevision])) {
          if (!revision) continue;
          revisions.add(revision);
          resumeScopes.add(forSkills(revision));
          if (messaging) resumeScopes.add(forSkills(revision, messaging));
        }
      }
      // A DMK runtime upgrade changes only its server command; the owner lists
      // the earlier commands so the sessions recorded under them keep history.
      for (const command of profile.sharedDmk ? profile.dmkResumeCommands ?? [] : []) {
        const earlier = { ...profile, sharedDmk: { ...profile.sharedDmk, command } };
        for (const revision of revisions) {
          resumeScopes.add(forSkills(revision, undefined, earlier));
          if (messaging) resumeScopes.add(forSkills(revision, messaging, earlier));
        }
      }
    };
    selectScopes();
    // Messaging is an owner-selected capability for this turn. Keep the same
    // paired history when it is added, and retain already indexed chat scopes.
    let relocated;
    if (relocation) {
      // The recorded scope of the relocated session was computed in its
      // previous workspace; the next turn records the scope of the new one.
      const before = { ...profile, cwd: relocation.from };
      const beforeInputs = [before, binding ?? '', skillScopeRevision(before, skills), foundation,
        hostTools, fullAccess, scopeController, sessionInstructions];
      const beforeContinuity = turnScope(...beforeInputs);
      const beforeActive = messaging ? turnScope(...beforeInputs, messaging) : beforeContinuity;
      const prior = [first.resume, ...alternates].find(item => item?.sessionId === relocation.sessionId
        && [beforeContinuity, beforeActive, continuityScope, activeScope].includes(item.scope));
      if (prior) {
        let moved;
        try {
          moved = await relocateTranscript(profile.configurationDirectory ?? join(profile.home, '.claude'),
            relocation.from, workspace, relocation.sessionId);
        } catch (error) {
          if (!(error instanceof RelocationConflict)) throw error;
          await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome: {
            phase: 'not_submitted', reason: 'claude_workspace_relocation_conflict' } }, stop.signal);
          return;
        }
        if (moved === 'missing') {
          await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome: {
            phase: 'not_submitted', reason: 'claude_resume_session_missing',
            resumeUnavailable: { sessionId: prior.sessionId, scope: prior.scope } } }, stop.signal);
          return;
        }
        relocated = { sessionId: prior.sessionId,
          scope: [beforeActive, activeScope].includes(prior.scope) && messaging ? activeScope : continuityScope };
      }
    }
    const candidates = [first.resume, ...alternates];
    let handedOff;
    if (handoff) {
      // Prove that Gateway's retained scope was recorded under the pinned
      // slot before the broker copies its history into the offered slot.
      const before = withSubscription(profile, handoff.from);
      const beforeInputs = [before, binding ?? '', skillScopeRevision(before, skills), foundation,
        hostTools, fullAccess, scopeController, sessionInstructions];
      const beforeContinuity = turnScope(...beforeInputs);
      const beforeActive = messaging ? turnScope(...beforeInputs, messaging) : beforeContinuity;
      // Sessions recorded under an earlier DMK command are proved the same way.
      const earlierScopes = (before.sharedDmk ? before.dmkResumeCommands ?? [] : []).flatMap(command => {
        const earlier = { ...before, sharedDmk: { ...before.sharedDmk, command } };
        const inputs = [earlier, binding ?? '', skillScopeRevision(earlier, skills), foundation,
          hostTools, fullAccess, scopeController, sessionInstructions];
        return messaging ? [turnScope(...inputs), turnScope(...inputs, messaging)] : [turnScope(...inputs)];
      });
      // A scope a completed turn recorded on the pinned slot (or, for a
      // session without one, the scope its last move stored) proves the move
      // without recomputing it from today's profile or Claude binary.
      const recomputed = [beforeContinuity, beforeActive, handoff.from.previousScope, ...earlierScopes]
        .includes(first.resume.scope);
      const recorded = !recomputed && (await subscriptionPool(profile, 'scope-proof', {
        native: first.resume.sessionId, scope: first.resume.scope,
        account: { email: handoff.from.email, configurationDirectory: handoff.from.configurationDirectory ?? null },
      }, stop.signal).catch(() => undefined))?.proof;
      const prior = recomputed || recorded ? first.resume : undefined;
      // A quota move follows the broker's recorded decision: it is journaled
      // first and commits only while that decision is still the latest.
      const journal = prior && Number.isSafeInteger(handoff.decision)
        ? await subscriptionPool(profile, 'begin-transfer', { native: prior.sessionId, decision: handoff.decision,
          origin: handoff.from.slot, target: handoff.to.slot }, stop.signal) : undefined;
      const committed = prior && (!Number.isSafeInteger(handoff.decision) || Number.isSafeInteger(journal?.transfer))
        ? await subscriptionPool(profile, 'handoff', {
          home: profile.home, workspace: profile.cwd, native: prior.sessionId,
          origin: handoff.from.email, target: handoff.to.email,
          reason: handoff.reason ?? 'quota', sdk_scope: prior.scope,
          ...(first.humanOriginal === true ? { humanProof: first.inputId } : {}),
          ...(Number.isSafeInteger(handoff.decision) ? { decision: handoff.decision, transfer: journal.transfer } : {}),
        }, stop.signal)
        : prior && { reason: 'claude_pool_decision_changed' };
      const moved = committed && !committed.reason && committed.email === account.email
        && committed.configurationDirectory === account.configurationDirectory;
      if (moved) {
        account = { ...account, previousScope: prior.scope };
        handedOff = { sessionId: prior.sessionId,
          scope: prior.scope === beforeActive && messaging ? activeScope : continuityScope };
      } else if (handoff.reason === 'headroom' || handoff.reason === 'separate') {
        // An early or separating move offered before any refusal did not commit. The pinned
        // origin is still usable: run this turn there, as if none was offered.
        account = handoff.from;
        profile = withSubscription(profile, account);
        try {
          env = await providerEnvironment(profile, stop.signal);
        } catch {
          await writeFrame(process.stdout, { ...correlation, type: 'outcome',
            outcome: { phase: 'not_submitted', reason: 'claude_subscription_auth_unverified' } }, stop.signal);
          return;
        }
        hostEnvironment();
        selectScopes();
        // No move is pending any more: the turn is an ordinary pinned resume.
        handoff = undefined;
      } else {
        await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome: { phase: 'not_submitted',
          reason: committed?.reason ?? 'claude_pinned_subscription_scope_unavailable' } }, stop.signal);
        return;
      }
    }
    // A missing pooled-account scope is refused below, after the restricted
    // legacy and account-transition scopes have been considered.
    const previous = handedOff ?? relocated ?? candidates.find(prior => resumeScopes.has(prior?.scope));
    if (handoffAcknowledgement && first.resume && previous?.sessionId !== first.resume.sessionId) {
      await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome: {
        phase: 'not_submitted', reason: 'claude_resume_session_missing', resumeUnavailable: first.resume,
      } }, stop.signal);
      return;
    }
    // Earlier routed turns used the configured working directory and a
    // restricted tool set. Recompute that exact scope for the same body,
    // account, and instructions, only for a direct paired human original.
    // Gateway supplies the eligible native binding and verifies it again
    // before exposure. Keep the native directory so the SDK finds its history.
    const restrictedScopes = new Set();
    if (!previous && first.humanOriginal === true && workspace !== undefined && !nativeGoalCommand) {
      const legacyProfile = { ...profile, cwd: profileCwd };
      restrictedScopes.add(turnScope(legacyProfile, binding ?? '', selectedSkillRevision,
        foundation, [], false, false, sessionInstructions, undefined));
      if (compatibleSkillLayout(profile.skillContinuity, skills)) {
        for (const revision of new Set([skills.revision, profile.skillContinuity.inventoryRevision])) {
          if (revision) restrictedScopes.add(turnScope(legacyProfile, binding ?? '', revision,
            foundation, [], false, false, sessionInstructions, undefined));
        }
      }
    }
    const legacy = candidates.find(prior => restrictedScopes.has(prior?.scope));
    const legacyDirectory = legacy ? await directoryIdentity(profileCwd).catch(() => undefined) : undefined;
    if (legacy && !legacyDirectory) {
      await writeFrame(process.stdout, { ...correlation, type: 'outcome',
        outcome: { phase: 'not_submitted', reason: 'claude_workspace_unavailable' },
      }, stop.signal);
      return;
    }
    const continuedAccount = account?.previousScope === first.resume?.scope && account?.previousScope !== undefined;
    const retained = previous ?? legacy ?? (continuedAccount ? first.resume : undefined);
    if (account && first.resume && retained?.sessionId !== first.resume.sessionId) {
      // The slot is usable but the retained scope matches none this profile
      // can resume (for example an owner changed a scope input). Capacity
      // would never help, and the transcript is not proven gone either: hold
      // the input for an owner configuration fix, keeping the session.
      await writeFrame(process.stdout, { ...correlation, type: 'outcome',
        outcome: { phase: 'not_submitted', reason: handoff ? 'claude_pinned_subscription_scope_unavailable'
          : 'claude_resume_scope_unproved' },
      }, stop.signal);
      return;
    }
    const scope = handedOff?.scope ?? (continuedAccount ? continuityScope : (retained?.scope ?? continuityScope));
    const resume = retained !== undefined;
    const nativeSessionId = retained?.sessionId ?? first.freshNativeSessionId;
    if (first.humanOriginal === true) await declareProof(profile, nativeSessionId, first.inputId);
    async function scopeStillActive() {
      let current = await ownerProfile(path);
      if (subscriptionRequired && !subscribed(current)) return false;
      if (current.accountPoolFile !== profile.accountPoolFile) return false;
      if (account) {
        const latest = await subscriptionPool(current, 'select', { ...poolSelection, allowHandoff: false }, stop.signal);
        if (latest.email !== account.email || latest.configurationDirectory !== account.configurationDirectory
            || latest.binary !== account.binary || latest.previousScope !== account.previousScope) return false;
        current = withSubscription(current, latest);
      }
      if (workspace !== undefined) {
        if (current.cwd !== profileCwd
          || await directoryIdentity(workspace).catch(() => undefined) !== selectedDirectory) return false;
        current = { ...current, cwd: workspace };
      }
      if (legacy && await directoryIdentity(profileCwd).catch(() => undefined) !== legacyDirectory) return false;
      if (!Object.keys(expectedBody).every(key => current.body[key] === expectedBody[key])) return false;
      const [bytes, inventory, currentFoundation, currentGuidance, currentMessaging, currentPublisher] = await Promise.all([
        sharedDmkBinding(current), sharedSkillInventory(current.sharedSkillsDirectory), matrixFoundation(current),
        bodyGuidance(current, fullAccess), matrixMessaging(current, fullAccess),
        // Expiry is enforced per call by the receiving boundary; here only a
        // changed selection or grant ends the turn's exposure.
        homePublisher ? homePublisherRegistration(current.homePublisher, topicId, current.home, 0) : undefined,
      ]);
      const currentTools = fullAccess ? [...(current.hostTools ?? HOST_TOOLS)].sort() : [];
      return current.bodyGuidanceFile === profile.bodyGuidanceFile && currentGuidance === guidance
        && inventory.revision === skills.revision
        && currentMessaging?.objectToolSchemas === messaging?.objectToolSchemas
        && currentPublisher?.revision === homePublisher?.revision
        && turnScope(current, bytes ?? '', skillScopeRevision(current, inventory), currentFoundation, currentTools, fullAccess, scopeController, sessionInstructions, currentMessaging) === activeScope
        && (!currentFoundation || await probeFoundation(currentFoundation.server, expectedBody, current.cwd, stop.signal));
    }
    const broker = createMatrixStatusBroker({
      command: profile.matrixStatusCommand, expectedBody,
      createSdkMcpServer, tool, signal: stop.signal,
    });
    const pending = new Map();
    let nextCall = 0;
    let committed = false;
    let observeAcceptance = false;
    let requireWork = false;
    let steeringSelected = false;
    let progressSelected = false;
    let interruptSelected = false;
    const targetedInterrupt = new AbortController();
    let acceptingSteers = false;
    let steerClosed = false;
    let wakeSteering;
    const steers = [];
    const seenSteers = new Set();
    const steering = fullAccess && !handoffAcknowledgement ? {
      async *messages() {
        while (!steerClosed) {
          if (steers.length) yield steers.shift();
          else await new Promise(resolve => { wakeSteering = resolve; });
        }
      },
    } : undefined;
    const steerOptions = steering && {
      messages: steering.messages(),
      enabled: () => steeringSelected,
      admit: scopeStillActive,
      async ready() {
        acceptingSteers = true;
        await writeFrame(process.stdout, { ...correlation, type: 'steer_ready' }, stop.signal);
      },
      close() {
        if (steeringSelected) committed = false;
        acceptingSteers = false;
        steerClosed = true;
        wakeSteering?.();
      },
      async accepted(ids) {
        await writeFrame(process.stdout, { ...correlation, type: 'steer_accepted', ids }, stop.signal);
      },
      async result(ids, text) {
        await writeFrame(process.stdout, { ...correlation, type: 'steer_result', ids, text }, stop.signal);
      },
    };
    async function receiveGatewayInput() {
      try {
        for await (const reply of input) {
          if (interruptSelected && !targetedInterrupt.signal.aborted && reply.type === 'interrupt'
              && closed(reply, ['schema', 'type', 'inputId', 'sessionId'])
              && reply.schema === VERSION && reply.inputId === first.inputId && reply.sessionId === first.sessionId) {
            acceptingSteers = false;
            targetedInterrupt.abort();
            continue;
          }
          if (steeringSelected && reply.type === 'steer') {
            if (!closed(reply, ['schema', 'type', 'inputId', 'sessionId', 'id', 'text'])
              || reply.schema !== VERSION || reply.inputId !== first.inputId
              || reply.sessionId !== first.sessionId || typeof reply.id !== 'string'
              || !UUID.test(reply.id) || reply.id === first.inputId || seenSteers.has(reply.id)
              || typeof reply.text !== 'string' || !reply.text.trim()
              || Buffer.byteLength(reply.text) > 16 * 1024 || seenSteers.size >= 8) {
              throw new Error('Invalid steer input');
            }
            seenSteers.add(reply.id);
            if (acceptingSteers) {
              steers.push({ id: reply.id, text: reply.text });
              wakeSteering?.();
            }
            continue;
          }
          if (!closed(reply, ['schema', 'type', 'inputId', 'sessionId', 'callId', 'success', 'text'])
            || reply.schema !== VERSION || reply.type !== 'controller_reply'
            || reply.inputId !== first.inputId || reply.sessionId !== first.sessionId
            || typeof reply.success !== 'boolean' || typeof reply.text !== 'string'
            || !pending.has(reply.callId)) throw new Error('Invalid controller reply');
          const resolve = pending.get(reply.callId);
          pending.delete(reply.callId);
          resolve({ isError: !reply.success, content: [{ type: 'text', text: reply.text }] });
        }
      } finally {
        stop.abort();
        for (const resolve of pending.values()) {
          resolve({ isError: true, content: [{ type: 'text', text: 'Controller result unconfirmed. Inspect retained state.' }] });
        }
        pending.clear();
      }
    }
    let controller;
    if (controllerSelected && !handoffAcknowledgement) {
      const { z } = createRequire(profile.sdk)('zod');
      async function callController(operation, args) {
        const unavailable = stop.signal.aborted ? 'This turn’s Gateway connection closed.'
          : !committed ? 'This turn does not have a current Gateway submission binding.'
          : Buffer.byteLength(JSON.stringify(args)) > 15600 ? 'The controller arguments exceed 15,600 bytes.'
          : undefined;
        if (unavailable) return { isError: true, content: [{ type: 'text', text: unavailable }] };
        const callId = ++nextCall;
        const response = new Promise(resolve => { pending.set(callId, resolve); });
        try {
          await writeFrame(process.stdout, { ...correlation, type: 'controller_call', nativeSessionId,
            callId, operation, arguments: args }, stop.signal);
        } catch {
          process.stdin.destroy();
        }
        return response;
      }
      const controllerTool = tool('interaction_controller',
        'Call the shared Gateway conversation controller. Call capabilities with empty arguments to inspect the available operations. Operation targets lists every owned topic you can ask with session_request. If the paired human asks about earlier decisions in this topic and your native context is incomplete, use topic_history when available before saying the history is missing.',
        { operation: z.string().min(1).max(64), arguments: z.record(z.string(), z.unknown()) },
        ({ operation, arguments: args }) => callController(operation, args), { alwaysLoad: true });
      const goalTool = tool(SESSION_GOAL.name, SESSION_GOAL.description,
        { action: z.enum(SESSION_GOAL.actions), condition: z.string().min(1).max(4000).optional(),
          selector: z.string().min(1).max(128).optional() },
        args => callController('session_goal', args), { alwaysLoad: true });
      controller = createSdkMcpServer({ name: 'gateway', tools: [controllerTool, goalTool] });
    }
    // Resume the exact session. A question about a named reference can need
    // that exact context again after the SDK compacts the resumed session.
    let recoveredHistory;
    if (!nativeGoalCommand) {
      if (referencedExchanges) {
        recoveredHistory = historySeed;
      } else if (multipleExchanges) {
        const missing = historySeed.exchanges.filter(exchange => !resume
          || exchange.harness !== 'claude' || exchange.nativeThread !== nativeSessionId);
        if (missing.length) recoveredHistory = { exchanges: missing };
      } else if (!resume || exactQuote || fromCodex
        || (singleExchange && historySeed.nativeThread !== nativeSessionId)) {
        recoveredHistory = historySeed;
      }
    }
    const nativeCatalog = fullAccess && subscribed(profile) && profile.hostTools === undefined;
    const turnCwd = legacy ? profileCwd : profile.cwd;
    // Background agents exist only with the native tool catalog, whose
    // claude_code preset also provides SendMessage to resume them by ID.
    const stoppedAgents = retained?.quotaBoundary === true && nativeCatalog && resume
      ? await quotaStoppedAgents(join(profile.configurationDirectory ?? join(profile.home, '.claude'),
        'projects', projectSlug(turnCwd), nativeSessionId)).catch(() => [])
      : [];
    const rateLimits = [];
    const outcome = await runClaudeTurn({
      query, broker, expectedBody, toolNames: ['daimon_status'], signal: stop.signal, steering: steerOptions, interruptSignal: targetedInterrupt.signal,
      ...(account ? { onRateLimit(observation) { if (rateLimits.length < 64) rateLimits.push(observation); } } : {}),
      ...(progressOffered ? { async onProgress(progress) {
        if (!progressSelected) return;
        await writeFrame(process.stdout, { ...correlation, type: 'native_progress', progress }, stop.signal);
      } } : {}),
      async onInputAccepted(workObserved) {
        if (requireWork && !workObserved) return false;
        if (observeAcceptance) {
          await writeFrame(process.stdout, { ...correlation, type: 'input_accepted', nativeSessionId }, stop.signal);
        }
      },
      input: { id: first.inputId, sessionId: nativeSessionId, text: first.text, attachments, resume, nativeGoalCommand,
        handoffAcknowledgement,
        historySeed: recoveredHistory,
        continuitySeed,
        interruption: resume ? undefined : interruption,
        quotaBoundary: retained?.quotaBoundary === true,
        ...(stoppedAgents.length ? { quotaStoppedAgents: stoppedAgents } : {}),
        projectCheckpoint: !resume || recoveredHistory ? projectCheckpoint : undefined },
      profile: {
        binary: profile.binary, cwd: legacy ? profileCwd : profile.cwd, cliVersion: profile.cliVersion,
        ...(!legacy ? {} : {
          additionalDirectories: profile.cwd === profileCwd ? [] : [profile.cwd],
          continuityNotice: 'Gateway resumed this exact Claude session from a legacy restricted turn. The current execution uses the paired human context and current instructions.' +
            (profile.cwd === profileCwd ? '' : ` Your topic workspace is ${JSON.stringify(profile.cwd)}. Use that workspace for project work. Claude started from the original native directory to preserve its session history.`),
        }),
        model: profile.model, effort: profile.effort, subscriptionEmail: profile.subscriptionEmail,
        displayName: profile.displayName,
        sharedDmk, sharedDmkWriter, sharedSkills, matrixFoundation: foundation, matrixMessaging: messaging, homePublisher, hostTools, controller,
        nativeCatalog,
        fullAccess, routedHuman, bodyGuidance: guidance, standingIdentity, standingIdentityFirst, sessionInstructions, outputDirectory,
        persistSession: true,
        ...(profile.maxBudgetUsd === undefined ? {} : {
          maxBudgetUsd: profile.maxBudgetUsd,
          maxTurns: sharedDmk || sharedSkills || foundation || messaging || homePublisher || hostTools.length || controller ? 6 : 2,
        }),
        env,
      },
      async beforeSubmit(inputId, sessionId) {
        if (inputId !== first.inputId || sessionId !== nativeSessionId) return false;
        if (!await scopeStillActive()) return false;
        await writeFrame(process.stdout, { ...correlation, type: 'prepare_submission',
          nativeSessionId: sessionId, sessionScope: scope,
          // An unchanged scope is an ordinary resume; Gateway only accepts a
          // transition receipt when the account move changed the scope.
          ...(continuedAccount && account.previousScope !== scope ? { previousSessionScope: account.previousScope } : {}),
          inputAcceptance: true, workAcceptance: true,
          ...(handoffAcknowledgement ? { handoffAcknowledgement: true } : {}),
          ...(progressOffered ? { progressStream: true } : {}),
          ...(workspace === undefined ? {} : { workspace }),
          ...(steering && !handoffAcknowledgement ? { steering: true, targetedInterrupt: true } : {}) }, stop.signal);
        const decision = (await input.next()).value;
        if (handoffAcknowledgement && decision?.handoffAcknowledgement !== true) return false;
        steeringSelected = !!steering && decision?.steering === true;
        progressSelected = progressOffered && decision?.progressStream === true;
        interruptSelected = !!steering && decision?.targetedInterrupt === true;
        observeAcceptance = decision?.observeAcceptance === true;
        requireWork = observeAcceptance && decision.requireWork === true;
        if (!closed(decision, ['schema', 'type', 'inputId', 'sessionId', 'committed',
          ...(handoffAcknowledgement ? ['handoffAcknowledgement'] : []),
          ...(steeringSelected ? ['steering'] : []), ...(progressSelected ? ['progressStream'] : []), ...(observeAcceptance ? ['observeAcceptance'] : []),
          ...(requireWork ? ['requireWork'] : []), ...(interruptSelected ? ['targetedInterrupt'] : [])])
          || decision.schema !== VERSION || decision.type !== 'submission_decision'
          || decision.inputId !== inputId || decision.sessionId !== first.sessionId
          || decision.committed !== true) return false;
        void receiveGatewayInput().catch(() => stop.abort());
        committed = await scopeStillActive();
        if (committed && fullAccess && !handoffAcknowledgement && profile.maxBudgetUsd === undefined) clearTimeout(timeout);
        return committed;
      },
    });
    if (outcome.reason === 'claude_resume_session_missing' && previous) {
      outcome.resumeUnavailable = previous;
    }
    if (account && rateLimits.length) {
      await subscriptionPool(profile, 'observe', { native: nativeSessionId, observations: rateLimits },
        stop.signal).catch(() => {});
    }
    if (account && outcome.phase === 'completed') {
      // Gateway accepted this scope on the pinned slot: a later move proves against it.
      await subscriptionPool(profile, 'record-scope', {
        native: nativeSessionId, scope, email: account.email,
        configurationDirectory: account.configurationDirectory ?? null,
      }, stop.signal).catch(() => {});
    }
    if (account && outcome.phase === 'subscription_limited') {
      // Without a reset date the pool still counts the account as exhausted (its brake).
      await subscriptionPool(profile, 'limit', {
        native: nativeSessionId, resetsAt: Number.isSafeInteger(outcome.limit?.resets_at) ? outcome.limit.resets_at : null,
      }, stop.signal).catch(() => {});
    }
    await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome }, stop.signal);
  } finally {
    clearTimeout(timeout);
    process.stdin.destroy();
    if (scratch) await rm(scratch, { recursive: true, force: true });
  }
}

main().catch(() => {
  // The owner correlates a worker abort against its own durable decision.
  // Provider diagnostics and input bytes stay outside this protocol.
  process.exitCode = 1;
});
