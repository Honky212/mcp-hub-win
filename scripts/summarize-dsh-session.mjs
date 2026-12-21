import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import zlib from 'node:zlib';

const input = process.argv[2];
if (!input) {
  console.error('usage: node summarize-dsh-session.mjs <session.v4.jsonl[.zstd]>');
  process.exit(2);
}

let bytes = fs.readFileSync(input);
if (input.endsWith('.zstd')) bytes = zlib.zstdDecompressSync(bytes);
const events = bytes
  .toString('utf8')
  .split(/\r?\n/)
  .filter(Boolean)
  .map((line) => JSON.parse(line));

let sessionId =
  path.basename(path.dirname(input)).match(/session-[0-9a-f-]+/i)?.[0] ||
  path.basename(input).match(/session-[0-9a-f-]+/i)?.[0];
let model;
let contextWindow;
const requests = [];
const calls = new Map();

function findSessionId(value) {
  if (!value || typeof value !== 'object') return;
  for (const [key, nested] of Object.entries(value)) {
    if (key === 'sessionId' && typeof nested === 'string') {
      sessionId = nested;
      return;
    }
    findSessionId(nested);
    if (sessionId) return;
  }
}

for (const event of events) {
  findSessionId(event);
  if (event.type === 'request/context') {
    model = event.data?.model;
    contextWindow = event.data?.contextWindow;
  }
  if (event.type === 'assistant/message' && event.data?.usage) {
    requests.push({
      turn: event.data.turn,
      step: event.data.step,
      usage: event.data.usage,
    });
  }
  if (event.type === 'tool/call') {
    calls.set(event.data.callId, {
      callId: event.data.callId,
      name: event.data.name,
      turn: event.data.turn,
      step: event.data.step,
      error: null,
    });
  }
  if (event.type === 'tool/result') {
    const callId = event.data?.message?.source?.toolCallId;
    const call = calls.get(callId);
    if (call) call.error = event.data.message.isError === true;
  }
}

const usageTotals = {};
for (const request of requests) {
  for (const [key, value] of Object.entries(request.usage)) {
    if (typeof value === 'number') usageTotals[key] = (usageTotals[key] || 0) + value;
  }
}

const projectionPath = sessionId
  ? path.join(
      process.env.DSH_HOME || path.join(os.homedir(), '.dsh'),
      'storages',
      'session_projcache',
      'sessions',
      `${sessionId}.json`,
    )
  : undefined;
let projection;
if (projectionPath && fs.existsSync(projectionPath)) {
  const data = JSON.parse(fs.readFileSync(projectionPath, 'utf8'));
  const rows = data.record?.rows || {};
  projection = {
    contextBreakdown: rows.contextBreakdown?.val?.breakdown,
    contextPressure: rows.contextPressure?.val,
    providerTotals: rows.tokenUsage?.val?.totals,
  };
}

console.log(
  JSON.stringify(
    {
      sessionId,
      model,
      contextWindow,
      requests,
      usageTotals,
      toolCalls: [...calls.values()],
      projection,
    },
    null,
    2,
  ),
);
