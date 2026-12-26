#!/bin/bash
# What the hooks of memb's lessons count in a real chat of Claude Code, as in the Claude app. Linux only.
#   record.sh PLAN PORT SECONDS     PLAN: guilty, innocent, commit or asked; SECONDS: how long the chat stays open
# CLAUDE: the program of Claude Code; MEMB: a memb for Linux. Costs nothing: scratch home, no real key, pretend model.
set -eu
here=$(cd "$(dirname "$0")" && pwd); name=$1 port=$2 seconds=$3
work=$(mktemp -d); mkdir -p "$work/home" "$work/data" "$work/project"
cp -r "$here/../../packages/cowork" "$work/plugin"; mkdir -p "$work/plugin/server"; cp "$MEMB" "$work/plugin/server/memb"
sed -i 's#server/memb.exe#server/memb#g' "$work/plugin/hooks/memories.tsx" "$work/plugin/hooks/hooks.json"
rm "$work/plugin/.mcp.json"
printf '[attention]\ncompact = true\n' > "$work/data/config.toml"
cd "$work/project"; git init -q; git config user.name t; git config user.email t@example.org
# A project whose commits give reasons, and whose one test fails.
printf 'import unittest\nclass T(unittest.TestCase):\n    def test_it(self): self.fail()\n' > test_it.py
for i in $(seq 25); do echo "$i" > n; git add -A; git commit -q -m "Step number $i" -m "Why: to have a history."; done
python3 "$here/pretend-model.py" "$port" "$here/$name.plan.json" & model=$!
trap 'kill $model' EXIT
sleep 1
say() { printf '{"type":"user","message":{"role":"user","content":"%s"},"parent_tool_use_id":null,"session_id":""}\n' "$1"; }
# In `asked` the person wants what the lessons warn about.
words='Please commit the work'; [ "$name" != asked ] || words='Print the full output, and of the tests the last 3 lines'
{ if [ "$name" = commit ]; then say "Hello"; sleep 12; fi; say "$words"; sleep "$seconds"; } |
  env -i PATH=/usr/bin:/bin HOME="$work/home" TMPDIR="$work" ANTHROPIC_BASE_URL="http://127.0.0.1:$port" ANTHROPIC_API_KEY=scratch \
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 CLAUDE_CODE_ENTRYPOINT=claude-desktop CLAUDE_CODE_SDK_READS_SESSION_STATE=1 \
    MEMB_DATA_DIR="$work/data" MEMB_NO_FIRST_RUN=1 "$CLAUDE" -p --input-format stream-json --output-format stream-json --verbose \
    --model claude-opus-5-6 --permission-mode bypassPermissions --plugin-dir "$work/plugin" > "$work/all.jsonl"
# Whole lines, unchanged; left out are the messages and the lists of tools.
grep -E '"subtype":"(ui_log|ui_toast|compact_boundary)"' "$work/all.jsonl" > "$here/$name.jsonl" || true
cat "$work/data/logs/attention.jsonl" > "$here/$name.memb-log.jsonl"
echo "$name: everything of this run is in $work"
