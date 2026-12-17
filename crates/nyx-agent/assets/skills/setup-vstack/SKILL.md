---
name: setup-vstack
description: Install and configure Viper Stack for the current coding agent (Cursor, Claude Code, Codex, Antigravity, Muse, Windsurf, OpenCode, Grok Build).
---

# Setup Vstack

Install skills and always-on config for **this** host. Never write another host's paths.

**Read `GUIDE.md` in this folder** for detect → install → pointer → verify. It is complete on its own. The longer host matrix is `docs/CONSUMING.md`, which a skills-only install does not ship; `GUIDE.md` gives its URL.

Short form:

1. Detect host (explicit user target wins). **Do not default to Cursor** because this repo ships a Cursor plugin or `.cursor-plugin/`.
2. Install the whole pack, never single skills: prefer marketplace/plugin; else `install.sh` / `install_for.sh` for that host (`--host antigravity` in Antigravity, not `cursor`).
3. In a project: ensure consumer `AGENTS.md` / `CLAUDE.md` pointer (snippet in `GUIDE.md` section 3). Antigravity: optional `GEMINI.md` one-liner or `.agents/rules/` modular rule — not Cursor paths.
4. **Cursor-only:** write `~/.cursor/rules/vstack-models.mdc` if missing (model budget). **Stop** before step 4 unless host is `cursor`. Never write `~/.cursor/**` on Antigravity or any other host.
5. Verify with `bash <this skill>/scripts/check_install.sh` (add `--project <path>` in a project) and fix every `FAIL` line; reload / new session; start with `/viper-mode`.
