#!/usr/bin/env python3
"""Integration test NFPRouter: mock upstream + agents API + inject penerima."""
import json, os, subprocess, sys, tempfile, threading, time, urllib.request, urllib.error
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target/release/NFPRouter")
LOCAL_KEY = "sk-nfpr-testkey"
TOKEN = "test-mgmt-token"
CAPTURED = []

def make_handler(mode):
    class H(BaseHTTPRequestHandler):
        def log_message(self, *a): pass
        def do_GET(self):
            body = json.dumps({"object": "list", "data": [{"id": "mock-model"}]}).encode()
            self.send_response(200); self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body))); self.end_headers()
            self.wfile.write(body)
        def do_POST(self):
            n = int(self.headers.get("Content-Length", 0))
            req = json.loads(self.rfile.read(n) or b"{}")
            CAPTURED.append({"mode": mode, "path": self.path, "body": req})
            if mode == "fail429":
                body = json.dumps({"error": {"message": "rate limited"}}).encode()
                self.send_response(429); self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body))); self.end_headers()
                self.wfile.write(body); return
            if self.path.endswith("/messages"):
                if req.get("stream"):
                    self.send_response(200); self.send_header("Content-Type", "text/event-stream"); self.end_headers()
                    events = [
                        ("message_start", {"type": "message_start", "message": {
                            "id": "msg_mock", "type": "message", "role": "assistant",
                            "model": req.get("model"), "content": [], "stop_reason": None,
                            "usage": {"input_tokens": 3, "output_tokens": 0}}}),
                        ("content_block_start", {"type": "content_block_start", "index": 0,
                            "content_block": {"type": "tool_use", "id": "toolu_1", "name": "get_weather", "input": {}}}),
                        ("content_block_delta", {"type": "content_block_delta", "index": 0,
                            "delta": {"type": "input_json_delta", "partial_json": "{\"city\":\"Palu\"}"}}),
                        ("content_block_stop", {"type": "content_block_stop", "index": 0}),
                        ("message_delta", {"type": "message_delta",
                            "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 2}}),
                        ("message_stop", {"type": "message_stop"}),
                    ]
                    for name, data in events:
                        self.wfile.write(f"event: {name}\ndata: {json.dumps(data)}\n\n".encode())
                    self.wfile.flush(); return
                body = json.dumps({"id": "msg_mock", "type": "message", "role": "assistant",
                    "model": req.get("model"),
                    "content": [{"type": "text", "text": "Halo anthropic"}],
                    "stop_reason": "end_turn",
                    "usage": {"input_tokens": 3, "output_tokens": 2}}).encode()
            elif req.get("stream"):
                self.send_response(200); self.send_header("Content-Type", "text/event-stream"); self.end_headers()
                for txt in ["Halo", " dari", " mock"]:
                    chunk = {"id": "c1", "object": "chat.completion.chunk", "model": req.get("model"),
                             "choices": [{"index": 0, "delta": {"content": txt}, "finish_reason": None}]}
                    self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode()); self.wfile.flush()
                self.wfile.write(b"data: [DONE]\n\n"); self.wfile.flush(); return
            else:
                body = json.dumps({"id": "c1", "object": "chat.completion", "model": req.get("model"),
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "Halo dari mock"},
                                 "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 3, "completion_tokens": 3, "total_tokens": 6}}).encode()
            self.send_response(200); self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body))); self.end_headers()
            self.wfile.write(body)
    return H

def call(method, path, body=None, key=None, token=None, headers=None):
    h = {"Content-Type": "application/json"}
    if key: h["Authorization"] = "Bearer " + key
    if token: h["X-Lite-Token"] = token
    if headers: h.update(headers)
    req = urllib.request.Request("http://127.0.0.1:20128" + path, method=method,
        data=json.dumps(body).encode() if body is not None else None, headers=h)
    try:
        with urllib.request.urlopen(req, timeout=15) as r:
            return r.status, r.read().decode(), dict(r.headers)
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(), dict(e.headers)

