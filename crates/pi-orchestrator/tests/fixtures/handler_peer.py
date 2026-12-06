import json
import sys

for line in sys.stdin:
    command = json.loads(line)
    kind = command["type"]
    if kind == "extension_ui_response":
        print(json.dumps({"type": "ui_answer_received", "id": command["id"],
                          "confirmed": command["confirmed"]}))
        continue
    if kind == "abort":
        print(json.dumps({"type": "turn_end", "id": command["id"]}))
        print(json.dumps({"type": "extension_ui_request", "id": "ui",
                          "method": "confirm", "title": "Test"}))
    print(json.dumps({"type": "response", "id": command["id"], "command": kind,
                      "success": True, "data": {"sessionId": "session",
                      "sessionFile": "/tmp/fake.jsonl"}}))
