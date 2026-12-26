#!/bin/bash
# Records what Claude Code does when memb compacts a chat that runs as in the Claude app. Linux only.
#   record.sh NAME PORT SECONDS [blocked]     SECONDS: how long the pretend model takes for its summary
# CLAUDE: the program of Claude Code; MEMB: a memb for Linux. Costs nothing: scratch home, no real key, pretend model.
set -eu
here=$(cd "$(dirname "$0")" && pwd); name=$1 port=$2 seconds=$3
work=$(mktemp -d); mkdir -p "$work/home" "$work/data" "$work/project"
cp -r "$here/../../packages/cowork" "$work/plugin"; mkdir -p "$work/plugin/server"; cp "$MEMB" "$work/plugin/server/memb"
# As scripts/package.py does for Linux; then two lines that write down when the command was asked and answered.
python3 - "$work/plugin/hooks" "${4-}" <<'P'
import json, pathlib, sys
hooks = pathlib.Path(sys.argv[1])
module = hooks / "memories.tsx"
text = module.read_text().replace("server/memb.exe", "server/memb")
for old, new in [
    ("const { text } = await $.command.run({ command: 'compact' })\n",
     "$.ui.log('RECORD command.run asked')\n      const { text } = await $.command.run({ command: 'compact' })\n      $.ui.log('RECORD command.run answered: ' + String(text))\n"),
    ("      const tookPlace = !('skip' in result)\n",
     "      const tookPlace = !('skip' in result)\n      $.ui.log('RECORD session.compact ended, trigger ' + e.trigger + ', took place: ' + String(tookPlace))\n"),
]:
    assert text.count(old) == 1, old
    text = text.replace(old, new)
module.write_text(text)
server = {"command": str(hooks.parent / "server/memb"), "args": ["hook", "session-start", "--cli", "cc"]}
config = {"modules": ["./memories.tsx"], "hooks": {"SessionStart": [{"hooks": [{"type": "command", **server}]}]}}
if sys.argv[2]:
    config["hooks"]["PreCompact"] = [{"hooks": [{"type": "command", "command": "echo not now >&2; exit 2"}]}]
(hooks / "hooks.json").write_text(json.dumps(config))
P
rm "$work/plugin/.mcp.json"
printf '[attention]\ncompact = true\nstrikes = 3\n' > "$work/data/config.toml"
python3 "$here/pretend-model.py" "$port" "$seconds" & model=$!
trap 'kill $model' EXIT
sleep 1; cd "$work/project"
{ echo '{"type":"user","message":{"role":"user","content":"Go"},"parent_tool_use_id":null,"session_id":""}'; sleep $((seconds * 2 + 10)); } |
  env -i PATH=/usr/bin:/bin HOME="$work/home" TMPDIR="$work" ANTHROPIC_BASE_URL="http://127.0.0.1:$port" ANTHROPIC_API_KEY=scratch \
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 CLAUDE_CODE_ENTRYPOINT=claude-desktop CLAUDE_CODE_SDK_READS_SESSION_STATE=1 \
    MEMB_DATA_DIR="$work/data" MEMB_NO_FIRST_RUN=1 "$CLAUDE" -p --input-format stream-json --output-format stream-json --verbose \
    --model claude-opus-5-6 --permission-mode bypassPermissions --plugin-dir "$work/plugin" > "$work/all.jsonl"
# Whole lines, unchanged; left out are the messages and the lists of tools.
grep -E '"subtype":"(ui_log|ui_toast|status|compact_boundary|session_state_changed)"' "$work/all.jsonl" > "$here/$name.jsonl"
cat "$work/data/logs/attention.jsonl" > "$here/$name.memb-log.jsonl"
echo "$name: everything of this run is in $work"
