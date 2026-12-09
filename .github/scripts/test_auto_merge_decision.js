'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { REVIEW_ONLY, assessChecks, changesRequestedByOwner, planAutoMerge } = require('./auto_merge_decision.js');

const greenChecks = {
  runs: [
    { name: 'fmt', status: 'completed', conclusion: 'success' },
    { name: 'guards', status: 'completed', conclusion: 'success' },
    { name: 'linux', status: 'completed', conclusion: 'success' },
    { name: 'windows', status: 'completed', conclusion: 'success' },
    { name: 'pii-guard', status: 'completed', conclusion: 'success' },
  ],
  combinedState: 'success',
  combinedTotal: 5,
};

function openBeta(overrides) {
  return {
    state: 'open',
    baseRef: 'beta',
    draft: false,
    labels: [],
    changesRequested: false,
    title: 'Fix the parser',
    number: 1234,
    body: 'every check green',
    ...overrides,
  };
}

test('AC-1 labels [] on an open beta PR disables and does not merge', () => {
  const plan = planAutoMerge(openBeta({ labels: [], draft: false }), greenChecks);
  assert.equal(plan.action, 'disable');
  assert.equal(plan.reason, 'missing merge-ok');
  assert.equal(plan.enable, false);
  assert.equal(plan.merge, false);
  assert.equal(plan.mergeMethod, undefined);
  assert.equal(plan.commitHeadline, undefined);
});

test('AC-2 merge-ok enables squash with the numbered headline and a stripped body', () => {
  const plan = planAutoMerge(openBeta({
    labels: ['merge-ok'],
    title: 'Fix the parser',
    number: 1234,
    body: 'Fix the parser tests.\n\nCo-authored-by: Someone <a@b.c>\n',
  }), greenChecks);
  assert.equal(plan.action, 'enable');
  assert.equal(plan.enable, true);
  assert.equal(plan.mergeMethod, 'SQUASH');
  assert.equal(plan.commitHeadline, 'Fix the parser (#1234)');
  assert.equal(plan.commitBody, 'Fix the parser tests.');
  assert.equal(plan.commitBody.includes('Co-authored-by: Someone <a@b.c>'), false);
  assert.equal(plan.merge, true);
});

test('AC-3 pending or red required checks do not fallback-merge', () => {
  const red = assessChecks({
    runs: [
      { name: 'fmt', status: 'completed', conclusion: 'success' },
      { name: 'guards', status: 'completed', conclusion: 'success' },
      { name: 'linux', status: 'completed', conclusion: 'failure' },
      { name: 'windows', status: 'completed', conclusion: 'success' },
      { name: 'pii-guard', status: 'completed', conclusion: 'success' },
    ],
    combinedState: 'failure',
    combinedTotal: 5,
  });
  assert.equal(red.merge, false);
  assert.equal(red.waiting, false);
  assert.equal(red.reason, 'not merging, red: linux status=failure');

  const pending = assessChecks({
    runs: [
      { name: 'fmt', status: 'completed', conclusion: 'success' },
      { name: 'linux', status: 'in_progress', conclusion: null },
    ],
    combinedState: 'pending',
    combinedTotal: 2,
  });
  assert.equal(pending.merge, false);
  assert.equal(pending.waiting, true);
  assert.equal(pending.reason, 'not merging yet, still waiting on: linux');
  assert.deepEqual(pending.waitingNames, ['linux']);

  const redPlan = planAutoMerge(openBeta({ labels: ['merge-ok'] }), {
    runs: [{ name: 'linux', status: 'completed', conclusion: 'failure' }],
    combinedState: 'failure',
    combinedTotal: 1,
  });
  assert.equal(redPlan.action, 'enable');
  assert.equal(redPlan.enable, true);
  assert.equal(redPlan.merge, false);
  assert.equal(redPlan.gateReason, 'not merging, red: linux status=failure');

  const pendingPlan = planAutoMerge(openBeta({ labels: ['merge-ok'] }), {
    runs: [{ name: 'windows', status: 'queued', conclusion: null }],
    combinedState: 'pending',
    combinedTotal: 1,
  });
  assert.equal(pendingPlan.merge, false);
  assert.equal(pendingPlan.waiting, true);
  assert.equal(pendingPlan.gateReason, 'not merging yet, still waiting on: windows');

  const self = assessChecks({
    runs: [
      { name: 'fmt', status: 'completed', conclusion: 'success' },
      { name: 'auto-merge', status: 'in_progress', conclusion: null },
    ],
    combinedState: 'success',
    combinedTotal: 0,
  });
  assert.equal(self.merge, true);
  assert.equal(self.reason, '');
});

