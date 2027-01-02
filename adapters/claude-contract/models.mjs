#!/usr/bin/env node
// The model catalog of Claude Code, as the harness itself lists it: each alias,
// the model it resolves to and its efforts. No prompt is ever submitted. The
// daily pass of scripts/model_registry.py reads it. The login is the caller's
// own (HOME, CLAUDE_CONFIG_DIR).
//
// usage: models.mjs --agent-sdk-module PATH --claude-executable PATH

import { realpathSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { parse } from './agent-sdk-bridge.mjs';

export const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];
export const MODEL_LABEL = /^[a-zA-Z0-9._[\]-]{1,160}$/;
const DEADLINE_MS = 30_000;

export function modelCatalog(models) {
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
  const { module, executable } = parse(process.argv.slice(2));
  const { query } = await import(pathToFileURL(module));
  const abortController = new AbortController();
  const deadline = setTimeout(() => abortController.abort(), DEADLINE_MS);
  const native = query({ prompt: (async function* () {})(), options: {
    abortController, pathToClaudeCodeExecutable: executable, tools: [], settingSources: [],
    persistSession: false, strictMcpConfig: true,
  } });
  try {
    const rows = modelCatalog(await native.supportedModels());
    if (rows.length === 0) throw new Error('Claude listed no model');
    process.stdout.write(JSON.stringify(rows) + '\n');
  } finally {
    native.close();
    clearTimeout(deadline);
  }
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
