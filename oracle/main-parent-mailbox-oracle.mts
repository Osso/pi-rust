import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

type RequestBase = {
	id: number;
	db: string;
	sessionPath: string;
	parentSessionId: string;
	senderSessionId: string;
	now: string;
};

type Request =
	| (RequestBase & { op: "sourceSend" | "nestedSend"; body: string; threadId?: string })
	| (RequestBase & { op: "read" });

type SessionManager = {
	getMetadataControlDbPath(): string;
	getSessionFile(): string;
	getSessionId(): string;
};

type AgentStore = {
	setPersistenceSessionManager(manager: SessionManager): void;
	publishLifecycleCoordinatorSnapshot(agent: unknown): void;
	listAgents(): unknown[];
	listMailboxMessages(): unknown[];
};

type StoreModule = {
	MultiAgentStore: {
		new (options?: { now?: () => string }): AgentStore;
		fromSessionManager(manager: SessionManager, options?: { now?: () => string }): AgentStore;
	};
};

type MessagingModule = {
	sendAgentMessage(store: AgentStore, params: unknown, ctx: unknown): unknown;
};

type ControlDatabase = {
	prepare(sql: string): { all(...params: unknown[]): unknown[] };
};

type ControlModule = {
	bootstrapMultiAgentAgent(db: string, sessionPath: string, id: string, agent: unknown): void;
	listRuntimeMailboxMessages(db: string): unknown[];
	withControlDb<T>(dbPath: string, callback: (db: ControlDatabase) => T): T;
};

type MailboxState = {
	agents: unknown[];
	mailbox: unknown[];
	runtimeMessages: unknown[];
	stored: unknown[];
};

const sourceRoot = process.argv[2];
if (!sourceRoot) throw new Error("agents-core source directory is required");

async function load<T>(path: string): Promise<T> {
	return (await import(pathToFileURL(resolve(sourceRoot, path)).href)) as T;
}

const [stores, messaging, control] = await Promise.all([
	load<StoreModule>("../../../src/core/multi-agent-store.ts"),
	load<MessagingModule>("messaging.ts"),
	load<ControlModule>("../../../src/core/session-control-db.ts"),
]);

function createSessionManager(request: Request): SessionManager {
	return {
		getMetadataControlDbPath: () => request.db,
		getSessionFile: () => request.sessionPath,
		getSessionId: () => request.senderSessionId,
	};
}

function createAgent(id: string, parentId: string, now: string): unknown {
	return {
		id,
		parentId,
		displayName: id,
		agentType: "worker",
		lifecycle: "running",
		revision: 1,
		createdAt: now,
		updatedAt: now,
		cwd: "/repo",
		permission: { policy: "on-request", narrowed: true },
	};
}

function createContext(request: Request, agentId: string): unknown {
	return {
		controlDbPath: request.db,
		multiAgentAgentId: agentId,
		multiAgentParentSessionId: request.parentSessionId,
		sessionManager: createSessionManager(request),
	};
}

function readState(request: Request, store: AgentStore): MailboxState {
	const stored = control.withControlDb(request.db, (db) =>
		db
			.prepare(
				"SELECT message_id AS messageId, data FROM multi_agent_mailbox_messages WHERE session_path=? ORDER BY rowid",
			)
			.all(request.sessionPath),
	);
	return {
		agents: store.listAgents(),
		mailbox: store.listMailboxMessages(),
		runtimeMessages: control.listRuntimeMailboxMessages(request.db),
		stored,
	};
}

function execute(request: Request): unknown {
	const sessionManager = createSessionManager(request);
	const store =
		request.op === "sourceSend"
			? new stores.MultiAgentStore({ now: () => request.now })
			: stores.MultiAgentStore.fromSessionManager(sessionManager, {
					now: () => request.now,
				});

	if (request.op === "sourceSend") {
		store.setPersistenceSessionManager(sessionManager);
		for (const [id, parentId] of [["child", "main"], ["nested", "child"]]) {
			const agent = createAgent(id, parentId, request.now);
			control.bootstrapMultiAgentAgent(request.db, request.sessionPath, id, agent);
			store.publishLifecycleCoordinatorSnapshot(agent);
		}
	}

	if (request.op === "read") return readState(request, store);

	const fromAgentId = request.op === "sourceSend" ? "child" : "nested";
	const result = messaging.sendAgentMessage(
		store,
		{
			message: request.body,
			threadId: request.threadId,
			toAgentId: "main",
		},
		createContext(request, fromAgentId),
	);
	return { result, ...readState(request, store) };
}

for await (const line of createInterface({ input: process.stdin })) {
	let requestId: number | null = null;
	try {
		const request = JSON.parse(line) as Request;
		requestId = request.id;
		console.log(JSON.stringify({ id: request.id, ok: true, output: execute(request) }));
	} catch (cause) {
		const message = cause instanceof Error ? cause.message : String(cause);
		console.log(
			JSON.stringify({ id: requestId, ok: false, error: { message } }),
		);
	}
}
