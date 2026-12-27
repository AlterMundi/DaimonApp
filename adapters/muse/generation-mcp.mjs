#!/usr/bin/env node
// Stdio MCP server that gives a Gateway Muse topic Muse Code's 3D generation.
//
// Muse Code 1.4.28 offers its image_generation and asset_generation tools to
// a headless `muse exec` run on the subscription, but a `muse serve` MSP host
// (the Gateway's topic host) withholds both. This server runs one bounded
// `muse exec` per call in the topic workspace with the same binary, home and
// model, so a 3D request from the topic reaches the subscription's tool. Each
// accepted job is recorded in the workspace ledger with its job ID; the topic
// worker delivers the saved package after the turn.
import { spawn } from 'node:child_process';
import { realpathSync } from 'node:fs';
import { lstat, realpath } from 'node:fs/promises';
import { extname, isAbsolute, join, sep } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { JOB_SCHEMA, parseAssetResult, recordJob } from './models.mjs';

const LIMIT = 1024 * 1024;
const EXEC_TIMEOUT_MS = 12 * 60 * 1000;
const MAX_DESCRIPTION = 2000;

export const TOOLS = [
  {
    name: 'generate_3d_model',
    description: 'Make one textured 3D model (GLB by default) of one static object with Muse Code\'s Meta 3D '
      + 'generation on this subscription: it first makes a clean concept image, then the model, in a new folder '
      + 'under generated_models/ (about a minute). Use it for any request to create a 3D model, 3D object or '
      + 'GLB/FBX/USDZ of something; call it once per object. With a picture the human sent, pass its workspace '
      + 'path as image_path. The result gives the job ID and the file paths; Gateway sends the model, its '
      + 'preview and a job receipt to the human after your reply. Use check_3d_job with the job ID instead of '
      + 'generating again when a job was accepted but its files did not arrive.',
    inputSchema: {
      type: 'object', additionalProperties: false, required: ['description'],
      properties: {
        description: { type: 'string', description: 'The object, in the human\'s words (one object).' },
        image_path: { type: 'string', description: 'Optional PNG or JPEG in this workspace that shows the object, '
          + 'for example telegram_images/<file> from the human. It is cleaned up into a render first.' },
        variant: { type: 'string', enum: ['nano', 'pro'], description: 'nano (faster, every plan) or pro (best '
          + 'quality, higher plans; falls back to nano). Omit unless the human chose.' },
        format: { type: 'string', enum: ['glb', 'fbx', 'usdz'], description: 'Default glb.' },
        target_face_count: { type: 'integer', minimum: 500, maximum: 200000, description: 'Only when the human '
          + 'gives a number or asks for low-poly (2000-5000).' },
      },
    },
  },
  {
    name: 'check_3d_job',
    description: 'Check (status) or fetch (download) an earlier 3D generation job by its job ID, without generating '
      + 'again. download saves the finished files in a new folder under generated_models/.',
    inputSchema: {
      type: 'object', additionalProperties: false, required: ['job_id', 'operation'],
      properties: {
        job_id: { type: 'string', pattern: '^[A-Za-z0-9_-]{1,128}$' },
        operation: { type: 'string', enum: ['status', 'download'] },
      },
    },
  },
];

class Refusal extends Error {}

async function workspaceImage(workspace, path) {
  if (typeof path !== 'string' || !path || path.includes('\0')) throw new Refusal('image_path is invalid');
  const absolute = isAbsolute(path) ? path : join(workspace, path);
  const info = await lstat(absolute).catch(() => undefined);
  const real = await realpath(absolute).catch(() => '');
  if (!info?.isFile() || !real.startsWith(workspace + sep)
      || !['.png', '.jpg', '.jpeg'].includes(extname(real).toLowerCase()) || info.size > 20 * 1024 * 1024) {
    throw new Refusal('image_path must be a PNG or JPEG file in this workspace');
  }
  return real;
}

