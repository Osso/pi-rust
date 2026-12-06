#!/usr/bin/python3
"""Offline Claude stream-json peer. No account, sockets, SDK or network."""
import json
import os
import sys


def send(value):
    print(json.dumps(value, ensure_ascii=True, separators=(",", ":")), flush=True)


def read():
    line = sys.stdin.readline()
    if not line:
        raise RuntimeError("host closed input before the protocol completed")
    value = json.loads(line)
    log = os.environ.get("CLAUDE_BRIDGE_FIXTURE_LOG")
    if log:
        with open(log, "a", encoding="utf-8") as output:
            output.write(json.dumps(value, ensure_ascii=True) + "\n")
    return value


def control(request_id, message):
    send({"type": "control_request", "request_id": request_id,
          "request": {"subtype": "mcp_message", "server_name": "custom-tools", "message": message}})
    response = read()
    assert response["type"] == "control_response", response
    assert response["response"]["request_id"] == request_id, response
    return response["response"]["response"]["mcp_response"]


def event(value):
    send({"type": "stream_event", "event": value})


def answer(text, message_id):
    event({"type": "message_start", "message": {"id": message_id, "usage": {"input_tokens": 13, "cache_read_input_tokens": 40}}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
    event({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}})
    event({"type": "content_block_stop", "index": 0})
    event({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 6}})
    event({"type": "message_stop"})
    send({"type": "assistant", "message": {"id": message_id, "model": "claude-opus-5-5", "content": [{"type": "text", "text": text}], "stop_reason": "end_turn"}})
    send({"type": "result", "subtype": "success", "is_error": False, "result": text, "session_id": "11111111-1111-4111-8111-111111111111"})


args = sys.argv[1:]
if os.path.exists(".fixture-record-launch"):
    init = read()
    with open(".fixture-launch.json", "w", encoding="utf-8") as record:
        json.dump({"argv": args, "env": dict(os.environ), "cwd": os.getcwd(), "initialize": init}, record)
    send({"type": "control_response", "response": {"subtype": "success", "request_id": init["request_id"], "response": {}}})
    user = read()
    with open(".fixture-first-user.json", "w", encoding="utf-8") as record:
        json.dump(user, record, ensure_ascii=True)
    answer("launch recorded", "launch-msg")
    sys.exit(0)
if args[:1] == ["-p"]:
    assert args == ["-p", "Reply: ok", "--model", "haiku", "--max-turns", "1", "--tools", "", "--no-session-persistence", "--setting-sources", "project", "--strict-mcp-config"], args
    assert os.environ.get("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC") == "1"
    root = os.environ["CLAUDE_CONFIG_DIR"]
    with open(os.path.join(root, ".credentials.json"), "w", encoding="utf-8") as saved:
        json.dump({"claudeAiOauth": {"accessToken": "refreshed-for-usage", "expiresAt": 8640000000000}}, saved)
    sys.exit(1)  # Inference fails after persisting a successfully renewed grant.
if "--debug-file" in args:
    assert "--debug" not in args, args
    print("fixture debug\rline\r\nsecond line", file=sys.stderr, flush=True)
    with open(args[args.index("--debug-file") + 1], "w", encoding="utf-8") as debug:
        debug.write("fixture CLI debug log\n")
assert args[:5] == ["--output-format", "stream-json", "--verbose", "--input-format", "stream-json"], args
assert os.environ.get("ENABLE_CLAUDEAI_MCP_SERVERS") == "0"
assert os.environ.get("DISABLE_AUTO_COMPACT") == "1"
assert os.environ.get("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC") == "1"
with open(".fixture-pid", "w", encoding="ascii") as pid_file:
    pid_file.write(str(os.getpid()))
if os.path.exists(".fixture-stall-initialize"):
    import time
    time.sleep(300)
banner = os.path.exists(".fixture-stdout-banner")
if banner:
    print("\nStarting Claude", flush=True)
