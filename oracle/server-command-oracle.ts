import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import type { ChildProcess } from "node:child_process";

type Attachment = { mode: "observe" | "control"; buffering: boolean; events: Array<{ sequence: number; event: unknown }> };
type Client = {
	send: (frame: unknown) => void;
	attachments: Map<string, Attachment>;
	subscriptions: Set<string>;
	hubClient?: unknown;
	viaHubLink?: true;
};
type Worker = {
	child: ChildProcess;
	sessionId: string;
	sessionPath?: string;
	cwd: string;
	name: string | null;
	runtimeInstanceId: string;
	turn: { busy: boolean; since: string };
	sequence: number;
	requestNumber: number;
	pending: Map<string, (response: unknown) => void>;
	clients: Set<Client>;
	directQuestions: Map<string, { dialogId: string; toolCallId: string; blocking: boolean; createdAt: string; questions: { question: string }[]; review: "none" | "supervisor" }>;
	answeredDirectQuestions: Map<string, { answers: Record<string, string>; question: Record<string, unknown> }>;
	pendingDialogs: Map<string, Frame>;
	stderr: string;
	remoteToolGrantHash?: string;
};
type ServerState = {
	workers: Map<string, Worker>;
	workerExecutables: ReadonlyMap<string, string>;
	serverInstanceId: string;
	revisions: { sessions: number; questions: number };
	publishUpdates: () => void;
	hub?: unknown;
	allowRemoteExecution: boolean;
};
type Frame = Record<string, unknown>;
type Request = {
	id: number;
	frame: Frame;
	hub?: {
		hostId: string;
		spokeHostId?: string;
		sessions: Frame[];
		machines?: Frame[];
		questions?: Frame[];
		onlineHost?: string;
		hasClient?: boolean;
		viaHubLink?: boolean;
		allowRemoteExecution?: boolean;
		captureForwarding?: boolean;
	};
	worker?: {
		sessionId: string;
		runtimeInstanceId: string;
		attachmentMode?: "observe" | "control";
		stdinWritable?: boolean;
		directQuestion?: boolean;
		directQuestionKey?: string;
		directQuestionReview?: "none" | "supervisor";
		captureQuestions?: boolean;
		pendingDialogs?: Frame[];
		capturePendingDialogs?: boolean;
		answeredDirectQuestion?: boolean;
		answeredAnswers?: Record<string, string>;
		sessionPath?: string;
		controlConflict?: boolean;
		cwd?: string;
		resumePath?: string | null;
		name?: string | null;
		testEnv?: string;
		requestNumber?: number;
		rpcResponses?: string[];
		rpcFailures?: Record<string, string>;
		remoteToolGrantHash?: string;
	};
};
type ServerCommandApi = {
	handleCommand: (frame: Frame, client: Client, state: ServerState) => Promise<void>;
};

function readSourcePath(): string {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server command oracle requires a source module path");
	return sourcePath;
}

function respondToConfiguredRpc(
	line: string,
	setup: NonNullable<Request["worker"]>,
	pending: Map<string, (response: unknown) => void>,
): void {
	const command = JSON.parse(line) as Frame;
	const commandType = String(command.type);
	const failure = setup.rpcFailures?.[commandType];
	if (!setup.rpcResponses?.includes(commandType) && failure === undefined) return;
	const id = String(command.id);
	const resolve = pending.get(id);
	if (!resolve) return;

	if (failure !== undefined) {
		resolve({ type: "response", id, command: commandType, success: false, error: failure });
	} else {
		resolve({
			type: "response",
			id,
			command: commandType,
			success: true,
			data: {
				cwd: setup.cwd ?? "/tmp",
				resumePath: setup.resumePath ?? null,
				name: setup.name ?? null,
				sessionId: setup.sessionId,
				sessionFile: setup.sessionPath ?? "",
				testEnv: setup.testEnv ?? "",
				request: command,
			},
		});
	}
	pending.delete(id);
}

