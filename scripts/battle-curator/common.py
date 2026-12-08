#!/usr/bin/env python3
"""Shared harness pieces for the curator battle test: a scratch memb profile, the CLI, hooks, a small MCP client.

Isolation rules (evidence/battle-curator-staged-plan.md section 2): a scratch MEMB_DATA_DIR under a temp folder, every
other MEMB_* variable cleared, a throwaway scheduled-task name, the daemon never started, the real profile never touched.
"""
import json
import os
import subprocess
import sys
import time
from pathlib import Path

TASK = "MemberBerriesDaemon-test-battle-curator"
assert TASK != "MemberBerriesDaemon"
BASE = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}


CODEX = ("codex exec -m gpt-6-luna -c model_reasoning_effort=" + os.environ.get("CODEX_EFFORT", "medium") + " -s read-only --skip-git-repo-check --ephemeral "
         "--ignore-user-config --ignore-rules -c project_doc_max_bytes=0 --disable apps --disable plugins --disable hooks "
         "--disable goals --disable multi_agent --disable in_app_browser --disable browser_use --disable computer_use "
         "--disable tool_suggest --disable skill_search --disable skill_mcp_dependency_install --disable view_image "
         "--disable sleep_tool --disable remote_plugin --disable plugin_sharing --disable memories")



GEMMA_DEFAULT = os.path.expandvars(r"%LOCALAPPDATA%\memberBerries\models\embeddinggemma-2")


class Profile:
    def __init__(self, exe, root, embed=False, gemma=None):
        # embed=True without a model dir gave a profile with no embedding backend (no chunk links, no packets).
        if embed and gemma is None:
            gemma = GEMMA_DEFAULT
        self.exe = str(Path(exe).resolve())
        self.root = Path(root).resolve()
        low = str(self.root).lower()
        assert ".memberberries" not in low, "scratch must not be inside a live profile"
        self.root.mkdir(parents=True, exist_ok=True)
        self.data = self.root / "data"
        self.work = self.root / "work"
        self.data.mkdir(exist_ok=True)
        self.work.mkdir(exist_ok=True)
        self.embed, self.gemma = embed, gemma
        self.calls = []  # (what, seconds)

    def env(self, extra=None):
        e = dict(BASE)
        e.update({"MEMB_DATA_DIR": str(self.data), "MEMB_NO_FIRST_RUN": "1", "MEMB_NO_TASK_SETUP": "1",
                  "MEMB_NO_TASK_START": "1", "MEMB_DAEMON_TASK_NAME": TASK, "MEMB_SCROLL_CAPTURE": "1"})
        if self.embed and self.gemma:
            e.update({"MEMB_GEMMA_MODEL_DIR": str(self.gemma), "MEMB_EMBED_MRL_DIM": "256"})
        elif self.embed:
            pass  # the installed local model, if any, is found by memb itself
        else:
            e["MEMB_EMBED_DISABLE"] = "1"
        e.update(extra or {})
        return e

    def cli(self, *a, stdin="", extra=None, timeout=600):
        t = time.time()
        p = subprocess.run([self.exe, *a], input=stdin.encode("utf-8"), capture_output=True, env=self.env(extra),
                           cwd=str(self.work), timeout=timeout)
        dt = time.time() - t
        self.calls.append((" ".join(a[:2]), round(dt, 2)))
        return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace"), dt

    def config(self, key, value):
        rc, o, e, _ = self.cli("config", "set", key, value)
        assert rc == 0, (key, value, o, e)

    def hook(self, event, payload, cli_name="cc"):
        p = subprocess.run([self.exe, "hook", event, "--cli", cli_name], input=json.dumps(payload).encode("utf-8"),
                           capture_output=True, env=self.env(), cwd=str(self.work))
        return p.returncode

    def session(self, sid, turns):
        """turns: list of (user_text, assistant_text). Sent through the same hooks the host plugins use."""
        bad = 0
        for i, (u, a) in enumerate(turns):
            bad += self.hook("prompt-submit", {"session_id": sid, "cwd": str(self.work), "hook_event_name": "UserPromptSubmit",
                                                "turn_id": f"t{i}", "prompt": u}) != 0
            bad += self.hook("assistant-stop", {"session_id": sid, "cwd": str(self.work), "hook_event_name": "Stop",
                                                 "stop_hook_active": False, "last_assistant_message": a}) != 0
        return bad

    def mcp(self, extra=None):
        return Mcp(self, extra)


class Mcp:
    """Synchronous MCP client over one `memb mcp` process."""

    def __init__(self, prof, extra=None):
        self.p = subprocess.Popen([prof.exe, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                  env=prof.env(extra), cwd=str(prof.work))
        self.n = 0
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "bc", "version": "1"}})
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _send(self, obj):
        self.p.stdin.write((json.dumps(obj) + "\n").encode("utf-8"))
        self.p.stdin.flush()

    def rpc(self, method, params):
        self.n += 1
        self._send({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("memb mcp closed")
            msg = json.loads(line)
            if msg.get("id") == self.n:
                return msg

    def tool(self, name, args):
        msg = self.rpc("tools/call", {"name": name, "arguments": args})
        if "error" in msg:
            return True, str(msg["error"]), None
        res = msg["result"]
        text = "".join(c.get("text", "") for c in res.get("content", []))
        try:
            js = json.loads(text)
        except Exception:
            js = None
        return bool(res.get("isError")), text, js

    def remember(self, form, title, desc="d", props=None, edges=None):
        a = {"form": form, "title": title, "desc": desc, "confirmed": True}
        if props:
            a["properties"] = props
        if edges:
            a["edges"] = edges
        err, text, js = self.tool("remember", a)
        if err or not js:
            raise RuntimeError(f"remember {form} {title!r}: {text[:300]}")
        return js["node"]["id"]

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=30)
        except Exception:
            self.p.kill()


def read_jsonl(path):
    out = []
    p = Path(path)
    if p.exists():
        for line in p.read_text(encoding="utf-8", errors="replace").splitlines():
            line = line.strip()
            if line:
                try:
                    out.append(json.loads(line))
                except Exception:
                    pass
    return out
