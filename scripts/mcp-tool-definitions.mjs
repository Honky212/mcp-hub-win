import { spawn } from 'node:child_process';
import process from 'node:process';

const separator = process.argv.indexOf('--');
const command = separator >= 0 ? process.argv[separator + 1] : undefined;
const args = separator >= 0 ? process.argv.slice(separator + 2) : [];
if (!command) {
  console.error('usage: node mcp-tool-definitions.mjs -- <stdio-mcp-command> [...args]');
  process.exit(2);
}

const timeoutMs = Number(process.env.MCP_HUB_PROBE_TIMEOUT_MS || 30_000);
const child = spawn(command, args, {
  stdio: ['pipe', 'pipe', 'pipe'],
  windowsHide: true,
});

let buffer = '';
let stderr = '';
let nextId = 1;
let tools = [];
let serverInfo;
let serverInstructions;
const timer = setTimeout(() => {
  child.kill();
  console.error(`MCP tool-definition probe timed out after ${timeoutMs} ms`);
  process.exit(3);
}, timeoutMs);

function send(message) {
  child.stdin.write(`${JSON.stringify(message)}\n`);
}

child.stderr.on('data', (chunk) => {
  stderr += chunk.toString();
});

child.on('error', (error) => {
  clearTimeout(timer);
  console.error(`starting ${command}: ${error.message}`);
  process.exit(4);
});

child.stdout.on('data', (chunk) => {
  buffer += chunk.toString();
  let newline;
  while ((newline = buffer.indexOf('\n')) >= 0) {
    const line = buffer.slice(0, newline).trim();
    buffer = buffer.slice(newline + 1);
    if (!line) continue;
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      continue;
    }
    if (message.id === 1) {
      if (message.error) {
        fail(`initialize failed: ${JSON.stringify(message.error)}`);
      }
      serverInfo = message.result?.serverInfo;
      serverInstructions = message.result?.instructions;
      send({ jsonrpc: '2.0', method: 'notifications/initialized', params: {} });
      const id = nextId++;
      send({ jsonrpc: '2.0', id, method: 'tools/list', params: {} });
    } else if (message.id >= 2) {
      if (message.error) {
        fail(`tools/list failed: ${JSON.stringify(message.error)}`);
      }
      tools = tools.concat(message.result?.tools || []);
      if (message.result?.nextCursor !== undefined) {
        const id = nextId++;
        send({
          jsonrpc: '2.0',
          id,
          method: 'tools/list',
          params: { cursor: message.result.nextCursor },
        });
      } else {
        finish();
      }
    }
  }
});

function finish() {
  const definitions = Buffer.byteLength(JSON.stringify(tools), 'utf8');
  const instructions = Buffer.byteLength(serverInstructions || '', 'utf8');
  console.log(
    JSON.stringify({
      serverInfo,
      toolCount: tools.length,
      toolDefinitionBytes: definitions,
      serverInstructionsBytes: instructions,
      combinedMcpDefinitionBytes: definitions + instructions,
      toolNames: tools.map((tool) => tool.name),
    }),
  );
  clearTimeout(timer);
  child.kill();
  process.exit(0);
}

function fail(message) {
  clearTimeout(timer);
  child.kill();
  console.error(stderr ? `${message}\n${stderr}` : message);
  process.exit(5);
}

send({
  jsonrpc: '2.0',
  id: 1,
  method: 'initialize',
  params: {
    protocolVersion: '2025-06-18',
    capabilities: {},
    clientInfo: { name: 'mcp-hub-definition-probe', version: '0.1.0' },
  },
});
