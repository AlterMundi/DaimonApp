import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

import { nativeCorrections } from './native-corrections.mjs';
import { loadAcpSession, runAcpTurn, validateSessionId } from './turn.mjs';

// Built-in catalog of the pinned Qwen 0.28.7 ACP worker. Bare mode
// suppresses discovery but ignores the CLI core-tools allowlist.
const ACKNOWLEDGEMENT_EXCLUSIONS = [
  'advisor', 'agent', 'artifact', 'ask_user_question', 'autofix_pr', 'create_sub_session',
  'cron_create', 'cron_delete', 'cron_list', 'display_image', 'edit', 'enter_plan_mode',
  'enter_worktree', 'exec', 'exit_plan_mode', 'exit_worktree', 'get_goal', 'image_gen',
  'list_agents', 'loop_wakeup', 'lsp', 'manage_memory', 'monitor', 'notebook_edit',
  'omni_caption_audio', 'omni_caption_image', 'omni_clip_audio', 'omni_clip_image',
  'omni_clip_video', 'omni_convert_image', 'omni_downsample_audio', 'omni_downsample_image',
  'omni_downscale_video', 'omni_extract_audio', 'omni_extract_keyframes', 'omni_ocr_image',
  'omni_recall_media_memory', 'omni_transcribe_audio', 'omni_understand_video_segments',
  'propose_goal', 'read_mcp_resource', 'record_artifact', 'record_source', 'report_findings',
  'request_shutdown', 'run_shell_command', 'save_memory', 'search_memory', 'send_message',
  'skill', 'structured_output', 'task_create', 'task_list', 'task_stop', 'task_update',
  'team_create', 'team_delete', 'team_plan_approval', 'todo_write', 'tool_call',
  'tool_search', 'update_goal', 'web_fetch', 'web_search', 'workflow', 'write_file',
  'zoom_image',
];

