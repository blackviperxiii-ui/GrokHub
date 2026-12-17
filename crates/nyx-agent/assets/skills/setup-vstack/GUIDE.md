# Setup Vstack — host guide

Use this after the short form in `SKILL.md`. This guide is complete on its own: a skills-only install (`.agents/skills/`, `~/.claude/skills/` and so on) ships no `docs/` or `scripts/` folder, so never send the user to a file that is not on their disk. `docs/CONSUMING.md` holds the longer Works-with matrix. It is on disk in a plugin install or a clone, and at `https://github.com/blackviperxiii-ui/vstack/blob/main/docs/CONSUMING.md` otherwise.

`install_for.sh` lives in a vstack clone (`scripts/install_for.sh`). With no clone on the machine, use the release one-liner in section 2, or clone first with `git clone https://github.com/blackviperxiii-ui/vstack`.

## 1. Detect host

Explicit user target wins (`setup for Claude`, `--host antigravity`, Antigravity IDE session, etc.).

Otherwise self-identify from the **running agent product**, then path cues. A consumer repo may contain `.cursor-plugin/` while you run in another host — product identity beats repo layout.

| Signal | Host |
|--------|------|
| **Google Antigravity** IDE, Gemini agent panel, or user says Antigravity | `antigravity` |
| `~/.gemini/` present as the active config home (global rules/skills) | `antigravity` |
| Cursor IDE / Cloud Agent / Cursor plugin context in **this** session | `cursor` |
| Claude Code / `.claude/` plugin context | `claude` |
| Grok Build / `.grok/` | `grok` |
| Codex, Muse, Windsurf, OpenCode (portable `.agents/skills`) | that name, or `agents` |
| Aider / Continue | documented-generic only — point at CONSUMING; do not invent skill dirs |

**Antigravity discovery (first-class; cite in PR when changing):**

| Kind | Documented path |
|------|-----------------|
| Skills (project) | `.agents/skills/<skill>/SKILL.md` — `install_for.sh --host antigravity --project …` |
| Skills (global) | `~/.gemini/config/skills/` — `install_for.sh --host antigravity --global` |
| Always-on rules | `AGENTS.md` / `GEMINI.md` (root or `.agents/`), or `.agents/rules/*.md` with YAML `trigger` (`always_on`, `glob`, etc.) |
| Global always-on | `~/.gemini/GEMINI.md`, `~/.gemini/AGENTS.md`, or `~/.gemini/config/rules/*.md` |

Sources: Google Antigravity docs (rules vs skills; Agent Skills standard under `.agents/skills/`); global skills under `~/.gemini/config/skills/` (replacing legacy `~/.gemini/config/workflows/`).

Never assume `cursor` because vstack is developed in Cursor or ships `.cursor-plugin/`. If Antigravity (or any non-Cursor host) is plausible, pick it before installing or writing config.

## 2. Install skills

Prefer marketplace/plugin when the host has one. Else release or clone install. From a **vstack checkout**:

| Host | Preferred | Fallback |
|------|-----------|----------|
| `cursor` | Team marketplace **Import from Repo** (CONSUMING Projects checklist) or local plugin | `install_for.sh --host cursor --global` or `--project …` → `.agents/skills` |
| `claude` | `/plugin marketplace add blackviperxiii-ui/vstack` then `/plugin install vstack@vstack` | `install.sh --target claude` or `install_for.sh --host claude` (`--global` or `--project`) |
| `codex` / `muse` / `windsurf` / `opencode` / `agents` | `install_for.sh --host <name> --project …` (or `--global`) | `install.sh --target agents`; or `npx skills add blackviperxiii-ui/vstack` with every skill selected |
| `antigravity` | `install_for.sh --host antigravity --project …` (or `--global`) | `install.sh --target antigravity` |
| `grok` | `install_for.sh --host grok --project …` or `--global` | `install.sh --target grok` |

Release one-liner (user-home targets only):

```bash
curl -fsSL https://raw.githubusercontent.com/blackviperxiii-ui/vstack/main/install.sh | bash -s -- --target <cursor|claude|agents|grok|antigravity>
```

For a project folder with no clone, the same installer takes any path: `--target dir --dir /home/user/my-app/.agents/skills`.

Install the whole pack. `viper-mode` opens its sibling skills by relative path (`../<name>/SKILL.md`), so a single-skill install (one `--skill <name>` with the `skills` CLI, for example) leaves it routing to files that are not there.

Do not `cp -R` skills by hand into invented paths. Do not write Claude/agents/grok dirs when host is Cursor unless the user asked for a multi-install. Do not write `~/.cursor/**` unless host is `cursor`.

## 3. Always-on pointer (project)

When working in a **consumer** project, ensure a short vstack pointer in `AGENTS.md` (and optional one-liner in `CLAUDE.md`). Skip inventing full playbook pastes. Add this block if the file has no vstack section, and create `AGENTS.md` if the project has none:

```markdown
## vstack

Always load and follow the vstack skills (start with `viper-mode`). Never use pstack.
If skills live under `.agents/skills/` (or `.claude/skills/` / `.grok/skills/`), read `viper-mode/SKILL.md` first.
RPE: Research, Plan, then Execute; no edits before a written plan.
```

