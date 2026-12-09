'use strict';

// Checks that .github/workflows/hold-guard.yml keeps the hold rule the beta
// merge gate relies on: it reruns when labels change, reads the label list
// from the event payload, fails on an exact "hold" label, and uses no secrets
// and no third-party actions.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const workflowPath = path.join(__dirname, '../workflows/hold-guard.yml');
const workflow = fs.readFileSync(workflowPath, 'utf8');
const policy = fs.readFileSync(path.join(__dirname, '../../docs/ci-policy.md'), 'utf8');

function stepScript() {
  const lines = workflow.split('\n');
  const at = lines.findIndex((line) => line.trim() === 'run: |');
  assert.notEqual(at, -1);
  return lines
    .slice(at + 1)
    .filter((line) => line.trim() !== '')
    .map((line) => line.replace(/^ {10}/, ''))
    .join('\n');
}

function runStep(labels) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hold-guard-'));
  const event = path.join(dir, 'event.json');
  fs.writeFileSync(event, JSON.stringify({ pull_request: { labels: labels.map((name) => ({ name })) } }));
  try {
    execFileSync('bash', ['-c', stepScript()], { env: { ...process.env, GITHUB_EVENT_PATH: event }, stdio: 'pipe' });
    return 0;
  } catch (error) {
    return error.status;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

test('hold-guard runs on PR label changes into beta', () => {
  assert.match(workflow, /types: \[opened, synchronize, reopened, labeled, unlabeled\]/);
  assert.match(workflow, /branches: \[beta\]/);
  assert.match(workflow, /^on:\n  pull_request:/m);
});

test('hold-guard fails on the exact hold label and passes otherwise', () => {
  assert.equal(runStep(['hold']), 1);
  assert.equal(runStep(['merge-ok', 'hold']), 1);
  assert.equal(runStep([]), 0);
  assert.equal(runStep(['merge-ok']), 0);
  assert.equal(runStep(['holdx', 'on-hold']), 0);
});

test('hold-guard uses minimal permissions and no secrets', () => {
  assert.match(workflow, /^permissions: \{\}$/m);
  assert.match(workflow, /pull-requests: read/);
  assert.equal(workflow.includes('secrets.'), false);
  assert.equal(workflow.includes('contents: write'), false);
  assert.equal(workflow.includes('uses:'), false);
});

test('the policy doc names the hold-guard check', () => {
  assert.equal(policy.includes('hold-guard'), true);
});
