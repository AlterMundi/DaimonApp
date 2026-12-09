import { isAbsolute } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';

import { closed, frames, privateBytes, UUID, writeFrame } from '../worker-pipes.mjs';

import { validSharedMemory } from './shared-memory.mjs';
import { controllerBridge, controllerCallKey } from './controller-bridge.mjs';
import { SESSION_GOAL, sessionGoalCall } from '../session-goal.mjs';

import { handoffOutcome } from './handoff-acknowledgement.mjs';
import { selectedWorkspace, validTopicWorkspaceRoot } from './topic-workspace.mjs';

export const BODY = ['beingRef', 'embodimentId', 'incarnationId', 'manifestHash'];

export function validBoundedProfileTools(profile, requiredFields) {
  const selected = ['sharedSkillsDirectory', 'sharedMemory', 'topicWorkspaceRoot'].filter(
    field => profile && Object.hasOwn(profile, field));
  return closed(profile, [...requiredFields, ...selected])
    && (profile.sharedSkillsDirectory === undefined
      || (typeof profile.sharedSkillsDirectory === 'string' && isAbsolute(profile.sharedSkillsDirectory)))
    && (profile.sharedMemory === undefined || validSharedMemory(profile.sharedMemory))
    && validTopicWorkspaceRoot(profile);
}

export function boundedMcpServers(profile, controller) {
  const { body, matrixStatusCommand, sharedSkillsDirectory, sharedMemory } = profile;
  const binding = { body, matrixStatusCommand, sharedSkillsDirectory, sharedMemory, controller };
  return [{
    name: 'matrix',
    command: process.execPath,
    args: [fileURLToPath(new URL('./gateway-worker.mjs', import.meta.url)), '--matrix-mcp'],
    env: [{ name: 'DAIMON_OBSERVATION', value: JSON.stringify(binding) }],
  }];
}

// The shared standing identity is longer than per-body guidance; it has its own bound.
export async function readStandingIdentity(path) {
  const identity = new TextDecoder('utf-8', { fatal: true })
    .decode(await privateBytes(path, 32 * 1024)).trim();
  if (!identity || identity.includes('\0')) throw new Error('Invalid standing identity');
  return identity;
}

export async function readBodyGuidance(path) {
  const guidance = new TextDecoder('utf-8', { fatal: true })
    .decode(await privateBytes(path, 6 * 1024)).trim();
  if (!guidance || guidance.includes('\0')) throw new Error('Invalid receiving body guidance');
  return guidance;
}