Optional one-liner for `CLAUDE.md`: `Strictly follow ./AGENTS.md (vstack; never pstack).`

A plugin install (Cursor, Claude Code) loads the skills without the pointer. Add it anyway where the project is shared, so agents on other hosts load vstack too.

**Antigravity:** the CONSUMING `AGENTS.md` snippet is the required always-on pointer. Optionally add a one-line in project `GEMINI.md`, or a modular rule under `.agents/rules/` (YAML frontmatter with `trigger: always_on`) that repeats “load vstack / viper-mode; never pstack”. Do **not** write `~/.cursor/rules/vstack-models.mdc` or any `~/.cursor/**` path.

## 4. Cursor-only model rule

**Gate:** re-check host is `cursor` immediately before creating or editing any file under `~/.cursor/` or `.cursor/rules/`. If host is `antigravity`, `claude`, `agents`, `grok`, or anything else, **skip this section entirely**.

**Only if host is `cursor`.** If missing, write `~/.cursor/rules/vstack-models.mdc` (or project `.cursor/rules/`):

```
---
description: Viper Stack models — Auto / Composer Standard
alwaysApply: true
---
# budget: medium (high)
feature, refactoring, bug-fix, perf-issue, hillclimb: auto
judgment and prose: auto
hardest tasks: auto
how, why, arena, swarm, architect, interrogate: auto
```

Tell the user: parent Auto or Composer 2.5 with Fast OFF, then a fresh session.

On Claude and other hosts: skip this file. Model defaults are host-native; skills + AGENTS/CLAUDE pointer are enough.

## 5. Verify

1. Run the check that ships with this skill. It changes nothing, and it exits 0 only when the install is complete:

   ```bash
   bash <this skill>/scripts/check_install.sh --project /home/user/my-app
   ```

   It confirms `viper-mode/SKILL.md`, `worker.md`, the playbooks and the sibling skills are readable on the install path for this host (plugin skills, `~/.claude/skills/viper-mode`, `.agents/skills/viper-mode`, `.grok/skills/viper-mode`, etc.), reports links whose target is gone, and with `--project` requires the pointer from section 3. Drop `--project` for a user-home install with no project yet. Fix each `FAIL` line and rerun before telling the user setup is done.
2. Ask the user to reload / start a new session if the host requires it.
3. Start nontrivial work with `/viper-mode` (or load `viper-mode/SKILL.md`).
4. Optional once: offer `/create-verification-skill` or `/create-formal-verification-skill` if the project has no verify harness / formal verify skill.

### Cursor: skills missing but VERSION looks right

1. Compare local `VERSION` to the skill dirs actually present under the active install / plugin tree.
2. List Cursor plugin cache hashes (e.g. under `~/.cursor/plugins/cache/…/vstack*`); if two trees disagree, delete only the stale hash.
3. Reinstall (`install.sh --version` or marketplace refresh), then **Reload Window**.
4. Do not blame slash-menu truncation until dual-cache is proven.
5. Cloud Agents cannot prove the user's home FS — route a machine-capable worker or give the user the commands above.

### Cursor Projects / Cloud Agents

Personal local plugin and Sync Skills do not reach Projects. Point admins at `docs/CONSUMING.md` → **Cloud Agents and Projects**: Import from Repo (not MCP), Required, Auto Refresh + GitHub App, Refresh after release, **new** agent.

**Dual-ship first:** repo must ship root `plugin.json` (Agent Plugins) **and** `.cursor-plugin/plugin.json`. If Import from Repo works but the Cursor-hosted/marketplace plugin does not, verify dual-ship before calling it docs/dashboard-only.

**Don't close** an Import-vs-Cursor-supplied gap until both channels list skills in a **new** Project agent. Packaging gap → dual-ship root + `.cursor-plugin/`.

## When it fails

| Symptom | Cause and fix |
|---------|---------------|
| `check_install.sh` reports missing sibling skills | Only some skills were installed. Reinstall the whole pack with the section 2 command for this host. |
| A skill is a link to a folder that no longer exists | The clone that `install_for.sh` linked to was moved or deleted. Rerun it from the clone's new path, or pass `--mode copy`. |
| Skills are on disk but the agent never loads them | The project has no pointer (section 3), or the session started before the install. Add the pointer and start a new session. |
| `/viper-mode` is not in the command menu | The host lists skills under another name or prefix (Claude Code plugin: `/vstack:viper-mode`). With no menu at all, tell the agent to read `viper-mode/SKILL.md` on the install path. |
| `install.sh` says `could not find the latest release` or fails the download | The machine cannot reach GitHub releases. Clone the repo on a machine that can, copy it over, and run `scripts/install_for.sh --mode copy`. |

## Hard rules

- Host isolation: one host's paths per run unless the user explicitly requests multi-install.
- **Antigravity / Claude / agents / grok:** never create `vstack-models.mdc`, `~/.cursor/rules/`, or `~/.cursor/plugins/` — those are Cursor-only.
- Aider / Continue: CONSUMING only (`--read AGENTS.md` / rules pointer); no fake skill install.
- Keep rigor; protect token allowance (Cursor model rule uses `auto`).
