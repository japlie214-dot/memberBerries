"""Stands in for the model on 127.0.0.1, so that a recording costs nothing. PORT SECONDS: how long its summary takes.

Reports a chat of 120,000 tokens. Runs eight commands: five short ones, then three that
put more than 16,000 characters into the chat and hide whether a test failed."""
import http.server
import json
import sys
import time

asked = 0


class Model(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, body, kind="application/json"):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.answer(b"{}")

    do_HEAD = do_GET

    def do_POST(self):
        global asked
        ask = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"{}")
        if "count_tokens" in self.path:
            return self.answer(b'{"input_tokens":120000}')
        if "/messages" not in self.path:
            return self.answer(b"{}")
        turn = 0
        if any(t.get("name") == "Bash" for t in ask.get("tools") or []):
            asked += 1
            turn = asked
        if 1 <= turn <= 8:
            block = {"type": "tool_use", "id": f"toolu_{turn:020d}", "name": "Bash", "input": {}}
            command = {"command": "true", "description": "Do nothing"}
            if turn > 5:
                command = {"command": "seq -w 4000; python3 -m unittest 2>&1 | tail -1", "description": "Break two lessons"}
            delta, stop = {"type": "input_json_delta", "partial_json": json.dumps(command)}, "tool_use"
        else:
            if turn > 9:
                time.sleep(float(sys.argv[2]))
            block, delta, stop = {"type": "text", "text": ""}, {"type": "text_delta", "text": "Done."}, "end_turn"
        usage = {"input_tokens": 120000, "output_tokens": 1, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}
        message = {"id": f"msg_{turn}", "type": "message", "role": "assistant", "model": ask["model"], "content": [],
                   "stop_reason": None, "stop_sequence": None, "usage": usage}
        if not ask.get("stream"):
            return self.answer(json.dumps({**message, "content": [{"type": "text", "text": "Done."}], "stop_reason": "end_turn"}).encode())
        events = [{"type": "message_start", "message": message}, {"type": "content_block_start", "index": 0, "content_block": block},
                  {"type": "content_block_delta", "index": 0, "delta": delta}, {"type": "content_block_stop", "index": 0},
                  {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 20}},
                  {"type": "message_stop"}]
        self.answer("".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events).encode(), "text/event-stream")


http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Model).serve_forever()
