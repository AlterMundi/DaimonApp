import { realpath, stat } from 'node:fs/promises';
import { basename, dirname, isAbsolute, join } from 'node:path';

import { closed, privateBytes } from '../worker-pipes.mjs';

export const MATRIX_CHAT_SERVER = 'matrix_chat';
export const MATRIX_CHAT_METHODS = [
  'messaging.delivery',
  'messaging.inbox',
  'messaging.reply',
  'messaging.send',
];
export const MATRIX_CHAT_TOOLS = MATRIX_CHAT_METHODS.map(method => method.replace('.', '_'));

const MODULE_ARGS = ['-I', '-m', 'daimon_matrix.agent_chat', '--binding'];

export function validMatrixMessagingSelection(value) {
  return (typeof value === 'string' && isAbsolute(value))
    || (closed(value, ['connection', 'objectToolSchemas'])
      && typeof value.connection === 'string'
      && isAbsolute(value.connection)
      && value.objectToolSchemas === true);
}

/**
 * Validate and build the per-body stdio MCP registration for `daimon_matrix.agent_chat`,
 * requiring the messaging grant to match this body's authenticated observation runtime,
 * embodiment, incarnation and exact four messaging methods.
 */
export async function matrixMessagingRegistration(profile) {
  const selection = profile?.matrixMessaging;
  if (!selection) return undefined;
  const objectToolSchemas = typeof selection !== 'string';
  const connectionBytes = await privateBytes(objectToolSchemas ? selection.connection : selection, 128 * 1024);
  const { command } = JSON.parse(connectionBytes);
  const bindingFile = Array.isArray(command) ? command.at(-1) : undefined;
  if (!Array.isArray(command) || command.length !== 6
      || !command.every(arg => typeof arg === 'string' && arg.length > 0 && arg.length <= 4096)
      || !isAbsolute(command[0]) || !isAbsolute(bindingFile)
      || !MODULE_ARGS.every((arg, index) => command[index + 1] === arg)) {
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
  const observerIndex = Array.isArray(observerArgs) ? observerArgs.indexOf('--binding') : -1;
  const observerBindingPath = observerIndex >= 1 ? observerArgs[observerIndex + 1] : undefined;
  if (observerIndex < 1 || observerArgs.lastIndexOf('--binding') !== observerIndex
      || typeof observerBindingPath !== 'string' || !isAbsolute(observerBindingPath)) {
    throw new Error('Messaging requires an authenticated Matrix observation binding');
  }
  const observerBytes = await privateBytes(observerBindingPath, 32 * 1024);
  const observer = JSON.parse(observerBytes);
  const observed = observer.observation;
  if (!observed?.client_config || typeof binding.socket !== 'string' || !isAbsolute(binding.socket)
      || typeof observed.socket !== 'string' || !isAbsolute(observed.socket)) {
    throw new Error('Matrix messaging and identity observation socket selections required');
  }
  const [messagingSocket, observationSocket] = await Promise.all([
    realpath(binding.socket), realpath(observed.socket),
  ]);
  const standaloneTribe = basename(observationSocket) === 'matrix.sock'
    && messagingSocket === join(dirname(observationSocket), 'tribe.sock');
  if ((messagingSocket !== observationSocket && !standaloneTribe)
      || !(await stat(messagingSocket)).isSocket() || !(await stat(observationSocket)).isSocket()) {
    throw new Error('Matrix messaging and identity observation must use the same runtime');
  }
  const observedClient = JSON.parse(await privateBytes(observed.client_config, 16 * 1024));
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
      || JSON.stringify([...capability.methods].sort()) !== JSON.stringify(MATRIX_CHAT_METHODS)) {
    throw new Error('Matrix messaging grant differs from the selected live body');
  }
  return {
    server: {
      name: MATRIX_CHAT_SERVER,
      command: '/usr/bin/env',
      args: [
        '-i', 'PATH=/usr/bin:/bin', `HOME=${profile.home}`,
        command[0], ...MODULE_ARGS, bindingFile, 'mcp',
        ...(objectToolSchemas ? ['--object-tool-schemas'] : []),
      ],
      env: [],
    },
    tools: MATRIX_CHAT_TOOLS,
  };
}
