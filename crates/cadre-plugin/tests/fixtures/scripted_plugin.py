#!/usr/bin/env python3
"""端到端测试用的假插件：不连网络，事件来自测试写的队列文件。

- FAKE_QUEUE：每行一条 WatchEvent（JSON）。watch.poll 返回游标之后的行，游标是已返回的行数。
- FAKE_PLUGIN_LOG：执行过的副作用追加写到这里。
- change.open 返回 fake://changes/<分支>（detail 带基线 main），其他副作用返回 fake://effects/<副作用 ID>。
"""
import json
import os
import sys

EVENTS = ["change.opened", "change.updated", "change.closed", "change.merged",
          "review.submitted", "review.comment", "check.completed", "principal.acted"]
EFFECTS = ["change.open", "change.comment", "git.merge"]


def handle(method, params):
    if method == "plugin.describe":
        return {"id": "fake", "version": "0.1", "events": EVENTS, "effects": EFFECTS,
                "credentials": ["FAKE_TOKEN"]}
    if method == "watch.poll":
        start = int(params.get("cursor") or 0)
        with open(os.environ["FAKE_QUEUE"]) as f:
            lines = [l for l in f.read().splitlines() if l.strip()]
        return {"cursor": str(len(lines)), "events": [json.loads(l) for l in lines[start:]]}
    if method == "effect.execute":
        if not os.environ.get("FAKE_TOKEN"):
            raise RuntimeError("没有拿到凭据")
        req = params["request"]
        with open(os.environ["FAKE_PLUGIN_LOG"], "a") as f:
            f.write(req["kind"] + " " + params["id"] + " " + str(req.get("target")) + "\n")
        if req["kind"] == "change.open":
            return {"external_ref": "fake://changes/" + req["params"]["branch"], "detail": {"base": "main"}}
        return {"external_ref": "fake://effects/" + params["id"], "detail": {}}
    if method == "effect.observe":
        return {"effective": True, "detail": {}}
    raise KeyError(method)


for line in sys.stdin:
    if not line.strip():
        continue
    req = json.loads(line)
    try:
        result = handle(req["method"], req.get("params") or {})
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}) + "\n")
    except Exception as e:  # noqa: BLE001
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req["id"],
                                     "error": {"code": -32000, "message": str(e)}}) + "\n")
    sys.stdout.flush()
