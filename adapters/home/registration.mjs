// Per-topic registration of the scoped Home publisher MCP tool for a worker.
//
// The owner selects one private grants directory per being. A topic is opted
// in only while `<grants>/<topicId>.json` holds that topic's owner-enrolled
// publisher credential (python -m dashboard.home_publisher enroll). Without
// it the worker registers no tool and nothing else about the turn changes.
// The worker passes only the credential path; the publisher reads it per call.
import { createHash } from 'node:crypto';
import { isAbsolute, join } from 'node:path';

import { closed, privateBytes } from '../worker-pipes.mjs';

export const HOME_PUBLISHER_SERVER = 'home_publisher';
export const HOME_PUBLISHER_TOOLS = ['read', 'publish', 'set-visibility'];
const CREDENTIAL = 'daimon.home-topic-publisher/v1';
const TOPIC = /^[1-9][0-9]{0,18}$/;

function selectedBase(base) {
  let target;
  try {
    target = new URL(base);
  } catch {
    return false;
  }
  return (target.protocol === 'https:'
    || (target.protocol === 'http:' && ['127.0.0.1', '[::1]'].includes(target.hostname)))
    && !target.search && !target.hash && !target.username && !target.password
    && base.length <= 2048;
}

/** Closed owner selection: { command, base, grants }. */
export function validHomePublisherSelection(value) {
  return closed(value, ['command', 'base', 'grants'])
    && Array.isArray(value.command) && value.command.length >= 1 && value.command.length <= 8
    && value.command.every(arg => typeof arg === 'string' && arg.length > 0 && arg.length <= 4096
      && !arg.includes('\0'))
    && isAbsolute(value.command[0])
    && typeof value.base === 'string' && selectedBase(value.base)
    && typeof value.grants === 'string' && isAbsolute(value.grants) && !value.grants.includes('\0');
}

/**
 * The topic's stdio MCP registration, or undefined when the topic has no
 * current grant. A missing, foreign-owned, malformed or expired credential
 * registers nothing. `revision` changes when the selection or grant changes.
 */
export async function homePublisherRegistration(selection, topicId, home, now = Date.now()) {
  if (selection === undefined || typeof topicId !== 'string' || !TOPIC.test(topicId)) return undefined;
  if (!validHomePublisherSelection(selection) || typeof home !== 'string' || !isAbsolute(home)) {
    throw new Error('Invalid Home publisher selection');
  }
  const credential = join(selection.grants, topicId + '.json');
  let bytes;
  try {
    bytes = await privateBytes(credential, 4096);
  } catch {
    return undefined;
  }
  let value;
  try {
    value = JSON.parse(bytes);
  } catch {
    return undefined;
  }
  if (value?.schema !== CREDENTIAL || typeof value.topic !== 'string' || !/^[a-f0-9]{24}$/.test(value.topic)
      || typeof value.authorization !== 'string' || (value.expires !== undefined // none: until it is revoked
        && (!Number.isSafeInteger(value.expires) || value.expires * 1000 <= now))) return undefined;
  return {
    server: { type: 'stdio', command: '/usr/bin/env', args: ['-i', 'PATH=/usr/bin:/bin', `HOME=${home}`,
      ...selection.command, '--base', selection.base, '--credential', credential], alwaysLoad: true },
    tools: HOME_PUBLISHER_TOOLS,
    revision: createHash('sha256').update(JSON.stringify([selection.command, selection.base, credential]))
      .update(bytes).digest('hex'),
  };
}
