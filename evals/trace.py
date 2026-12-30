#!/usr/bin/env python3
"""Print a trial's transcript in short form: trace.py results/<run>/<trial>.jsonl [characters per block]"""
import json, sys
width = int(sys.argv[2]) if len(sys.argv) > 2 else 500
for line in open(sys.argv[1]):
    event = json.loads(line)
    for b in (event.get("message") or {}).get("content") or [] if event["type"] in ("assistant", "user") else []:
        if not isinstance(b, dict): continue
        if b["type"] == "tool_use": print("\n>", b["name"], json.dumps(b["input"], ensure_ascii=False)[:width])
        elif b["type"] == "tool_result":
            c = b.get("content"); print("  <", (c if isinstance(c, str) else json.dumps(c))[:width].replace("\n", "\n    "))
        elif b["type"] == "text": print("\n#", b["text"][:width * 3])
