import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { runOracle } from "./coding-agent-utils-oracle-support.ts";

type SessionEntry = {
	type: string;
	customType?: string;
	data?: unknown;
};

type SessionManagerLike = {
	appendMessage(message: { role: "user"; content: string; timestamp: number }): string;
	getEntries(): SessionEntry[];
	getSessionFile(): string | undefined;
	persistForRecovery(): void;
};

type SessionManagerModule = {
	SessionManager: {
		create(cwd: string, sessionDir: string): SessionManagerLike;
		open(path: string): SessionManagerLike;
	};
};

type DetachedToolsApi = {
	DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE: string;
	buildDetachedToolCallCompletionEntry(agent: unknown): unknown;
	recordDetachedToolCallCompletion(input: {
		message: unknown;
		store: unknown;
		sessionManager: unknown;
	}): void;
};

type AgentFixture = { id?: string };

function findCompletionEntries(session: SessionManagerLike, customType: string): SessionEntry[] {
	return session
		.getEntries()
		.filter((entry) => entry.type === "custom" && entry.customType === customType);
}

function buildFrozenEntry(api: DetachedToolsApi, agent: AgentFixture | undefined) {
	const data = api.buildDetachedToolCallCompletionEntry(agent);
	return {
		customType: api.DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE,
		dataJson: data === undefined ? null : JSON.stringify(data),
	};
}

async function writeFrozenSessionEntry(
	api: DetachedToolsApi,
	SessionManager: SessionManagerModule["SessionManager"],
	request: Record<string, unknown>,
	agent: AgentFixture | undefined,
) {
	if (typeof request.dir !== "string" || typeof agent?.id !== "string") {
		throw new Error("session directory and agent fixture are required");
	}
	const sessionManager = SessionManager.create(request.dir, join(request.dir, "sessions"));
	sessionManager.appendMessage({ role: "user", content: "Existing session turn", timestamp: 1 });
	sessionManager.persistForRecovery();
	const message = { sender: { agentId: agent.id } };
	const store = { getAgent: (agentId: string) => (agentId === agent.id ? agent : undefined) };
	const completion = { message, store, sessionManager };
	api.recordDetachedToolCallCompletion(completion);
	api.recordDetachedToolCallCompletion(completion);
	const entries = findCompletionEntries(sessionManager, api.DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE);
	return {
		sessionFile: sessionManager.getSessionFile(),
		count: entries.length,
		dataJson: entries[0] === undefined ? null : JSON.stringify(entries[0].data),
	};
}

function readFrozenSessionEntry(
	api: DetachedToolsApi,
	SessionManager: SessionManagerModule["SessionManager"],
	path: string,
) {
	const sessionManager = SessionManager.open(path);
	const entries = findCompletionEntries(sessionManager, api.DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE);
	return {
		count: entries.length,
		dataJson: entries[0] === undefined ? null : JSON.stringify(entries[0].data),
	};
}

const sourceModulePath = process.argv[2];
if (sourceModulePath === undefined) {
	throw new Error("agent-session detached-tools oracle requires a source module path");
}
const sessionManagerUrl = pathToFileURL(resolve(dirname(sourceModulePath), "session-manager.ts")).href;

void runOracle(async (module, request) => {
	const api = module as DetachedToolsApi;
	const agent = request.agent as AgentFixture | undefined;
	if (request.operation === "build") return buildFrozenEntry(api, agent);

	const { SessionManager } = (await import(sessionManagerUrl)) as SessionManagerModule;
	if (request.operation === "write") return writeFrozenSessionEntry(api, SessionManager, request, agent);
	if (request.operation === "read") {
		if (typeof request.sessionFile !== "string") throw new Error("session file fixture is required");
		return readFrozenSessionEntry(api, SessionManager, request.sessionFile);
	}

	throw new Error(`unknown operation: ${request.operation}`);
}).catch((error: unknown) => {
	process.stderr.write(`agent-session detached-tools oracle failed: ${String(error)}\n`);
	process.exitCode = 1;
});
