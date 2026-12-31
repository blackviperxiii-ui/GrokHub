# Command Centre board guide (Notion access)

Board: "Grok Bot Command Centre" database, data source "Command Center"
(collection://f66443ba-e39d-4eeb-b8fd-14c2d87c3da1). Check it at the start of every session.

## Fields
- Name: card title. Body holds Evidence / Fix / Acceptance.
- Status: Idea, Ready, Doing, Waiting, Needs you, Done, Notes.
- Assigned: who owns the card. Coders: Nyx, Cursor, Antigravity.
- Order: pickup order (number). Lowest Ready Order goes first. Blank = not queued.
- Priority: High, Medium, Low, Eh... Whenever.
- Project: Nyx Agent work is Project = Nyx Agent.
- Result: short outcome or current state with links and any assumptions.
- Picked up: date you started. Done at: date the work landed.
- Archive now / Archive section: archive controls. Leave them alone.

## Finding your work
1. Filter: Status = Ready AND Assigned = your name (Nyx, Cursor or Antigravity).
2. Sort: Priority High first, then lowest Order.
3. Take the top card. Read the whole body, and the linked GitHub issue if there is one.
4. There is no open-PR count cap.

## Working a card
- Start: set Status = Doing and Picked up = now. Add a line to Result saying you started.
- PR opened: put the PR link and a one-line summary in Result.
- Merged to beta (the maintainer's integrator merges it after verifying): cards-sync sets
  Status = Done, Done at and Result, and closes the issue. Only if the card is still
  Doing after that, set them yourself with the PR link and summary.
- Never set Done before the PR has merged to beta.
- Blocked: set Status back to Ready and put a clear note in Result saying
  what blocked you and what's needed. Don't use Needs you.

## Never
- Edit, reassign or reorder cards assigned to anyone else.
- Delete or archive cards, or change the board's schema or options.
- Change Order or Priority on any card.

## Repo rules (blackviperxiii-ui/GrokHub, app "Nyx Agent")
For verification, hold labels, coding lanes and branch updates, AGENTS.md is the current instruction. CI is intentionally disabled for PRs. Do not wait for GitHub Actions or status checks, and do not treat missing checks as a failure. Run the local checks for every area you changed before pushing, and paste the output in the PR body. The full command set, including the separate src-tauri workspace, lives in AGENTS.md under **Local build and proof**. Never add a hold label.
- PRs target beta only. Never main or genesis.
- Squash-merge style: one clean subject line, no Co-authored-by lines.
- Never rebase or force-push. Update a PR branch with `git fetch origin && git merge origin/beta` (a merge commit), rerun the relevant local checks, and push normally.
- Run the local checks for every area you changed before pushing, paste the output in the PR body, then push once.
- There is no open-PR count cap.
- Merges: Never add a hold label. Builders open the PR into beta without a hold label, put the proof in the PR body (what was run and seen, plus the base branch and its starting SHA), and stop. Builders do not merge their own PRs. The maintainer's integrator reviews the PR and its local proof, and a different agent than the builder reviews every PR before the integrator squash-merges it. Never merge into main.
- No personal info in the repo: write 'user' for names and /home/user for paths.