/** Run a turn using an owner-selected Qwen profile and an exact topic binding. */
export async function runQwenTurn({
  binary, cwd, env, mcpServers, nativeSessionId, freshSessionId, model, text, instructions,
  beforeSubmit, signal, interruptSignal, onInputAccepted, onToolUpdate, allowLongTurn, takeCorrections, unrestricted = false, acknowledgement = false,
}) {
  const args = ['--acp', '--no-telemetry'];
  if (acknowledgement) args.push('--approval-mode', 'plan', '--exclude-tools', ...ACKNOWLEDGEMENT_EXCLUSIONS);
  else if (unrestricted) args.push('--approval-mode', 'yolo');
  if (acknowledgement && (!model || mcpServers.length || takeCorrections || unrestricted)) {
    throw new TypeError('Qwen acknowledgement requires the pinned model and read-only tool path');
  }
  if (model) args.push('--bare', '--auth-type', 'openai', '--model', model);
  function verifyModel(selection) {
    if (!model) return;
    const { currentModelId, availableModels } = selection.models ?? {};
    const entry = availableModels?.length === 1 && availableModels[0];
    if (entry?.modelId !== currentModelId || entry?._meta?.baseModelId !== model
        || entry._meta.authType !== 'openai' || entry._meta.isRuntime !== true) {
      throw new Error('Qwen Code selected a different model or provider');
    }
  }
  const selectedCatalog = Boolean(model && mcpServers.length);
  async function verifyCatalog(request, sessionId) {
    if (!selectedCatalog) return;
    for (let attempt = 0; attempt < 40; attempt++) {
      const status = await request('qwen/status/workspace/mcp/tools', {
        serverName: 'matrix', sessionId,
      });
      if (status.tools?.some(tool => tool.serverToolName === 'daimon_status' && tool.isValid)) return;
      if (status.errors?.length) throw new Error('Qwen cannot load its selected tools');
      await delay(250, undefined, { signal });
    }
    throw new Error('Qwen did not register its selected tools');
  }
  const corrections = takeCorrections ? nativeCorrections() : undefined;
  const steering = corrections ? {
    async onPromptRequest(method, _params, interrupted) {
      if (method !== 'craft/drainMidTurnQueue') return undefined;
      const messages = [];
      if (!interrupted) {
        for (const correction of await takeCorrections(corrections.remaining)) {
          messages.push(corrections.register(correction));
          corrections.markSubmitted(correction.id);
        }
      }
      return { messages, hasQueuedPrompt: false };
    },
    afterPrompt(request, initialized, sessionId) {
      return corrections.readback(request, initialized, { cwd, mcpServers, sessionId });
    },
  } : {};
  let qualifiedSubscriptionError = false;
  function promptQuota(error) {
    // The pinned Qwen release attaches this payload only for its typed
    // subscription refusal. Its ordinary ACP internal errors are free text.
    const quota = error?.data?.subscriptionQuota;
    if (!qualifiedSubscriptionError || error?.code !== -32603 || quota?.type !== 'subscription_quota') {
      return undefined;
    }
    const reset = quota.resetAt;
    return {
      window: 'provider_tier',
      ...(Number.isSafeInteger(reset) && reset > 0 && reset <= 253402300799 ? { resets_at: reset } : {}),
    };
  }
  let mcpDirectory;
  try {
    if (selectedCatalog) {
      // Register the owner-selected catalog explicitly in bare mode so the
      // native workspace MCP inventory can attest it before submission.
      mcpDirectory = await mkdtemp(join(tmpdir(), 'daimon-qwen-mcp-'));
      const configuration = join(mcpDirectory, 'mcp.json');
      const namedServers = Object.fromEntries(mcpServers.map(server => [
        server.name, {
          command: server.command,
          args: server.args,
          env: Object.fromEntries(server.env.map(({ name, value }) => [name, value])),
        },
      ]));
      await writeFile(configuration, JSON.stringify({ mcpServers: namedServers }), {
        mode: 0o600, flag: 'wx',
      });
      args.push('--mcp-config', configuration, '--allowed-mcp-server-names', ...Object.keys(namedServers));
      if (Object.hasOwn(namedServers, 'matrix')) {
        args.push('--allowed-tools', ...['daimon_status', 'shared_skill', 'dmk_recall', 'interaction_controller', 'session_goal']
          .map(tool => `mcp__matrix__${tool}`));
      }
      mcpServers = [];
    }
    const result = await runAcpTurn({
      binary, args, cwd, env, text, instructions, beforeSubmit, signal, interruptSignal, onInputAccepted, onToolUpdate, allowLongTurn,
      ...steering, promptQuota,
      unavailable: 'qwen_unavailable',
      openFailure: 'qwen_session_unconfirmed',
      allowLargeCommandList: true,
      async openSession(request, initialized) {
        if (initialized.agentInfo?.name !== 'qwen-code'
            || (model && initialized.agentInfo.version !== '0.28.7')) {
          throw new Error('Qualified Qwen Code ACP required');
        }
        qualifiedSubscriptionError = initialized.agentInfo.version === '0.28.7';
        if (nativeSessionId !== undefined) {
          const sessionId = nativeSessionId;
          const loaded = await loadAcpSession(request, initialized, { cwd, mcpServers, sessionId });
          verifyModel(loaded);
          await verifyCatalog(request, sessionId);
          return sessionId;
        }
        const params = { cwd, mcpServers };
        if (freshSessionId !== undefined) {
          params._meta = { 'qwen-code/sessionId': validateSessionId(freshSessionId) };
        }
        const started = await request('session/new', params);
        if (freshSessionId !== undefined && started?.sessionId !== freshSessionId) {
          throw new Error('Qwen Code created a different native session');
        }
        if (model) verifyModel(started ?? {});
        await verifyCatalog(request, started?.sessionId);
        return started?.sessionId;
      },
    });
    return corrections ? corrections.outcome(result) : result;
  } finally {
    if (mcpDirectory) await rm(mcpDirectory, { recursive: true, force: true });
  }
}
