#!/usr/bin/env bash
# Check that a vstack install is complete and that a project points at it.
#
#   check_install.sh                      check the skills folder this script sits in
#   check_install.sh --dir PATH           check another skills folder
#   check_install.sh --project PATH       also require the vstack pointer in that project
#
# Exit 0 when every check passes, 1 when one fails. Changes nothing.
set -euo pipefail

dir="$(cd "$(dirname "$0")/../.." && pwd)"
project=""

while [ $# -gt 0 ]; do
	case "$1" in
		--dir|--project) [ $# -ge 2 ] || { echo "$1 needs a value" >&2; exit 1; } ;;
	esac
	case "$1" in
		--dir) dir="$2"; shift 2 ;;
		--project) project="$2"; shift 2 ;;
		-h|--help) sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
		*) echo "unknown option: $1" >&2; exit 1 ;;
	esac
done

fail=0
bad() { echo "FAIL: $1"; fail=1; }

[ -d "$dir" ] || { echo "FAIL: no skills folder at $dir"; exit 1; }

# viper-mode reaches its sibling skills by relative path, so a lone
# viper-mode folder is a broken install.
for need in viper-mode/SKILL.md viper-mode/worker.md viper-mode/playbooks/feature.md \
	setup-vstack/SKILL.md in-your-own-words/SKILL.md how/SKILL.md why/SKILL.md \
	architect/SKILL.md figure-it-out/SKILL.md follow-through/SKILL.md \
	principle-prove-it-works/SKILL.md principle-fix-root-causes/SKILL.md; do
	[ -r "$dir/$need" ] || bad "missing $need (install the whole pack, not single skills)"
done

count=0
for entry in "$dir"/*; do
	[ -e "$entry" ] || [ -L "$entry" ] || continue
	name="$(basename "$entry")"
	if [ -L "$entry" ] && [ ! -e "$entry" ]; then
		bad "$name is a link to a folder that no longer exists (reinstall, or use --mode copy)"
		continue
	fi
	[ -d "$entry" ] || continue
	if [ -r "$entry/SKILL.md" ]; then
		count=$((count + 1))
	fi
done
echo "Found $count skills in $dir"

if [ -n "$project" ]; then
	pointer=""
	for file in AGENTS.md CLAUDE.md GEMINI.md .agents/AGENTS.md; do
		if [ -r "$project/$file" ] && grep -qi "vstack" "$project/$file"; then
			pointer="$file"
			break
		fi
	done
	if [ -n "$pointer" ]; then
		echo "Pointer found in $project/$pointer"
	else
		bad "no vstack pointer in $project (add the snippet from setup-vstack/GUIDE.md section 3 to AGENTS.md)"
	fi
fi

if [ "$fail" -eq 0 ]; then
	echo "OK: vstack install looks complete. Start a task with /viper-mode."
fi
exit "$fail"