function generationPrompt({ description, image, variant, format, faces }) {
  return [
    'Make exactly one textured 3D model with the asset_generation tool, as the 3d-asset-generation skill says.',
    'Object: ' + description,
    image ? 'The human\'s own picture of it is attached and saved at ' + image + '. Do the cleanup pass: '
      + 'pass that file to image_generation as image_paths, then pass the generated image to asset_generation.'
      : 'Make its concept image with image_generation first, then pass that image to asset_generation.',
    'asset_generation arguments: ' + JSON.stringify({ ...(variant ? { variant } : {}), format: format ?? 'glb',
      ...(faces ? { target_face_count: faces } : {}) }) + '.',
    'Call asset_generation once. Do not write or change any other file. Reply only with the tool\'s result text.',
  ].join('\n');
}

/** Run one headless Muse Code turn and collect its media tool results. */
export function runExec({ binary, model, workspace, home, prompt, image, timeoutMs = EXEC_TIMEOUT_MS }) {
  return new Promise(resolve => {
    const args = ['exec', '--json', '--model', model, '--yolo', '--workspace', workspace,
      '--disable-request-user-input', '--disable-web-tools', '--max-model-steps', '16',
      ...(image ? ['--image', image] : []), prompt];
    const child = spawn(binary, args, { cwd: workspace, env: { HOME: home, PATH: '/usr/bin:/bin' },
      stdio: ['ignore', 'pipe', 'ignore'] });
    const results = [];
    let sessionId;
    let terminal;
    let finalText;
    let refusal;
    const timer = setTimeout(() => child.kill('SIGTERM'), timeoutMs);
    const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
    lines.on('line', line => {
      if (line.length > LIMIT) return;
      // Meta's quota refusal, wherever the run reports it.
      if (!refusal && /Subscription quota exhausted[^"\\]*/.test(line)) {
        refusal = /Subscription quota exhausted[^"\\]*/.exec(line)[0].slice(0, 300);
      }
      let record;
      try { record = JSON.parse(line); } catch { return; }
      if (record?.stream?.kind === 'session' && typeof record.stream.id === 'string') sessionId ??= record.stream.id;
      const payload = record?.payload;
      if (record?.payload_type === 'tool.result') {
        results.push({ tool: payload?.correlation_facts?.tool_name, outcome: payload?.correlation_facts?.outcome,
          text: payload?.text });
      } else if (record?.payload_type?.startsWith('run.terminal.')) {
        terminal = payload?.terminal ?? record.payload_type.slice('run.terminal.'.length);
        finalText = payload?.text;
      }
    });
    child.on('error', () => {});
    child.on('close', code => {
      clearTimeout(timer);
      resolve({ code, sessionId, terminal, finalText, refusal, results });
    });
  });
}

function receiptOf(parsed, run, extra) {
  const concept = run.results.filter(result => result.tool === 'image_generation')
    .map(result => /Saved generated image to (\S+?\.(?:png|jpe?g))/.exec(result.text ?? '')?.[1]).filter(Boolean).pop();
  return {
    schema: JOB_SCHEMA, jobId: parsed.jobId, recordedAt: new Date().toISOString(),
    ...(parsed.variant ? { variant: parsed.variant } : {}), ...extra,
    execSessionId: run.sessionId ?? null,
    ...(concept ? { conceptImage: isAbsolute(concept) ? concept : join(extra.workspace, concept) } : {}),
    ...(parsed.saved ? { saved: parsed.saved } : { saved: null }),
    resume: 'Use check_3d_job with job_id ' + parsed.jobId + ' (status or download) instead of generating again.',
  };
}

export async function callTool(context, name, input, run = runExec) {
  const { workspace } = context;
  let prompt;
  let image;
  let request;
  if (name === 'generate_3d_model') {
    const { description, image_path: imagePath, variant, format, target_face_count: faces } = input ?? {};
    if (typeof description !== 'string' || !description.trim() || description.length > MAX_DESCRIPTION
        || (variant !== undefined && !['nano', 'pro'].includes(variant))
        || (format !== undefined && !['glb', 'fbx', 'usdz'].includes(format))
        || (faces !== undefined && !(Number.isSafeInteger(faces) && faces >= 500 && faces <= 200000))) {
      throw new Refusal('invalid arguments');
    }
    image = imagePath === undefined ? undefined : await workspaceImage(workspace, imagePath);
    prompt = generationPrompt({ description: description.trim(), image, variant, format, faces });
    request = { operation: 'generate', description: description.trim(), ...(image ? { inputImage: image } : {}),
      ...(variant ? { requestedVariant: variant } : {}), format: format ?? 'glb',
      ...(faces ? { targetFaceCount: faces } : {}) };
  } else if (name === 'check_3d_job') {
    const { job_id: jobId, operation } = input ?? {};
    if (!/^[A-Za-z0-9_-]{1,128}$/.test(jobId ?? '') || !['status', 'download'].includes(operation)) {
      throw new Refusal('invalid arguments');
    }
    prompt = 'Call asset_generation once with ' + JSON.stringify({ operation, job_id: jobId })
      + '. Do not write or change any other file. Reply only with the tool\'s result text.';
    request = { operation, jobId };
  } else {
    throw new Refusal('unknown tool');
  }
  const started = Date.now();
  const result = await run({ ...context, prompt, image });
  const seconds = Math.round((Date.now() - started) / 1000);
  const assets = result.results.filter(entry => entry.tool === 'asset_generation');
  const lines = [];
  for (const asset of assets) {
    const parsed = parseAssetResult(asset.text);
    if (parsed) {
      await recordJob(workspace, receiptOf(parsed, result, { workspace, request, seconds }));
    }
    lines.push(asset.text ?? '(no result text)');
  }
  if (!assets.length) {
    lines.push('No 3D tool result was recorded (Muse Code run ' + (result.terminal ?? 'ended') + ').'
      + (result.refusal ? ' ' + result.refusal : '')
      + (result.finalText ? ' Its reply: ' + String(result.finalText).slice(0, 2000) : ''));
  }
  lines.push('Elapsed: ' + seconds + ' s. Muse Code session: ' + (result.sessionId ?? 'unknown') + '.');
  return { text: lines.join('\n\n'), isError: !assets.some(asset => asset.outcome === 'success') };
}

export async function dispatch(context, packet, run) {
  const { method, params } = packet;
  if (method === 'initialize') {
    const supported = ['2025-03-26', '2025-06-18', '2025-11-25'];
    const requested = params?.protocolVersion;
    return { protocolVersion: supported.includes(requested) ? requested : supported.at(-1),
      capabilities: { tools: {} }, serverInfo: { name: 'gateway-muse-generation', version: '1' } };
  }
  if (method === 'ping') return {};
  if (method === 'tools/list') return { tools: TOOLS };
  if (method !== 'tools/call') return undefined;
  try {
    const { text, isError } = await callTool(context, params?.name, params?.arguments, run);
    return { content: [{ type: 'text', text }], ...(isError ? { isError: true } : {}) };
  } catch (error) {
    return { isError: true, content: [{ type: 'text', text: error instanceof Refusal ? error.message
      : '3D generation is unavailable' }] };
  }
}

function option(args, name) {
  const index = args.indexOf(name);
  const value = index >= 0 ? args[index + 1] : undefined;
  if (typeof value !== 'string' || !value) throw new Error('Missing ' + name);
  return value;
}

async function main() {
  const args = process.argv.slice(2);
  const binary = option(args, '--binary');
  const workspace = await realpath(option(args, '--workspace'));
  const home = option(args, '--home');
  const model = option(args, '--model');
  if (![binary, workspace, home].every(isAbsolute)) throw new Error('Absolute paths required');
  const context = { binary, workspace, home, model };
  const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
  for await (const raw of lines) {
    if (raw.length > LIMIT) throw new Error('MCP message exceeds its bound');
    let packet;
    try { packet = JSON.parse(raw); } catch { continue; }
    if (packet === null || typeof packet !== 'object' || !('id' in packet)) continue;
    const result = await dispatch(context, packet);
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: packet.id,
      ...(result === undefined ? { error: { code: -32601, message: 'Method not found' } } : { result }) }) + '\n');
  }
}

// Run as a program, also through a symlink: Node resolves this module to its
// real path while argv[1] keeps the path it was started with.
function startedAsProgram() {
  if (!process.argv[1]) return false;
  try {
    return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
}

if (startedAsProgram()) await main();
