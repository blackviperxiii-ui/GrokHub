'use strict';

// Pure decision for .github/workflows/auto-merge.yml.
// The workflow is the only caller that talks to the GitHub API.
// This module never enables auto-merge, never merges, and never creates labels.

const HOLD = ['needs-windows-shots', 'visual', 'hold'];
const MERGE_OK = 'merge-ok';
// Review-only checks (claude.yml's job): their comments are input for the
// reviewer, not a gate, so the fallback merge neither waits on them nor
// treats them as red.
const REVIEW_ONLY = ['claude-review'];

const TRAILER = /^\s*(co-authored-by|signed-off-by|reviewed-by|acked-by|tested-by|helped-by|suggested-by|reported-by)\s*:/i;

function commitBody(body) {
  return (body || '')
    .split(/\r?\n/)
    .filter(line => !TRAILER.test(line))
    // Agent attribution lines stay on the PR, not in beta's history.
    .filter(line => !/^\s*(_Requested by\b|<!--.*-->\s*$)/.test(line) && !/claude\.ai\/code\//.test(line))
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

function commitHeadline(title, number) {
  return `${title} (#${number})`;
}

// Latest non-comment review from the repo owner or a Copilot review.
function changesRequestedByOwner(reviews, owner) {
  const latest = {};
  for (const review of reviews || []) {
    const who = (review.user && review.user.login) || '';
    if (review.state === 'COMMENTED' || review.state === 'PENDING') continue;
    if (who === owner || /copilot/i.test(who)) latest[who] = review.state;
  }
  return Object.values(latest).includes('CHANGES_REQUESTED');
}

// pr.labels is an array of label names. pr.baseRef is the base branch name.
// Returns action enable, disable, or skip. skip does not touch auto-merge
// (not an open beta PR). disable turns it off when it is already on.
function decideAutoMerge(pr) {
  if (pr.state !== 'open' || pr.baseRef !== 'beta') {
    return { action: 'skip', reason: 'not an open beta PR' };
  }
  if (pr.draft) {
    return { action: 'disable', reason: 'draft' };
  }
  const labels = pr.labels || [];
  const held = labels.filter(name => HOLD.includes(name));
  if (held.length) {
    return { action: 'disable', reason: 'hold label: ' + held.join(',') };
  }
  if (pr.changesRequested) {
    return { action: 'disable', reason: 'changes requested' };
  }
  if (!labels.includes(MERGE_OK)) {
    return { action: 'disable', reason: 'missing merge-ok' };
  }
  return {
    action: 'enable',
    reason: 'merge-ok',
    mergeMethod: 'SQUASH',
    commitHeadline: commitHeadline(pr.title, pr.number),
    commitBody: commitBody(pr.body),
  };
}

// Fallback pulls.merge gate. Same conclusions as the previous inline loop:
// success, skipped, and neutral are clear; anything else completed is red.
// A check whose name matches /auto-merge/ is this job and is ignored, and so
// is a REVIEW_ONLY check, running or finished red.
function assessChecks(input) {
  const runs = (input && input.runs) || [];
  const others = runs.filter(run => !/auto-merge/i.test(run.name) && !REVIEW_ONLY.includes(run.name));
  const waiting = others.filter(run => run.status !== 'completed').map(run => run.name);
  const red = others
    .filter(run => run.status === 'completed' && !['success', 'skipped', 'neutral'].includes(run.conclusion))
    .map(run => run.name);
  const combinedState = input && input.combinedState;
  const combinedTotal = input && input.combinedTotal;
  if (red.length || combinedState === 'failure' || combinedState === 'error') {
    return {
      merge: false,
      waiting: false,
      waitingNames: [],
      reason: 'not merging, red: ' + red.join(', ') + ' status=' + combinedState,
    };
  }
  if (waiting.length || (combinedTotal && combinedState === 'pending')) {
    return {
      merge: false,
      waiting: true,
      waitingNames: waiting,
      reason: 'not merging yet, still waiting on: ' + waiting.join(', '),
    };
  }
  return { merge: true, waiting: false, waitingNames: [], reason: '' };
}

// enable is the auto-merge mutation. merge is the fallback pulls.merge,
// and it is allowed only after enable was refused because the PR is already
// clean or unstable. Neither is allowed unless decideAutoMerge says enable.
function planAutoMerge(pr, checks) {
  const decision = decideAutoMerge(pr);
  if (decision.action !== 'enable') {
    return {
      action: decision.action,
      reason: decision.reason,
      enable: false,
      merge: false,
    };
  }
  const gate = assessChecks(checks);
  return {
    action: 'enable',
    reason: decision.reason,
    enable: true,
    merge: gate.merge === true,
    mergeMethod: decision.mergeMethod,
    commitHeadline: decision.commitHeadline,
    commitBody: decision.commitBody,
    gateReason: gate.reason,
    waiting: gate.waiting,
  };
}

module.exports = {
  HOLD,
  MERGE_OK,
  REVIEW_ONLY,
  commitBody,
  commitHeadline,
  changesRequestedByOwner,
  decideAutoMerge,
  assessChecks,
  planAutoMerge,
};