export async function runBoundedWorker(schema, profile, controllerTitle, runTurn, { nativeSteering = false, handoffAcknowledgements = false } = {}) {
  const pipe = frames(process.stdin);
  const stop = new AbortController();
  const interrupt = new AbortController();
  let bridge;
  try {
    const input = (await pipe.next()).value;
    const fields = ['schema', 'type', 'inputId', 'sessionId', 'text', 'body', 'workspace', 'resume'];
    const acknowledgement = handoffAcknowledgements && input?.handoffAcknowledgement === true;
    if (acknowledgement) fields.push('handoffAcknowledgement');
    else if (input?.controller === true) fields.push('controller');
    if (!closed(input, fields)
        || input.schema !== schema || input.type !== 'start'
        || !UUID.test(input.inputId) || !UUID.test(input.sessionId)
        || await selectedWorkspace(profile, input?.workspace) === undefined
        || (input.resume !== null && typeof input.resume !== 'string')
        || !closed(input.body, BODY) || !BODY.every(key => input.body[key] === profile.body[key])) {
      throw new Error('Invalid ACP foreground start');
    }
    const correlation = { schema, inputId: input.inputId, sessionId: input.sessionId };
    if (input.controller === true) bridge = await controllerBridge(correlation, process.stdout, stop);
    const nativeTools = new Map();
    // The session_goal tool's native title names it where the controller's does.
    const goalTitle = controllerTitle.replace('interaction_controller', SESSION_GOAL.name);
    const goalTools = new Set();
    let reportAcceptance = false;
    let longTurn = false;
    let steering = false;
    const corrections = [];
    const correctionIds = new Set();
    let onCorrection;
    async function onInputAccepted(nativeSessionId) {
      if (reportAcceptance) {
        await writeFrame(process.stdout, { ...correlation, type: 'input_accepted', nativeSessionId }, stop.signal);
      }
    }
    async function onToolUpdate(update, acceptInput) {
      if (!bridge || !reportAcceptance || typeof update.toolCallId !== 'string') return;
      if (update.sessionUpdate === 'tool_call' && (update.title === controllerTitle || update.title === goalTitle)
          && nativeTools.size < 16 && !nativeTools.has(update.toolCallId)) {
        nativeTools.set(update.toolCallId, null);
        if (update.title === goalTitle) goalTools.add(update.toolCallId);
      }
      if (update.status !== 'in_progress' || nativeTools.get(update.toolCallId) !== null) return;
      const key = controllerCallKey(goalTools.has(update.toolCallId)
        ? sessionGoalCall(update.rawInput) : update.rawInput);
      if (!key) return;
      await acceptInput();
      nativeTools.set(update.toolCallId, key);
    }
    async function claim(key) {
      // The native MCP request and its ACP update arrive on different pipes.
      // Allow a short wait for the exact native receipt without granting calls
      // based on a model-supplied title or an unconfirmed pipe request.
      for (let attempts = 0; key && !interrupt.signal.aborted && attempts < 50; attempts++) {
        for (const [toolId, received] of nativeTools) {
          if (received !== key) continue;
          nativeTools.set(toolId, false);
          return true;
        }
        await delay(10, undefined, { signal: stop.signal });
      }
      return false;
    }
    async function beforeSubmit(nativeSessionId) {
      await writeFrame(process.stdout, {
        ...correlation, type: 'prepare_submission', nativeSessionId, workspace: input.workspace,
        ...(acknowledgement ? { handoffAcknowledgement: true } : {
          targetedInterrupt: true, inputAcceptance: true, workAcceptance: true, longTurn: true,
          ...(nativeSteering ? { steering: true } : {}),
        }),
      }, stop.signal);
      const decision = (await pipe.next()).value;
      const targeted = decision?.targetedInterrupt === true;
      const fields = ['schema', 'type', 'inputId', 'sessionId', 'committed'];
      if (acknowledgement && decision?.handoffAcknowledgement !== true) return false;
      if (acknowledgement) {
        if (!closed(decision, [...fields, 'handoffAcknowledgement'])) return false;
        return Object.entries(correlation).every(([name, value]) => decision[name] === value)
          && decision.type === 'submission_decision' && decision.committed === true;
      }
      if (targeted) fields.push('targetedInterrupt');
      longTurn = decision?.longTurn === true;
      if (longTurn) fields.push('longTurn');
      steering = decision?.steering === true && nativeSteering;
      if (steering) fields.push('steering');
      reportAcceptance = decision?.observeAcceptance === true;
      if (reportAcceptance) fields.push('observeAcceptance');
      if (reportAcceptance && decision?.requireWork === true) fields.push('requireWork');
      if (!closed(decision, fields)
          || !Object.entries(correlation).every(([name, value]) => decision[name] === value)
          || decision.type !== 'submission_decision' || decision.committed !== true) return false;
      async function* commands() {
        for await (const command of pipe) {
          if (targeted && !interrupt.signal.aborted
              && closed(command, ['schema', 'type', 'inputId', 'sessionId'])
              && Object.entries(correlation).every(([name, value]) => command[name] === value)
              && command.type === 'interrupt') {
            interrupt.abort();
            bridge?.interrupt();
            continue;
          }
          if (steering && command?.type === 'steer') {
            if (!closed(command, ['schema', 'type', 'inputId', 'sessionId', 'id', 'text'])
                || !Object.entries(correlation).every(([name, value]) => command[name] === value)
                || !UUID.test(command.id) || correctionIds.has(command.id) || correctionIds.size >= 8
                || typeof command.text !== 'string' || !command.text.trim()
                || Buffer.byteLength(command.text) > 16 * 1024) {
              throw new Error('Invalid ACP correction command');
            }
            correctionIds.add(command.id);
            corrections.push({ id: command.id, text: command.text });
            onCorrection?.();
            continue;
          }
          yield command;
        }
      }
      const pending = commands();
      if (bridge && reportAcceptance) {
        void bridge.serve(pending, nativeSessionId, claim).catch(() => stop.abort());
      } else {
        void pending.next().then(() => stop.abort(), () => stop.abort());
      }
      if (steering) await writeFrame(process.stdout, { ...correlation, type: 'steer_ready' }, stop.signal);
      return true;
    }
    let outcome = await runTurn(input, acknowledgement ? {
      signal: stop.signal, beforeSubmit, mcpServers: [],
    } : {
      signal: stop.signal, beforeSubmit, interruptSignal: interrupt.signal,
      allowLongTurn: () => longTurn,
      mcpServers: boundedMcpServers(profile, bridge?.access), onInputAccepted, onToolUpdate,
      ...(nativeSteering ? {
        takeCorrections: limit => corrections.splice(0, limit),
        listenForCorrections(listener) {
          onCorrection = listener;
          listener();
          return () => { onCorrection = undefined; };
        },
      } : {}),
    });
    if (acknowledgement) outcome = handoffOutcome(outcome, 'qwen_acknowledgement_unqualified');
    if (nativeSteering) {
      const { steerIncorporated } = outcome;
      delete outcome.steerIncorporated;
      if (!steering) delete outcome.steerSubmitted;
      if (steering && Array.isArray(steerIncorporated) && steerIncorporated.length) {
        await writeFrame(process.stdout, {
          ...correlation, type: 'steer_result', ids: steerIncorporated, text: null,
        }, stop.signal);
      }
    }
    await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome }, stop.signal);
  } finally {
    process.stdin.destroy();
    await bridge?.close();
  }
}