def main():
    for port, mode in [(18081, "fail429"), (18082, "ok"), (18083, "ok")]:
        srv = ThreadingHTTPServer(("127.0.0.1", port), make_handler(mode))
        threading.Thread(target=srv.serve_forever, daemon=True).start()
    tmp = tempfile.mkdtemp(prefix="nfpr-it-")
    home = os.path.join(tmp, "home"); os.makedirs(home)
    cfgdir = os.path.join(tmp, "appdata"); os.makedirs(cfgdir)
    cfg = {"local_key": LOCAL_KEY, "providers": [
        {"id": "p1", "name": "Mock429", "base_url": "http://127.0.0.1:18081/v1",
         "api_key": "key-satu", "model": "model-satu", "enabled": True},
        {"id": "p2", "name": "MockOK", "base_url": "http://127.0.0.1:18082/v1",
         "api_key": "key-dua", "model": "model-dua", "enabled": True},
        {"id": "p3", "name": "MockAnthropic", "base_url": "http://127.0.0.1:18083/v1",
         "api_key": "key-tiga", "model": "model-tiga", "enabled": True, "api_type": "anthropic"}]}
    cfgpath = os.path.join(cfgdir, "config.json")
    open(cfgpath, "w").write(json.dumps(cfg))
    # konfigurasi agent contoh
    os.makedirs(os.path.join(home, ".claude"))
    claude_cfg = os.path.join(home, ".claude", "settings.json")
    original_claude = '{\n  "theme": "dark",\n  "env": {"FOO": "bar"}\n}\n'
    open(claude_cfg, "w").write(original_claude)
    env = dict(os.environ, NFPR_TOKEN=TOKEN, HOME=home)
    env.pop("USERPROFILE", None)
    proc = subprocess.Popen([BIN, cfgpath], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    results = []
    def check(name, cond, extra=""):
        results.append(bool(cond)); print(("PASS " if cond else "FAIL ") + name, extra[:200])
    try:
        for _ in range(50):
            try:
                st, _, _ = call("GET", "/health")
                if st == 200: break
            except Exception: pass
            time.sleep(0.2)
        st, body, _ = call("GET", "/health"); hj = json.loads(body)
        check("health NFPRouter v1.0.0", st == 200 and hj["version"] == "1.0.0" and hj["service"] == "nfprouter", body)
        st, body, _ = call("GET", "/")
        check("dashboard About ADHYNFP + Inject Agent + Light/Night, tanpa nama lama",
              st == 200 and "NFPRouter" in body and "ADHYNFP" in body and "page-about" in body
              and "page-agents" in body and "Inject ke Agent" in body and "Layanan aktif" in body
              and "Light" in body and "Night" in body and "9Router" not in body and "Rust" not in body
              and "http://" not in body.replace("http://127.0.0.1", "").replace("https://opencode.ai", "")
                  .replace("https://api.deepseek.com", "").replace("https://openrouter.ai", "")
                  .replace("https://api.groq.com", "").replace("https://ai-gateway.kilo.ai", "")
                  .replace("https://api.z.ai", "").replace("https://api.cloudflare.com", "")
                  .replace("https://generativelanguage.googleapis.com", "")
                  .replace("https://api.anthropic.com", ""))
        st, body, _ = call("GET", "/api/about", token=TOKEN); aj = json.loads(body)
        check("api about ADHYNFP", aj["name"] == "NFPRouter" and aj["author"] == "ADHYNFP" and aj["version"] == "1.0.0", body)
        st, body, _ = call("GET", "/v1/models", key=LOCAL_KEY)
        check("models auto", st == 200 and '"auto"' in body, body)
        st, body, _ = call("POST", "/v1/chat/completions",
                           {"model": "auto", "messages": [{"role": "user", "content": "halo"}]}, key=LOCAL_KEY)
        check("chat fallback 429 -> ok", st == 200 and "Halo dari mock" in body, body)
        st, body, _ = call("POST", "/v1/chat/completions",
                           {"model": "model-dua", "stream": True,
                            "messages": [{"role": "user", "content": "halo"}]}, key=LOCAL_KEY)
        check("chat stream SSE", st == 200 and "[DONE]" in body, body)
        st, body, _ = call("POST", "/v1/messages",
                           {"model": "model-tiga", "max_tokens": 64, "stream": True,
                            "messages": [{"role": "user", "content": "cuaca?"}],
                            "tools": [{"name": "get_weather", "description": "cuaca",
                                       "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}}}]},
                           headers={"x-api-key": LOCAL_KEY, "anthropic-version": "2023-06-01"})
        check("messages stream tool_use", st == 200 and "tool_use" in body, body)
        st, body, _ = call("POST", "/v1/responses",
                           {"model": "model-dua", "stream": True, "instructions": "Singkat.",
                            "input": [{"type": "message", "role": "user",
                                       "content": [{"type": "input_text", "text": "halo"}]}]},
                           key=LOCAL_KEY)
        check("responses stream Codex", st == 200 and "response.created" in body
              and "response.completed" in body and "Halo dari mock" in body, body)
        st, body, _ = call("POST", "/v1/messages/count_tokens",
                           {"model": "auto", "messages": [{"role": "user", "content": "halo dunia"}]},
                           headers={"x-api-key": LOCAL_KEY})
        check("count_tokens", st == 200 and "input_tokens" in body, body)
        st, body, _ = call("OPTIONS", "/v1/chat/completions",
                           headers={"Origin": "http://127.0.0.1", "Access-Control-Request-Method": "POST"})
        check("CORS preflight", st == 204, str(st))
        # token saver bypass header baru + alias lama
        for hdr in ["X-NFPRouter-Token-Saver", "X-9Router-Token-Saver"]:
            st, body, _ = call("POST", "/v1/chat/completions",
                               {"model": "model-dua", "messages": [{"role": "user", "content": "halo"}]},
                               key=LOCAL_KEY, headers={hdr: "off"})
            check(f"bypass {hdr}", st == 200, body)
        # agents API
        st, body, _ = call("GET", "/api/agents", token=TOKEN); agents = json.loads(body)["agents"]
        ids = [a["id"] for a in agents]
        check("agents list 8", ids == ["claude-code", "opencode", "hermes", "claude-desktop",
                                       "antigravity", "codex", "continue", "aider"], str(ids))
        st, body, _ = call("POST", "/api/agents/claude-code/preview", {}, token=TOKEN)
        check("preview ter-mask, file belum berubah",
              st == 200 and LOCAL_KEY not in body and "ANTHROPIC_BASE_URL" in body
              and open(claude_cfg).read() == original_claude, body)
        st, body, _ = call("POST", "/api/agents/claude-code/connect", {}, token=TOKEN)
        check("connect tanpa confirm ditolak", st == 400, body)
        st, body, _ = call("POST", "/api/agents/claude-code/connect", {"confirm": True}, token=TOKEN)
        merged = json.loads(open(claude_cfg).read())
        check("connect claude-code merge + backup",
              st == 200 and merged["theme"] == "dark" and merged["env"]["FOO"] == "bar"
              and merged["env"]["ANTHROPIC_BASE_URL"] == "http://127.0.0.1:20128"
              and merged["model"] == "auto"
              and os.path.isdir(os.path.join(cfgdir, "backups")), body)
        st, body, _ = call("GET", "/api/agents", token=TOKEN)
        cc = [a for a in json.loads(body)["agents"] if a["id"] == "claude-code"][0]
        check("status terhubung + backup", cc["connected"] and cc["has_backup"], body)
        st, body, _ = call("POST", "/api/agents/claude-code/disconnect", {"confirm": True}, token=TOKEN)
        check("disconnect restore persis", st == 200 and open(claude_cfg).read() == original_claude, body)
        # inject penerima
        inject_token = open(os.path.join(cfgdir, "inject-token.txt")).read().strip()
        st, body, _ = call("POST", "/api/inject/request",
                           {"name": "Groq Gratis", "base_url": "https://api.groq.com/openai/v1",
                            "model": "llama-x", "api_type": "openai", "needs_key": True},
                           headers={"X-Inject-Token": "salah"})
        check("inject token salah ditolak", st == 401, body)
        st, body, _ = call("POST", "/api/inject/request",
                           {"name": "Groq Gratis", "base_url": "https://api.groq.com/openai/v1",
                            "model": "llama-x", "api_type": "openai", "needs_key": True},
                           headers={"X-Inject-Token": inject_token})
        check("inject pending 202 tidak auto-simpan", st == 202, body)
        st, body, _ = call("GET", "/api/status", token=TOKEN)
        check("provider belum tersimpan sebelum konfirmasi",
              "Groq Gratis" not in [p["name"] for p in json.loads(body)["providers"]], body)
        st, body, _ = call("POST", "/api/inject/confirm", {"api_key": ""}, token=TOKEN)
        check("confirm tanpa key ditolak", st == 400, body)
        st, body, _ = call("POST", "/api/inject/confirm", {"api_key": "key-groq"}, token=TOKEN)
        check("confirm simpan provider", st == 200 and "Groq Gratis" in body, body)
        st, body, _ = call("GET", "/api/inject/status", headers={"X-Inject-Token": inject_token})
        check("inject status accepted", json.loads(body)["result"]["status"] == "accepted", body)
        st, body, _ = call("GET", "/api/autostart", token=TOKEN)
        check("autostart endpoint", st == 200 and "enabled" in body, body)
        st, body, _ = call("GET", "/api/logs", token=TOKEN)
        check("log tanpa API key", LOCAL_KEY not in body and "key-groq" not in body, body)
    finally:
        proc.terminate()
        try: proc.wait(timeout=5)
        except Exception: proc.kill()
    print(f"\n{sum(results)}/{len(results)} lulus")
    sys.exit(0 if all(results) else 1)

if __name__ == "__main__":
    main()
