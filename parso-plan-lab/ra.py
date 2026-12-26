#!/usr/bin/env python3
"""Drive rust-analyzer over LSP: ra.py ROOT FILE query...  where query is
comp:LINE:COL | def:LINE:COL | hover:LINE:COL (1-based). Prints results."""
import json, subprocess, sys, os, time, threading, queue
root, path = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
queries = sys.argv[3:]
p = subprocess.Popen(["rust-analyzer"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, cwd=root)
q = queue.Queue()
def reader():
    while True:
        h = {}
        while True:
            line = p.stdout.readline()
            if not line: return
            line = line.decode().strip()
            if not line: break
            k, v = line.split(": ", 1); h[k] = v
        body = p.stdout.read(int(h["Content-Length"]))
        q.put(json.loads(body))
threading.Thread(target=reader, daemon=True).start()
nid = [0]
def send(method, params, notify=False):
    msg = {"jsonrpc": "2.0", "method": method, "params": params}
    if not notify:
        nid[0] += 1; msg["id"] = nid[0]
    b = json.dumps(msg).encode()
    p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); p.stdin.flush()
    return nid[0]
def wait(i, timeout=600):
    end = time.time() + timeout
    while time.time() < end:
        try: m = q.get(timeout=1)
        except queue.Empty: continue
        if m.get("id") == i and "method" not in m: return m
        if "method" in m and "id" in m:  # server request: answer null
            b = json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": None}).encode()
            p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); p.stdin.flush()
        if m.get("method") == "experimental/serverStatus":
            status.append(m["params"])
    return None
status = []
uri = "file://" + path
i = send("initialize", {"processId": os.getpid(), "rootUri": "file://" + root, "capabilities": {
    "experimental": {"serverStatusNotification": True},
    "textDocument": {"completion": {"completionItem": {"snippetSupport": False}}, "hover": {"contentFormat": ["plaintext"]}}},
    "initializationOptions": {"procMacro": {"enable": True}, "cargo": {"buildScripts": {"enable": True}, "features": "all"}, "checkOnSave": False}})
wait(i); send("initialized", {}, True)
send("textDocument/didOpen", {"textDocument": {"uri": uri, "languageId": "rust", "version": 1, "text": open(path).read()}}, True)
# wait until quiescent
end = time.time() + 600
while time.time() < end:
    try: m = q.get(timeout=1)
    except queue.Empty: continue
    if "method" in m and "id" in m:
        b = json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": None}).encode()
        p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); p.stdin.flush()
    if m.get("method") == "experimental/serverStatus" and m["params"].get("quiescent") and m["params"].get("health") in ("ok", "warning"):
        if m["params"].get("message"): print("status:", m["params"]["message"][:300])
        break
for qu in queries:
    kind, line, col = qu.split(":"); pos = {"line": int(line) - 1, "character": int(col) - 1}
    td = {"textDocument": {"uri": uri}, "position": pos}
    if kind == "comp":
        r = wait(send("textDocument/completion", td))["result"]
        items = r["items"] if isinstance(r, dict) else (r or [])
        print(qu, "->", len(items), "items:", ", ".join(sorted(x["label"] for x in items))[:400])
    elif kind == "def":
        r = wait(send("textDocument/definition", td))["result"] or []
        for d in r:
            u = d.get("targetUri", d.get("uri")); rg = d.get("targetSelectionRange", d.get("range"))
            print(qu, "->", os.path.relpath(u[7:], root), "%d:%d" % (rg["start"]["line"] + 1, rg["start"]["character"] + 1))
        if not r: print(qu, "-> none")
    elif kind == "hover":
        r = wait(send("textDocument/hover", td))["result"]
        print(qu, "->", (r["contents"]["value"] if r else "none").replace("\n", " | ")[:300])
p.kill()