test('the claude-review check never holds or blocks the fallback merge', () => {
  const running = assessChecks({
    runs: [
      { name: 'fmt', status: 'completed', conclusion: 'success' },
      { name: 'linux', status: 'completed', conclusion: 'success' },
      { name: 'claude-review', status: 'in_progress', conclusion: null },
    ],
    combinedState: 'success',
    combinedTotal: 0,
  });
  assert.deepEqual(running, { merge: true, waiting: false, waitingNames: [], reason: '' });

  const red = assessChecks({
    runs: [
      { name: 'fmt', status: 'completed', conclusion: 'success' },
      { name: 'claude-review', status: 'completed', conclusion: 'failure' },
    ],
    combinedState: 'success',
    combinedTotal: 0,
  });
  assert.deepEqual(red, { merge: true, waiting: false, waitingNames: [], reason: '' });

  const linuxPending = assessChecks({
    runs: [
      { name: 'linux', status: 'queued', conclusion: null },
      { name: 'claude-review', status: 'in_progress', conclusion: null },
    ],
    combinedState: 'success',
    combinedTotal: 0,
  });
  assert.equal(linuxPending.merge, false);
  assert.equal(linuxPending.waiting, true);
  assert.deepEqual(linuxPending.waitingNames, ['linux']);
  assert.equal(linuxPending.reason, 'not merging yet, still waiting on: linux');

  // Only the exact job name is review-only; a lookalike still gates.
  const lookalike = assessChecks({
    runs: [{ name: 'claude-review-gate', status: 'completed', conclusion: 'failure' }],
    combinedState: 'success',
    combinedTotal: 0,
  });
  assert.equal(lookalike.merge, false);
  assert.equal(lookalike.reason, 'not merging, red: claude-review-gate status=success');

  // The ignored name is claude.yml's only job, so renaming it there fails here.
  const claude = fs.readFileSync(path.join(__dirname, '../workflows/claude.yml'), 'utf8');
  const jobs = [...claude.split('\njobs:\n')[1].matchAll(/^  ([\w-]+):$/gm)].map(m => m[1]);
  assert.deepEqual(jobs, ['claude-review']);
  assert.deepEqual(REVIEW_ONLY, ['claude-review']);
});

test('AC-4 base main does not enable or merge even with merge-ok', () => {
  const plan = planAutoMerge(openBeta({
    baseRef: 'main',
    labels: ['merge-ok'],
  }), greenChecks);
  assert.equal(plan.action, 'skip');
  assert.equal(plan.reason, 'not an open beta PR');
  assert.equal(plan.enable, false);
  assert.equal(plan.merge, false);
  assert.equal(plan.mergeMethod, undefined);
});

test('AC-5 hold, visual, needs-windows-shots, and draft win over merge-ok', () => {
  const cases = [
    { labels: ['merge-ok', 'hold'], draft: false, reason: 'hold label: hold' },
    { labels: ['merge-ok', 'visual'], draft: false, reason: 'hold label: visual' },
    { labels: ['merge-ok', 'needs-windows-shots'], draft: false, reason: 'hold label: needs-windows-shots' },
    { labels: ['merge-ok'], draft: true, reason: 'draft' },
  ];
  for (const item of cases) {
    const plan = planAutoMerge(openBeta({
      labels: item.labels,
      draft: item.draft,
    }), greenChecks);
    assert.equal(plan.action, 'disable');
    assert.equal(plan.reason, item.reason);
    assert.equal(plan.enable, false);
    assert.equal(plan.merge, false);
    assert.equal(plan.mergeMethod, undefined);
  }
});

