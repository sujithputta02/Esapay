import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CLI_PATH = path.resolve(__dirname, '../bin/esa.js');

// Unused local port to guarantee fast connection-refused offline behavior
const OFFLINE_URL = 'http://127.0.0.1:59999';

function runCli(args) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [CLI_PATH, ...args], {
      env: { ...process.env, ESA_API_URL: '', ESA_API_KEY: '' },
    });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (d) => { stdout += d; });
    child.stderr.on('data', (d) => { stderr += d; });
    child.on('error', reject);
    child.on('close', (status) => resolve({ status, stdout, stderr }));
  });
}

test('offline audit verify fails closed and never prints VERIFIED or hardcoded 1420/merkle_root', async () => {
  const res = await runCli(['--url', OFFLINE_URL, 'audit', 'verify']);
  const combined = `${res.stdout}\n${res.stderr}`;

  assert.notEqual(res.status, 0, 'offline audit verify must exit non-zero');
  assert.match(combined, /Cannot verify: control plane unreachable at http:\/\/127\.0\.0\.1:59999/);
  assert.match(combined, /OFFLINE \/ SIMULATED SAMPLE — not a verification of any real chain/);
  assert.doesNotMatch(combined, /VERIFIED/i);
  assert.doesNotMatch(combined, /1420/);
  assert.doesNotMatch(combined, /0x8f4d92a1c0e3b7498a5e12f6c9d0382b7194f85e6a32d1c0b874e592a106f3dc/);
  assert.doesNotMatch(combined, /Tamper Detected:\s+NO/i);
});

test('offline audit verify --json fails closed with verified=false and no fabricated blocks', async () => {
  const res = await runCli(['--url', OFFLINE_URL, '--json', 'audit', 'verify']);
  assert.notEqual(res.status, 0, 'offline audit verify --json must exit non-zero');
  const parsed = JSON.parse(res.stdout);
  assert.equal(parsed.verified, false);
  assert.equal(parsed.status, 'unreachable');
  assert.match(parsed.error, /Cannot verify: control plane unreachable/);
  assert.equal(parsed.total_blocks, undefined);
  assert.equal(parsed.merkle_root, undefined);
});

test('offline health fails closed and reflects real unreachable HTTP status', async () => {
  const res = await runCli(['--url', OFFLINE_URL, 'health']);
  const combined = `${res.stdout}\n${res.stderr}`;

  assert.notEqual(res.status, 0, 'offline health must exit non-zero');
  assert.match(combined, /UNREACHABLE at http:\/\/127\.0\.0\.1:59999/);
  assert.doesNotMatch(combined, /HEALTHY/);
  assert.doesNotMatch(combined, /Standalone Evaluation Mode is ACTIVE/);
});

test('offline gateways and checkout explicitly label simulated sample data', async () => {
  const gw = await runCli(['--url', OFFLINE_URL, 'gateways']);
  assert.equal(gw.status, 0);
  assert.match(gw.stdout, /OFFLINE \/ SIMULATED SAMPLE/);

  const gwJson = await runCli(['--url', OFFLINE_URL, '--json', 'gateways']);
  assert.equal(gwJson.status, 0);
  assert.equal(JSON.parse(gwJson.stdout).simulated, true);

  const co = await runCli(['--url', OFFLINE_URL, 'checkout', '--amount', '50000']);
  assert.equal(co.status, 0);
  assert.match(co.stdout, /OFFLINE \/ SIMULATED SAMPLE/);
  assert.doesNotMatch(co.stdout, /https:\/\/esapay\.vercel\.app/);
});

test('live audit verify reports real server response and exits non-zero on tamper', async () => {
  let validMode = true;
  const server = http.createServer((req, res) => {
    res.setHeader('Content-Type', 'application/json');
    res.setHeader('Connection', 'close');
    if (req.url === '/api/audit/verify-chain') {
      res.end(
        JSON.stringify(
          validMode
            ? { is_valid: true, total_blocks: 7, tamper_detected: false, merkle_root: '0xabc123' }
            : { is_valid: false, total_blocks: 7, tamper_detected: true, merkle_root: '0xbad999' }
        )
      );
      return;
    }
    res.statusCode = 404;
    res.end(JSON.stringify({ error: 'not found' }));
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  const liveUrl = `http://127.0.0.1:${port}`;

  try {
    const ok = await runCli(['--url', liveUrl, 'audit', 'verify']);
    assert.equal(ok.status, 0, `stdout=${ok.stdout}\nstderr=${ok.stderr}`);
    assert.match(ok.stdout, /VERIFIED & VALID/);
    assert.match(ok.stdout, /Total Evaluated Blocks:\s+7/);
    assert.match(ok.stdout, /0xabc123/);

    validMode = false;
    const tampered = await runCli(['--url', liveUrl, 'audit', 'verify']);
    assert.notEqual(tampered.status, 0);
    assert.match(tampered.stdout, /INVALID \/ TAMPER DETECTED/);
  } finally {
    server.closeAllConnections?.();
    await new Promise((resolve) => server.close(resolve));
  }
});