init = read()
assert init["type"] == "control_request"
assert init["request"]["subtype"] == "initialize"
send({"type": "control_response", "response": {"subtype": "success", "request_id": init["request_id"], "response": {}}})
if banner:
    sys.stdout.buffer.write(b" \t\r\nWrapper banner: \xff\r")
    sys.stdout.buffer.flush()
send({"type": "system", "subtype": "init", "session_id": "11111111-1111-4111-8111-111111111111"})
user = read()
with open(".fixture-first-user.json", "w", encoding="utf-8") as record:
    json.dump(user, record, ensure_ascii=True)
assert user["type"] == "user", user
content = user["message"]["content"]
text = content if isinstance(content, str) else "".join(item.get("text", "") for item in content)
if "--max-turns" in args:
    assert "--resume" not in args and not any(arg.startswith("--resume=") for arg in args), args
    assert args[args.index("--tools") + 1] == "", args
    assert "--setting-sources=" in args, args
    assert "--no-session-persistence" in args and "--strict-mcp-config" in args
    assert "--permission-mode" not in args
    assert json.loads(args[args.index("--settings") + 1]) == {"autoMemoryEnabled": False}
    assert init["request"]["skills"] == []
    assert "appendSystemPrompt" not in init["request"]
    assert "systemPrompt" in init["request"]
    if text.startswith("part one"):
        assert init["request"]["systemPrompt"] == ["summary system \ud800"]
    if os.path.exists(".fixture-summary-retry-after"):
        import time
        with open(".fixture-summary-retry-after", encoding="ascii") as delay:
            resets_at = time.time() + float(delay.read())
        with open(".fixture-summary-retry-after-reset", "w", encoding="ascii") as output:
            output.write(str(resets_at))
        send({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour", "resetsAt": resets_at}})
        send({"type": "result", "subtype": "success", "is_error": True, "result": "Rate limited"})
        sys.exit(1)
    elif "summary-quota" in text or text == "summary-skip-invalid-account":
        root = os.environ["CLAUDE_CONFIG_DIR"]
        profile = os.path.basename(root)
        if profile == "a":
            import time
            send({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour", "resetsAt": time.time() + 3600}})
            send({"type": "result", "subtype": "success", "is_error": True, "result": "Rate limited"})
            if os.path.exists(".fixture-summary-quota-throws"):
                sys.exit(1)
        else:
            expected = "c" if text == "summary-skip-invalid-account" else "b"
            assert profile == expected, root
            answer("Claude: " + text, "summary-msg")
    elif text == "output-after-result":
        send({"type": "result", "subtype": "success", "is_error": False, "result": ""})
    elif "summary-error" in text:
        send({"type": "result", "subtype": "success", "is_error": True, "result": "summary failed \udfff"})
    elif text == "summary-assistant-text":
        send({"type": "assistant", "message": {"content": [{"type": "text", "text": "First "}, {"type": "thinking", "thinking": "not summary text"}, {"type": "text", "text": "second"}]}})
        send({"type": "result", "subtype": "success", "is_error": False, "result": ""})
    elif "summary-empty" in text:
        send({"type": "result", "subtype": "success", "is_error": False, "result": ""})
    else:
        answer("Claude: " + text, "summary-msg")
elif os.path.exists(".fixture-account-quota-empty-retry"):
    root = os.environ["CLAUDE_CONFIG_DIR"]
    name = os.path.basename(root)
    if name == "a":
        import time
        send({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour", "resetsAt": time.time() + 3600}})
        send({"type": "result", "subtype": "success", "is_error": True, "result": "Rate limited"})
    else:
        assert name == "b", root
        expected = "[Your context was compacted. What precedes this is a summary plus the most recent messages, ending with the tool result you were waiting for. Continue the task from there.]"
        assert text == expected, text
        answer("account b", "empty-prompt-account-msg")
elif text in ["assert-lifecycle-rebuild", "assert-session-cleared"]:
    resume = next((arg.split("=", 1)[1] for arg in args if arg.startswith("--resume=")), None)
    assert resume, args
    if text == "assert-session-cleared":
        assert resume != "11111111-1111-4111-8111-111111111111", args
    project = "".join(c if c.isascii() and c.isalnum() else "-" for c in os.getcwd())
    root = os.environ.get("CLAUDE_CONFIG_DIR", os.path.expanduser("~/.claude"))
    with open(os.path.join(root, "projects", project, resume + ".jsonl"), encoding="utf-8") as saved:
        records = [json.loads(line) for line in saved if line.strip()]
    assert records[0]["message"]["content"] == "hello", records
    assert records[1]["message"]["content"][0]["text"] == "Claude: hello", records
    answer("rebuilt", "rebuild-msg")
elif text in ["account-quota", "account-quota-after-output", "account-quota-nonzero-exit"]:
    root = os.environ["CLAUDE_CONFIG_DIR"]
    name = os.path.basename(root)
    if name == "a":
        if text == "account-quota-after-output":
            event({"type": "message_start", "message": {"id": "quota-partial"}})
            event({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
            event({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "partial before quota"}})
            event({"type": "content_block_stop", "index": 0})
            event({"type": "message_delta", "delta": {"stop_reason": "end_turn"}})
            event({"type": "message_stop"})
        import time
        send({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour", "resetsAt": time.time() + 3600}})
        send({"type": "result", "subtype": "success", "is_error": True, "result": "Rate limited"})
        if text == "account-quota-nonzero-exit":
            print("fixture exit diagnostic", file=sys.stderr, flush=True)
            sys.exit(1)
    else:
        assert name == "b", root
        with open(os.path.join(root, ".credentials.json"), "w", encoding="utf-8") as saved:
            json.dump({"claudeAiOauth": {"accessToken": "refreshed"}}, saved)
        answer("account b", "account-msg")
elif text == "assert-history":
    resume = next((arg.split("=", 1)[1] for arg in args if arg.startswith("--resume=")), None)
    assert resume, "history must be imported and resumed"
    project = "".join(c if c.isascii() and c.isalnum() else "-" for c in os.getcwd())
    root = os.environ.get("CLAUDE_CONFIG_DIR", os.path.expanduser("~/.claude"))
    with open(os.path.join(root, "projects", project, resume + ".jsonl"), encoding="utf-8") as saved:
        records = [json.loads(line) for line in saved if line.strip()]
    assert records[0]["message"]["content"] == "earlier \udfff", records
    assert records[1]["parentUuid"] == records[0]["uuid"], records
    assert records[1]["message"]["content"][0]["text"] == "Claude: earlier \udfff", records
    assert all(record["sessionId"] == resume for record in records), records
    answer("history restored", "history-msg")
elif text == "[Your context was compacted. What precedes this is a summary plus the most recent messages, ending with the tool result you were waiting for. Continue the task from there.]":
    resume = next((arg.split("=", 1)[1] for arg in args if arg.startswith("--resume=")), None)
    assert resume and resume != "11111111-1111-4111-8111-111111111111", args
    project = "".join(c if c.isascii() and c.isalnum() else "-" for c in os.getcwd())
    root = os.environ.get("CLAUDE_CONFIG_DIR", os.path.expanduser("~/.claude"))
    with open(os.path.join(root, "projects", project, resume + ".jsonl"), encoding="utf-8") as saved:
        records = [json.loads(line) for line in saved if line.strip()]
    assert records[0]["message"]["content"] == "compacted history", records
    answer("rewritten continuation", "rewrite-msg")
elif text == "short-unowned":
    assert not any(arg.startswith("--resume=") for arg in args), args
    answer("short caller", "short-msg")
elif text == "tool-then-error":
    event({"type": "message_start", "message": {"id": "failed-tool-msg"}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "tool-read", "name": "mcp__custom-tools__read", "input": {"path": "notes.txt"}}})
    event({"type": "content_block_stop", "index": 0})
    event({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})
    event({"type": "message_stop"})
    with open(".fixture-tool-query-error", "w", encoding="utf-8") as marker:
        marker.write("failed")
    send({"type": "result", "subtype": "success", "is_error": True, "result": "API Error: Connection reset"})
elif text == "assert-preserved-native":
    assert "--resume=11111111-1111-4111-8111-111111111111" in args, args
    answer("preserved", "preserved-msg")
elif text == "empty-tool-result":
    event({"type": "message_start", "message": {"id": "empty-tool-msg", "usage": {"input_tokens": 8}}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "tool-read", "name": "mcp__custom-tools__read", "input": {"file_path": "empty"}}})
    event({"type": "content_block_stop", "index": 0})
    event({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 2}})
    event({"type": "message_stop"})
    result = control("empty-call", {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "read", "arguments": {}, "_meta": {"claudecode/toolUseId": "tool-read"}}})
    assert result["result"] == {"content": [{"type": "text", "text": ""}], "isError": True}, result
    send({"type": "result", "subtype": "success"})
elif text in ["empty-assistant-result", "missing-content-result", "empty-stream-result", "empty-is-error-result", "text-is-error-result", "empty-synthetic-error", "empty-stream-text"]:
    if text == "empty-assistant-result":
        send({"type": "assistant", "message": {"content": [{"type": "text", "text": ""}], "usage": {"input_tokens": 7, "output_tokens": 3}}})
    elif text == "missing-content-result":
        send({"type": "assistant", "message": {"usage": {"input_tokens": 99}}})
    elif text == "empty-stream-result":
        event({"type": "message_start", "message": {"id": "empty-msg", "usage": {"input_tokens": 7}}})
        event({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}})
        event({"type": "message_stop"})
    elif text == "empty-stream-text":
        answer("", "empty-text-msg")
        sys.exit(0)
    elif text == "empty-synthetic-error":
        send({"type": "assistant", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": ""}], "usage": {"input_tokens": 7}}})
    result = {"type": "result", "subtype": "success"}
    if text == "empty-assistant-result":
        result["result"] = ""
    if text in ["empty-is-error-result", "text-is-error-result", "empty-synthetic-error"]:
        result["is_error"] = True
    if text == "text-is-error-result":
        result["result"] = "failed \udfff"
    send(result)
elif text == "terminating-tool":
    event({"type": "message_start", "message": {"id": "ending-msg"}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "ending", "name": "mcp__custom-tools__end_turn", "input": {"reason": "done"}}})
    event({"type": "content_block_stop", "index": 0})
    event({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})
    event({"type": "message_stop"})
    result = control("ending-call", {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "end_turn", "arguments": {}, "_meta": {"claudecode/toolUseId": "ending"}}})
    assert result["result"]["content"][0]["text"] == "complete \udfff", result
    send({"type": "control_request", "request_id": "post-batch", "request": {"subtype": "hook_callback", "callback_id": "hook_0", "input": {"hook_event_name": "PostToolBatch"}}})
    response = read()
    assert response["response"]["response"] == {"continue": False}, response
    with open(".fixture-end-turn-settled", "w", encoding="utf-8") as marker:
        marker.write("settled")
    send({"type": "result", "subtype": "success", "result": "", "session_id": "11111111-1111-4111-8111-111111111111"})
elif text in ["tool-round-trip", "steer-round-trip"]:
    manifest = control("mcp-init", {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "fake-claude", "version": "1"}}})
    assert manifest["result"]["capabilities"]["tools"] == {"listChanged": True}, manifest
    tools = control("mcp-list", {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    tool = next(item for item in tools["result"]["tools"] if item["name"] == "read")
    assert tool["inputSchema"]["type"] == "object", tool
    event({"type": "message_start", "message": {"id": "tool-msg"}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "tool-read", "name": "mcp__custom-tools__read", "input": {}}})
    event({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": '{"path":"fixture.txt"}'}})
    event({"type": "content_block_stop", "index": 0})
    event({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})
    event({"type": "message_stop"})
    call = {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "read", "arguments": {"path": "DO_NOT_EXECUTE_MCP_ARGUMENTS"}, "_meta": {"claudecode/toolUseId": "tool-read"}}}
    if text == "steer-round-trip":
        send({"type": "control_request", "request_id": "mcp-call", "request": {"subtype": "mcp_message", "server_name": "custom-tools", "message": call}})
        steer = read()
        assert steer["type"] == "user" and steer["priority"] == "next", steer
        assert steer["message"]["content"] == [{"type": "text", "text": "steer one\nsteer two"}], steer
        response = read()
        assert response["type"] == "control_response", response
        result = response["response"]["response"]["mcp_response"]
    else:
        result = control("mcp-call", call)
    with open(".fixture-tool-delivered", "w", encoding="ascii") as delivered:
        json.dump(result["result"]["content"][0]["text"], delivered, ensure_ascii=True)
    answer(result["result"]["content"][0]["text"], "final-msg")
elif text == "result-before-handler":
    event({"type": "message_start", "message": {"id": "early-result-msg"}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "tool-read", "name": "mcp__custom-tools__read", "input": {}}})
    event({"type": "content_block_stop", "index": 0})
    event({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})
    event({"type": "message_stop"})
    with open(".fixture-early-tool-call-ready", "w", encoding="ascii") as marker:
        marker.write("ready")
    import time
    for _ in range(1000):
        if os.path.exists(".fixture-early-handler-release"):
            break
        time.sleep(0.005)
    else:
        raise RuntimeError("test did not release the early tool handler")
    call = {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "read", "arguments": {}, "_meta": {"claudecode/toolUseId": "tool-read"}}}
    send({"type": "control_request", "request_id": "early-call", "request": {"subtype": "mcp_message", "server_name": "custom-tools", "message": call}})
    steer = read()
    assert steer["type"] == "user" and steer.get("priority") == "next", steer
    assert steer["message"]["content"] == [
        {"type": "text", "text": "steer image"},
        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AQ=="}},
    ], steer
    response = read()
    assert response["type"] == "control_response", response
    result = response["response"]["response"]["mcp_response"]
    assert result["result"]["content"][0]["text"] == "queued before handler", result
    answer("queued result delivered", "early-result-answer")
    send({"type": "result", "subtype": "success"})
elif text == "tool-order-round-trip":
    control("order-init", {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "fake-claude", "version": "1"}}})
    listed = control("order-list", {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    assert [tool["name"] for tool in listed["result"]["tools"]] == ["read", "write"], listed
    event({"type": "message_start", "message": {"id": "tool-order-msg"}})
    for index, (tool_id, name) in enumerate([("tool-a", "read"), ("tool-b", "write")]):
        event({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": tool_id, "name": f"mcp__custom-tools__{name}", "input": {}}})
        event({"type": "content_block_stop", "index": index})
    event({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})
    event({"type": "message_stop"})
    for request_id, rpc_id, name, tool_id in [("mcp-call-a", "rpc-a", "read", "tool-a"), ("mcp-call-b", "rpc-b", "write", "tool-b")]:
        call = {"jsonrpc": "2.0", "id": rpc_id, "method": "tools/call", "params": {"name": name, "arguments": {}, "_meta": {"claudecode/toolUseId": tool_id}}}
        send({"type": "control_request", "request_id": request_id, "request": {"subtype": "mcp_message", "server_name": "custom-tools", "message": call}})
    with open(".fixture-tool-order-waiting", "w", encoding="ascii") as marker:
        marker.write("waiting")
    response_pairs = []
    for response_index in range(2):
        response = read()
        assert response["type"] == "control_response", response
        mcp_response = response["response"]["response"]["mcp_response"]
        response_pairs.append([mcp_response["id"], mcp_response["result"]["content"][0]["text"]])
        if response_index == 0:
            with open(".fixture-tool-order-first-response-ready", "w", encoding="ascii") as marker:
                marker.write("ready")
    with open(".fixture-tool-response-order.json", "w", encoding="utf-8") as result_file:
        json.dump(response_pairs, result_file)
    with open(".fixture-tool-order-responses-ready", "w", encoding="ascii") as marker:
        marker.write("ready")
    import time
    for _ in range(1000):
        if os.path.exists(".fixture-tool-order-release"):
            break
        time.sleep(0.005)
    else:
        raise RuntimeError("test did not release the tool-order query")
    answer("order complete", "order-final-msg")
    send({"type": "result", "subtype": "success"})
elif text == "image-prompt":
    assert content == [{"type": "text", "text": "image-prompt"}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AQ=="}}], content
    answer("image accepted", "image-msg")
elif text == "text-fallback":
    assert content == [{"type": "text", "text": "text-fallback"}], content
    answer("text accepted", "fallback-msg")
elif text == "[continue]":
    assert content == [{"type": "text", "text": "[continue]"}], content
    answer("continued", "continue-msg")
elif text == "logging-events":
    send({"type": "fixture_notice"})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "redacted_thinking"}})
    event({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "native-search", "name": "WebSearch", "input": {}}})
    event({"type": "ping"})
    answer("logging complete", "logging-msg")
elif text == "restream":
    event({"type": "message_start", "message": {"id": "msg_old"}})
    event({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
    event({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "abandoned content"}})
    answer("replacement content", "msg_new")
elif text == "provider-retry-after":
    import time
    resets_at = time.time() + 3600
    with open(".fixture-provider-retry-after-reset", "w", encoding="ascii") as output:
        output.write(str(resets_at))
    send({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour", "resetsAt": resets_at}})
    send({"type": "result", "subtype": "success", "is_error": True, "result": "Rate limited"})
elif text == "rate-limit":
    for info in [
        {"status": "allowed_warning", "utilization": 0.81, "rateLimitType": "five_hour", "surpassedThreshold": 0.8},
        {"status": "allowed_warning", "utilization": 0.82, "rateLimitType": "five_hour", "surpassedThreshold": 0.8},
        {"status": "allowed_warning", "utilization": 0.86, "rateLimitType": "five_hour", "surpassedThreshold": 0.8},
        {"status": "allowed"},
        {"status": "allowed_warning", "utilization": 0.81, "rateLimitType": "five_hour", "surpassedThreshold": 0.8},
        {"status": "rejected", "rateLimitType": "five_hour"},
    ]:
        send({"type": "rate_limit_event", "rate_limit_info": info})
    send({"type": "result", "subtype": "success", "is_error": True, "result": "capacity \udfff"})
elif text == "error-wait":
    send({"type": "result", "subtype": "success", "is_error": True, "result": "Quota \udfff"})
    import time
    time.sleep(300)
elif text == "error":
    send({"type": "result", "subtype": "success", "is_error": True, "result": "Quota \udfff"})
elif text == "output-after-result":
    send({"type": "result", "subtype": "error_during_execution", "is_error": True, "errors": ["fixture result error"]})
elif text == "complete-read-tool":
    send({"type": "assistant", "message": {"model": "claude-opus-5-5", "stop_reason": "tool_use", "content": [
        {"type": "tool_use", "name": "mcp__custom-tools__read", "id": "tool-complete-read", "input": {"file_path": "README.md"}},
    ]}})
    send({"type": "result", "subtype": "success", "is_error": False, "result": ""})
elif text == "blocked-control-write":
    send({"type": "control_request", "request_id": "blocked", "request": {"subtype": "mcp_message", "server_name": "custom-tools", "message": {"jsonrpc": "2.0", "id": 1, "method": "tools/list"}}})
    with open(".fixture-control-blocked", "w", encoding="ascii") as marker:
        marker.write("ready")
    import time
    time.sleep(300)
elif text == "auth-stderr-wait":
    print("OAuth invalid_grant status=401", file=sys.stderr, flush=True)
    while True:
        value = read()
        if value.get("request", {}).get("subtype") == "interrupt":
            break
elif text == "wait":
    while True:
        value = read()
        if value.get("request", {}).get("subtype") == "interrupt":
            break
else:
    answer("Claude: " + text, "answer-msg")

# Like the real CLI in stream-json input mode: exit only once the host closes stdin.
while sys.stdin.readline():
    pass

if text == "output-after-result":
    if "--max-turns" in args:
        send({"type": "assistant", "message": {"content": [{"type": "text", "text": "late summary text"}]}})
    else:
        send({"type": "user", "message": {"role": "user", "content": "late SDK message"}})
        send({"type": "system", "subtype": "session_state_changed", "state": "idle", "sdk_host_only": True})
