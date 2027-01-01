# Command Centre board guide (GitHub access only)

Work is planned on the Notion board "Grok Bot Command Centre". Cards with
Status = Ready sync to GitHub issues on blackviperxiii-ui/GrokHub (app "Nyx Agent").
You don't need Notion access: the issue is your copy of the card.

## Finding your work
1. Open issues with your label: nyx, cursor or antigravity.
2. Do High priority first, then lowest Order (both are shown on the card, linked from the issue).
3. Each issue links its Notion card and copies its Evidence / Fix / Acceptance.
4. There is no open-PR count cap.

## Board terms used in issues
- Status: Idea, Ready, Doing, Waiting, Needs you, Done, Notes.
- Assigned: Nyx, Cursor or Antigravity (matches your label).
- Priority: High, Medium, Low, Eh... Whenever.
- Order: pickup sequence. Lower goes first.
- Result: the card's outcome line. Picked up / Done at: start and finish dates.

## Working an issue
- Start: comment on the issue saying you've started (the card moves to Doing).
- PR body must include:
  - `Closes #N` (the issue number)
  - the Notion card URL from the issue
  - a one-line summary of the change
- On merge to beta, the cards-sync workflow sets the card to Done, fills in
  Done at, puts the PR link in Result and closes the issue. Don't do this yourself.
- Blocked: comment on the issue with what blocked you and what's needed,
  then stop. The card goes back to Ready with your note.

## Never
- Work issues labelled for another coder, or change their labels.
- Close or delete issues, or relabel your own issue to someone else.

## Repo rules
For verification, hold labels, coding lanes and branch updates, AGENTS.md is the current instruction. CI is intentionally disabled for PRs. Do not wait for GitHub Actions or status checks, and do not treat missing checks as a failure. Run the local checks for every area you changed before pushing, and paste the output in the PR body. The full command set, including the separate src-tauri workspace, lives in AGENTS.md under **Local build and proof**. Never add a hold label.
- PRs target beta only. Never main or genesis.
- Squash-merge style: one clean subject line, no Co-authored-by lines.
- Never rebase or force-push. Update a PR branch with `git fetch origin && git merge origin/beta` (a merge commit), rerun the relevant local checks, and push normally.
- Run the local checks for every area you changed before pushing, paste the output in the PR body, then push once.
- There is no open-PR count cap.
- Merges: Never add a hold label. Builders open the PR into beta without a hold label, put the proof in the PR body (what was run and seen, plus the base branch and its starting SHA), and stop. Builders do not merge their own PRs. The maintainer's integrator reviews the PR and its local proof, and a different agent than the builder reviews every PR before the integrator squash-merges it. Never merge into main.
- No personal info in the repo: write 'user' for names and /home/user for paths.

## vstack skills
Load the vstack skills before you start (`npx skills add blackviperxiii-ui/vstack -g -y`, or read them from `https://github.com/blackviperxiii-ui/vstack/blob/main/skills/<name>/SKILL.md`). Do not copy them into this repo.
- Every issue: `viper-mode` to plan and verify, `follow-through` from your start comment to the PR.
- Before touching shared code: `blast-radius`. Bugs: `tdd`. PR body: `technical-writing`.