async function runRequest(api: ServerCommandApi, request: Request): Promise<Record<string, unknown>> {
	const responses: Frame[] = [];
	const writes: string[] = [];
	const forwarded: Frame[] = [];
	const client: Client = {
		send: (frame) => responses.push(frame as Frame),
		attachments: new Map(),
		subscriptions: new Set(),
		hubClient: request.hub?.hasClient ? { id: "c1" } : undefined,
		viaHubLink: request.hub?.viaHubLink ? true : undefined,
	};
	const workers = new Map<string, Worker>();
	if (request.worker) {
		const setup = request.worker;
		const pending = new Map<string, (response: unknown) => void>();
		const worker: Worker = {
			child: {
				stdin: {
					writable: setup.stdinWritable ?? true,
					write: (line: string, callback?: (error?: Error | null) => void) => {
						writes.push(line);
						respondToConfiguredRpc(line, setup, pending);
						callback?.(null);
						return true;
					},
				},
				exitCode: null,
				signalCode: null,
				once: () => undefined,
				kill: () => true,
			} as unknown as ChildProcess,
			sessionId: setup.sessionId,
			sessionPath: setup.sessionPath,
			cwd: setup.cwd ?? "/tmp",
			name: setup.name ?? null,
			runtimeInstanceId: setup.runtimeInstanceId,
			// Match fixture_idle_turn in tests/server_command.rs.
			turn: { busy: false, since: "2026-01-01T00:00:00.000Z" },
			sequence: 0,
			requestNumber: setup.requestNumber ?? 0,
			pending,
			clients: new Set(),
			directQuestions: new Map(),
			answeredDirectQuestions: new Map(),
			pendingDialogs: new Map(
				(setup.pendingDialogs ?? []).map((dialog) => [String(dialog.id), dialog] as [string, Frame]),
			),
			stderr: "",
			remoteToolGrantHash: setup.remoteToolGrantHash,
		};
		if (setup.directQuestion) {
			worker.directQuestions.set(setup.directQuestionKey ?? "q1", {
				dialogId: "dialog-1",
				toolCallId: "tool-1",
				blocking: true,
				createdAt: "2026-11-27T12:00:00.000Z",
				questions: [{ question: "Name" }],
				review: setup.directQuestionReview ?? "none",
			});
		}
		if (setup.answeredDirectQuestion) {
			const answers = setup.answeredAnswers ?? {};
			const question = {
				questionId: "q1",
				sessionId: setup.sessionId,
				originSessionId: setup.sessionId,
				agentId: null,
				toolCallId: "tool-1",
				blocking: true,
				questions: [{ question: "Name" }],
				createdAt: "2026-11-27T12:00:00.000Z",
				state: "answered",
				review: "none",
				answerable: false,
				answers,
				answeredBy: "user",
				delivery: "accepted",
			};
			worker.answeredDirectQuestions.set("q1", { answers, question });
		}
		if (setup.controlConflict) {
			const otherClient: Client = {
				send: () => undefined,
				attachments: new Map([[setup.sessionId, { mode: "control", buffering: false, events: [] }]]),
				subscriptions: new Set(),
			};
			worker.clients.add(otherClient);
		}
		workers.set(setup.sessionId, worker);
		if (setup.attachmentMode) {
			client.attachments.set(setup.sessionId, {
				mode: setup.attachmentMode,
				buffering: false,
				events: [],
			});
			worker.clients.add(client);
		}
	}
	let publishCount = 0;
	const state: ServerState = {
		workers,
		workerExecutables: new Map(),
		serverInstanceId: "server-instance",
		revisions: { sessions: 3, questions: 4 },
		publishUpdates: () => { publishCount++; },
		allowRemoteExecution: request.hub?.allowRemoteExecution ?? true,
		hub: request.hub
			? {
					hostId: request.hub.hostId,
					forward: (_client: unknown, frame: Frame) => {
						if (frame.hostId !== request.hub?.onlineHost) return false;
						forwarded.push(frame);
						return true;
					},
					cachedSessions: () =>
						(request.hub?.sessions ?? []).map((session) => ({
							...session,
							hostId: request.hub?.spokeHostId ?? request.hub?.hostId,
							stale: false,
						})),
					cachedQuestions: () =>
						(request.hub?.questions ?? []).map((question) => ({
							...question,
							hostId: request.hub?.spokeHostId ?? request.hub?.hostId,
							stale: false,
						})),
					machines: () => request.hub?.machines ?? [],
				}
			: undefined,
	};
	await api.handleCommand(request.frame, client, state);
	if (request.worker?.captureQuestions) {
		const worker = workers.get(request.worker.sessionId);
		return { responses, writes, pendingQuestions: [...(worker?.directQuestions.keys() ?? [])], publishCount };
	}
	if (request.worker?.capturePendingDialogs) {
		const worker = workers.get(request.worker.sessionId);
		return { responses, writes, pendingDialogs: [...(worker?.pendingDialogs.values() ?? [])] };
	}
	return request.hub?.captureForwarding
		? { responses, writes, forwarded, subscriptions: [...client.subscriptions] }
		: { responses, writes };
}

async function main(): Promise<void> {
	const source = readSourcePath();
	const api = (await import(pathToFileURL(source).href)) as ServerCommandApi;
	const workerFixture = process.env.PI_SERVER_GRANT_FIXTURE_EXECUTABLE;
	if (workerFixture) process.execPath = workerFixture;
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		const request = JSON.parse(line) as Request;
		void runRequest(api, request).then((result) => {
			process.stdout.write(`${JSON.stringify({ id: request.id, result })}\n`);
		});
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server command oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