test('AC-5 losing merge-ok disables even when auto-merge was already on', () => {
  const plan = planAutoMerge(openBeta({
    labels: [],
    autoMergeOn: true,
  }), greenChecks);
  assert.equal(plan.action, 'disable');
  assert.equal(plan.reason, 'missing merge-ok');
  assert.equal(plan.enable, false);
  assert.equal(plan.merge, false);
});

test('changes requested disables even with merge-ok', () => {
  assert.equal(changesRequestedByOwner([
    { user: { login: 'owner' }, state: 'CHANGES_REQUESTED' },
    { user: { login: 'owner' }, state: 'COMMENTED' },
  ], 'owner'), true);
  assert.equal(changesRequestedByOwner([
    { user: { login: 'owner' }, state: 'CHANGES_REQUESTED' },
    { user: { login: 'owner' }, state: 'APPROVED' },
  ], 'owner'), false);
  assert.equal(changesRequestedByOwner([
    { user: { login: 'copilot-pull-request-reviewer' }, state: 'CHANGES_REQUESTED' },
  ], 'owner'), true);
  assert.equal(changesRequestedByOwner([
    { user: { login: 'reviewer' }, state: 'CHANGES_REQUESTED' },
  ], 'owner'), false);

  const plan = planAutoMerge(openBeta({
    labels: ['merge-ok'],
    changesRequested: true,
  }), greenChecks);
  assert.equal(plan.action, 'disable');
  assert.equal(plan.reason, 'changes requested');
  assert.equal(plan.enable, false);
  assert.equal(plan.merge, false);
});

test('AC-3 and AC-4 stay in the workflow and the policy doc', () => {
  const workflow = fs.readFileSync(path.join(__dirname, '../workflows/auto-merge.yml'), 'utf8');
  const caller = fs.readFileSync(path.join(__dirname, '../workflows/ci.yml'), 'utf8');
  const policy = fs.readFileSync(path.join(__dirname, '../../docs/ci-policy.md'), 'utf8');

  assert.equal(workflow.includes("github.event.pull_request.base.ref == 'beta'"), true);
  assert.equal(workflow.includes('enablePullRequestAutoMerge'), true);
  assert.equal(workflow.includes('mergeMethod:SQUASH'), true);
  assert.equal(workflow.includes('github.rest.pulls.merge'), true);
  assert.equal(workflow.includes("core.info('disable: ' + why)"), true);
  assert.equal(workflow.includes('disablePullRequestAutoMerge'), true);
  assert.equal(workflow.includes("if (!pr.auto_merge) return;"), true);
  assert.equal(workflow.includes("decision.action !== 'enable'"), true);
  assert.equal(workflow.includes('not merging, red'), false);

  const disableAt = workflow.indexOf("decision.action !== 'enable'");
  const enableAt = workflow.indexOf('enablePullRequestAutoMerge');
  const mergeAt = workflow.indexOf('github.rest.pulls.merge');
  assert.equal(disableAt > 0 && disableAt < enableAt && enableAt < mergeAt, true);
  assert.equal(workflow.includes('createLabel'), false);
  assert.equal(workflow.includes('addLabels'), false);
  assert.equal(workflow.includes('issues.createLabel'), false);

  assert.equal(caller.includes('merge-ok'), true);
  assert.equal(policy.includes('merge-ok'), true);
  assert.equal(
    policy.includes('Required check names (`fmt`, `guards`, `linux`, `windows`, `pii-guard`)'),
    true,
  );
  assert.equal(policy.includes('Turns on squash auto-merge'), false);
});
