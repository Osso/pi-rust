import { type ChildProcess, spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createConnection, createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai/compat";

type Frame = Record<string, unknown>;
type ProviderRequest = { id: string; userMessages?: string[] };

const POLLED_SESSION_PROMPT = "Ask, then stop the source worker.";

function traceSourceStage(stage: string): void {
	if (process.env.PI_SERVER_POLL_ORACLE_TRACE === "1") console.error(`[source daemon oracle] ${stage}`);
}

class ServerClient {
	private readonly lines: ReturnType<typeof createInterface>;
	private readonly pending = new Map<string, (frame: Frame) => void>();
	readonly events: Frame[] = [];
	private requestId = 0;

	constructor(private readonly socket: Socket) {
		this.lines = createInterface({ input: socket, crlfDelay: Infinity });
		this.lines.on("line", (line) => {
			const frame = JSON.parse(line) as Frame;
			if (frame.type === "response" && typeof frame.id === "string") {
				this.pending.get(frame.id)?.(frame);
				this.pending.delete(frame.id);
			} else this.events.push(frame);
		});
	}

	static async connect(path: string): Promise<ServerClient> {
		const socket = createConnection(path);
		await new Promise<void>((resolve, reject) => {
			socket.once("connect", resolve);
			socket.once("error", reject);
		});
		return new ServerClient(socket);
	}

	request(type: string, fields: Frame = {}, requestId?: string): Promise<Frame> {
		const id = requestId ?? `oracle-${++this.requestId}`;
		return new Promise((resolve, reject) => {
			const timeout = setTimeout(() => {
				this.pending.delete(id);
				reject(new Error(`Timed out waiting for ${type}`));
			}, 30_000);
			this.pending.set(id, (frame) => {
				clearTimeout(timeout);
				resolve(frame);
			});
			this.socket.write(`${JSON.stringify({ id, type, ...fields })}\n`);
		});
	}

	async waitForEvent(predicate: (event: Frame) => boolean): Promise<Frame> {
		const deadline = Date.now() + 30_000;
		while (Date.now() < deadline) {
			const event = this.events.find(predicate);
			if (event) return event;
			await new Promise((resolve) => setTimeout(resolve, 10));
		}
		throw new Error("Timed out waiting for daemon event");
	}

	close(): void {
		this.lines.close();
		this.socket.destroy();
	}

	async closeAndWait(): Promise<void> {
		const closed = new Promise<void>((resolve) => this.socket.once("close", () => resolve()));
		this.close();
		await closed;
	}
}

function createPaths(): {
	tempDir: string;
	agentDir: string;
	sessionDir: string;
	workspaceDir: string;
	providerSocket: string;
} {
	const tempDir = mkdtempSync(join(tmpdir(), "pi-server-poll-oracle-"));
	const paths = {
		tempDir,
		agentDir: join(tempDir, "agent"),
		sessionDir: join(tempDir, "sessions"),
		workspaceDir: join(tempDir, "workspace"),
		providerSocket: join(tempDir, "provider.sock"),
	};
	for (const path of [paths.agentDir, paths.sessionDir, paths.workspaceDir]) mkdirSync(path, { recursive: true });
	writeFileSync(
		join(paths.agentDir, "models.json"),
		JSON.stringify({
			providers: {
				"headless-faux": {
					api: "headless-faux",
					apiKey: "test-key",
					baseUrl: "http://localhost:0",
					models: [
						{
							id: "headless-faux-1",
							name: "Headless Faux",
							reasoning: false,
							input: ["text"],
							cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
							contextWindow: 128000,
							maxTokens: 16384,
						},
					],
				},
			},
		}),
	);
	return paths;
}

async function createProvider(socketPath: string): Promise<{
	server: ReturnType<typeof createServer>;
	socket: () => Socket | undefined;
	nextRequest: () => Promise<ProviderRequest>;
}> {
	let providerSocket: Socket | undefined;
	const requests: ProviderRequest[] = [];
	const waiters: Array<(request: ProviderRequest) => void> = [];
	const server = createServer((client) => {
		providerSocket = client;
		let input = "";
		client.setEncoding("utf8");
		client.on("data", (chunk: string) => {
			input += chunk;
			while (true) {
				const newline = input.indexOf("\n");
				if (newline === -1) return;
				const line = input.slice(0, newline);
				input = input.slice(newline + 1);
				if (!line) continue;
				const request = JSON.parse(line) as ProviderRequest;
				const waiter = waiters.shift();
				if (waiter) waiter(request);
				else requests.push(request);
			}
		});
	});
	await new Promise<void>((resolve, reject) => {
		server.once("error", reject);
		server.listen(socketPath, () => {
			server.off("error", reject);
			resolve();
		});
	});
	return {
		server,
		socket: () => providerSocket,
		nextRequest: () => {
			const request = requests.shift();
			if (request) return Promise.resolve(request);
			return new Promise((resolve, reject) => {
				const timeout = setTimeout(() => reject(new Error("Timed out waiting for provider request")), 30_000);
				waiters.push((request) => {
					clearTimeout(timeout);
					resolve(request);
				});
			});
		},
	};
}

async function startDaemon(paths: ReturnType<typeof createPaths>, providerSocket: string, packageDir: string) {
	const runtimeDir = join(paths.tempDir, "runtime");
	mkdirSync(runtimeDir, { recursive: true, mode: 0o700 });
	const sourceRoot = dirname(dirname(packageDir));
	const cliPath = join(packageDir, "src/cli.ts");
	const preloadPath = join(packageDir, "test/suite/fixtures/headless-pi-provider-preload.ts");
	const tsxPreflightPath = join(sourceRoot, "node_modules/tsx/dist/preflight.cjs");
	const tsxLoader = pathToFileURL(join(sourceRoot, "node_modules/tsx/dist/loader.mjs")).href;
	const settingsPath = join(paths.agentDir, "settings.json");
	writeFileSync(
		settingsPath,
		JSON.stringify({
			approvalPolicy: "auto-approve",
			approvalPreset: "auto-approve",
			agents: { background: { context: "fresh" } },
			disabledExtensions: ["claude-memory-enrich"],
		}),
	);
	const settingsModule = await import(pathToFileURL(join(packageDir, "src/core/settings-manager.ts")).href);
	const settings = settingsModule.SettingsManager.create(paths.workspaceDir, paths.agentDir, { projectTrusted: true });
	settings.setDefaultModelAndProvider("headless-faux", "headless-faux-1");
	const storedSettings = JSON.parse(readFileSync(settingsPath, "utf8")) as Frame;
	storedSettings.approvalPolicy = "auto-approve";
	storedSettings.approvalPreset = "auto-approve";
	storedSettings.agents = { background: { context: "fresh" } };
	storedSettings.disabledExtensions = ["claude-memory-enrich"];
	delete storedSettings.supervisor;
	writeFileSync(settingsPath, JSON.stringify(storedSettings));
	const nodeOptions = [process.env.NODE_OPTIONS, `--require ${tsxPreflightPath}`, `--import ${tsxLoader}`]
		.filter(Boolean)
		.join(" ");
	const daemon = spawn(
		process.execPath,
		["--experimental-strip-types", "--import", pathToFileURL(preloadPath).href, cliPath, "server"],
		{
			cwd: paths.workspaceDir,
			env: {
				...process.env,
				XDG_RUNTIME_DIR: runtimeDir,
				PI_CODING_AGENT_DIR: paths.agentDir,
				PI_CODING_AGENT_STATE_DIR: paths.agentDir,
				PI_CODING_AGENT_SESSION_DIR: paths.sessionDir,
				PI_HEADLESS_PROVIDER_SOCKET: providerSocket,
				NODE_OPTIONS: nodeOptions,
				TSX_TSCONFIG_PATH: join(sourceRoot, "tsconfig.json"),
			},
			stdio: ["ignore", "ignore", "pipe"],
		},
	);
	let stderr = "";
	daemon.stderr?.on("data", (chunk: Buffer) => {
		stderr += chunk.toString();
	});
	const socketPath = join(runtimeDir, "pi", "server.sock");
	const deadline = Date.now() + 30_000;
	while (Date.now() < deadline) {
		if (daemon.exitCode !== null) throw new Error(`Source daemon exited: ${stderr}`);
		if (existsSync(socketPath)) {
			try {
				return {
					daemon,
					client: await ServerClient.connect(socketPath),
					runtimeDir,
					stderr: () => stderr,
				};
			} catch {
				// The socket path can exist before the server accepts connections.
			}
		}
		await new Promise((resolve) => setTimeout(resolve, 20));
	}
	throw new Error(`Source daemon did not accept connections: ${stderr}`);
}

async function stopDaemon(daemon: ChildProcess, runtimeDir: string): Promise<void> {
	if (daemon.exitCode === null) {
		const exited = new Promise<void>((resolve) => daemon.once("exit", () => resolve()));
		daemon.kill("SIGTERM");
		await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 10_000))]);
		if (daemon.exitCode === null) {
			const killed = new Promise<void>((resolve) => daemon.once("exit", () => resolve()));
			daemon.kill("SIGKILL");
			await killed;
		}
	}
	rmSync(runtimeDir, { recursive: true, force: true });
}

function findWorkerChildPid(parentPid: number): number {
	// tsx also gives the source daemon an esbuild service child; the worker retitles itself, so skip esbuild.
	const result = spawnSync("ps", ["-A", "-o", "ppid=,pid=,comm="], { encoding: "utf8" });
	if (result.error) throw result.error;
	if (result.status !== 0) throw new Error(`ps failed: ${result.stderr}`);
	const childPids = result.stdout.split("\n").flatMap((line) => {
		const [candidateParent, childPid, command] = line.trim().split(/\s+/);
		return Number(candidateParent) === parentPid && command !== "esbuild" ? [Number(childPid)] : [];
	});
	if (childPids.length !== 1) throw new Error(`Expected one worker child under ${parentPid}, found ${childPids}`);
	return childPids[0];
}

function sessionStateProjection(session: Frame, expectedSessionId: string): Frame {
	if (session.sessionId !== expectedSessionId) throw new Error("Session summary has an unexpected session ID");
	return {
		sessionId: "$session",
		status: session.status,
		owner: session.owner,
		attachment: session.attachment,
		firstMessage: session.firstMessage ?? null,
		runtimeInstanceId: session.runtimeInstanceId === undefined ? null : "$runtime",
	};
}

function commandSessionProjection(response: Frame, sessionId: string): Frame {
	const session = ((response.data as Frame).session as Frame | undefined) ?? {};
	return {
		success: response.success,
		session: sessionStateProjection(session, sessionId),
	};
}

function rpcResponseProjection(response: Frame): Frame {
	const rpcResponse = ((response.data as Frame).response as Frame | undefined) ?? {};
	return {
		success: response.success,
		responseCommand: rpcResponse.command,
		responseSuccess: rpcResponse.success,
	};
}

function sessionProjection(events: Frame[], sessionId: string): Frame[] {
	return events
		.filter((event) => event.type === "session_updated" || event.type === "session_removed")
		.map((event) => projectSessionEvent(event, sessionId));
}

function projectSessionEvent(event: Frame, sessionId: string): Frame {
	if (event.type === "session_removed") {
		if (event.sessionId !== sessionId) throw new Error("Unexpected removed session ID");
		return {
			type: event.type,
			revision: event.revision,
			sessionId: "$session",
		};
	}
	const session = event.session as Frame;
	if (session.sessionId !== sessionId) throw new Error("Unexpected updated session ID");
	return {
		type: event.type,
		revision: event.revision,
		session: {
			sessionId: "$session",
			status: session.status,
			owner: session.owner,
			attachment: session.attachment,
			firstMessage: session.firstMessage ?? null,
		},
	};
}

function isOwnedRunningSession(session: Frame): boolean {
	return session.status === "running" && session.owner === "server" && session.attachment === "rpc";
}

function waitForSessionUpdate(
	client: ServerClient,
	sessionId: string,
	matches: (session: Frame) => boolean,
): Promise<Frame> {
	return client.waitForEvent((event) => {
		if (event.type !== "session_updated") return false;
		const session = event.session as Frame;
		return session.sessionId === sessionId && matches(session);
	});
}

function questionProjection(events: Frame[], sessionId: string): Frame[] {
	return events
		.filter((event) => event.type === "question_updated")
		.filter((event) => (event.question as Frame | undefined)?.sessionId === sessionId)
		.map((event) => {
			const question = event.question as Frame;
			return {
				type: event.type,
				revision: event.revision,
				question: {
					questionId: "$question",
					sessionId: "$session",
					state: question.state,
					answerable: question.answerable,
				},
			};
		});
}

async function verifyClientRelease(
	client: ServerClient,
	socketPath: string,
	sessionId: string,
	runtimeInstanceId: string,
): Promise<Frame> {
	const detached = await client.request("detach_session", {
		sessionId,
		runtimeInstanceId,
	});
	if (detached.success !== true) throw new Error(`Source detach failed: ${JSON.stringify(detached)}`);

	const releasedClient = await ServerClient.connect(socketPath);
	let temporaryAttach: Frame | undefined;
	try {
		temporaryAttach = await releasedClient.request("attach_session", {
			sessionId,
			mode: "control",
		});
		if (temporaryAttach.success !== true)
			throw new Error(`Source release client attach failed: ${JSON.stringify(temporaryAttach)}`);
	} finally {
		await releasedClient.closeAndWait();
	}
	if (!temporaryAttach) throw new Error("Source release client did not attach");

	const reattached = await waitForReleasedControl(client, sessionId);
	const rpc = await client.request("session_rpc", {
		sessionId,
		runtimeInstanceId,
		command: { type: "get_state" },
	});
	if (rpc.success !== true) throw new Error(`Source RPC after client release failed: ${JSON.stringify(rpc)}`);
	return {
		detachSucceeded: detached.success,
		temporaryAttachSucceeded: temporaryAttach.success,
		reattached: commandSessionProjection(reattached, sessionId),
		rpc: rpcResponseProjection(rpc),
	};
}

async function waitForReleasedControl(client: ServerClient, sessionId: string): Promise<Frame> {
	const deadline = Date.now() + 2_000;
	for (;;) {
		const response = await client.request("attach_session", {
			sessionId,
			mode: "control",
		});
		if (response.success === true) return response;
		const busy = (response.error as Frame | undefined)?.code === "controller_busy";
		if (!busy || Date.now() >= deadline)
			throw new Error(`Source reattach after client release failed: ${JSON.stringify(response)}`);
		await new Promise((resolve) => setTimeout(resolve, 10));
	}
}

async function startAbruptExitSession(
	client: ServerClient,
	cwd: string,
): Promise<{ sessionId: string; runtimeInstanceId: string }> {
	const started = await client.request("start_session", { cwd });
	if (started.success !== true) throw new Error(`Source abrupt-exit start failed: ${JSON.stringify(started)}`);
	const session = (started.data as Frame).session as Frame;
	return {
		sessionId: session.sessionId as string,
		runtimeInstanceId: session.runtimeInstanceId as string,
	};
}

async function prepareAbruptExitWorker(
	client: ServerClient,
	provider: Awaited<ReturnType<typeof createProvider>>,
	sessionId: string,
	runtimeInstanceId: string,
): Promise<void> {
	const attached = await client.request("attach_session", {
		sessionId,
		mode: "control",
	});
	if (attached.success !== true) throw new Error(`Source abrupt-exit attach failed: ${JSON.stringify(attached)}`);
	await client.request("session_rpc", {
		sessionId,
		runtimeInstanceId,
		command: { type: "prompt", message: "Abrupt exit parity fixture." },
	});
	await provider.nextRequest();
	await client.waitForEvent(
		(event) =>
			event.type === "session_updated" &&
			(event.session as Frame).sessionId === sessionId &&
			(event.session as Frame).firstMessage === "Abrupt exit parity fixture.",
	);
}

async function readAbruptExitSessionSummary(client: ServerClient, sessionId: string): Promise<Frame> {
	const listed = await client.request("list_sessions");
	if (listed.success !== true) throw new Error(`Source abrupt-exit list failed: ${JSON.stringify(listed)}`);
	const summary = ((listed.data as Frame).sessions as Frame[]).find((item) => item.sessionId === sessionId);
	if (!summary) throw new Error("Source list omitted the abruptly exited session");
	return summary;
}

async function verifyAbruptWorkerExit(
	client: ServerClient,
	workspaceDir: string,
	provider: Awaited<ReturnType<typeof createProvider>>,
	daemon: ChildProcess,
): Promise<Frame> {
	traceSourceStage("start a worker for abrupt-exit comparison");
	const session = await startAbruptExitSession(client, workspaceDir);
	await client.waitForEvent(
		(event) =>
			event.type === "session_updated" &&
			(event.session as Frame).sessionId === session.sessionId &&
			(event.session as Frame).status === "running",
	);
	await prepareAbruptExitWorker(client, provider, session.sessionId, session.runtimeInstanceId);
	const daemonPid = daemon.pid;
	if (daemonPid === undefined) throw new Error("Source daemon has no process ID");
	process.kill(findWorkerChildPid(daemonPid), "SIGKILL");
	await client.waitForEvent(
		(event) =>
			event.type === "session_updated" &&
			(event.session as Frame).sessionId === session.sessionId &&
			(event.session as Frame).status !== "running",
	);
	const summary = await readAbruptExitSessionSummary(client, session.sessionId);
	return { summary: sessionStateProjection(summary, session.sessionId) };
}

async function runSourceScenario(packageDir: string): Promise<Frame> {
	traceSourceStage("create temporary paths and provider");
	const paths = createPaths();
	const provider = await createProvider(paths.providerSocket);
	let daemon: ChildProcess | undefined;
	let client: ServerClient | undefined;
	const cleanup = async () => {
		client?.close();
		if (daemon) await stopDaemon(daemon, join(paths.tempDir, "runtime"));
		await new Promise<void>((resolve) => provider.server.close(() => resolve()));
		rmSync(paths.tempDir, { recursive: true, force: true });
	};
	try {
		traceSourceStage("start source daemon");
		const startedDaemon = await startDaemon(paths, paths.providerSocket, packageDir);
		daemon = startedDaemon.daemon;
		client = startedDaemon.client;
		traceSourceStage("subscribe to session and question updates");
		await client.request("list_sessions");
		await client.request("list_questions");
		traceSourceStage("start worker and wait for initial session update");
		const started = await client.request("start_session", {
			cwd: paths.workspaceDir,
		});
		if (started.success !== true) throw new Error(`Source start failed: ${JSON.stringify(started)}`);
		const session = (started.data as Frame).session as Frame;
		const sessionId = session.sessionId as string;
		const runtimeInstanceId = session.runtimeInstanceId as string;
		const startedEvent = await waitForSessionUpdate(client, sessionId, isOwnedRunningSession);
		if ((startedEvent.session as Frame).firstMessage !== undefined)
			throw new Error("New worker already has a first message");
		const archiveActive = await client.request("archive_session", { sessionId }, "archive-active");
		const attached = await client.request("attach_session", {
			sessionId,
			mode: "control",
		});
		if (attached.success !== true) throw new Error(`Source attach failed: ${JSON.stringify(attached)}`);
		traceSourceStage("send prompt and wait for provider request");
		await client.request("session_rpc", {
			sessionId,
			runtimeInstanceId,
			command: { type: "prompt", message: POLLED_SESSION_PROMPT },
		});
		const request = await provider.nextRequest();
		const message = fauxAssistantMessage(
			[
				fauxToolCall("ask_questions", {
					blocking: true,
					questions: [{ question: "Never answered?" }],
				}),
			],
			{ stopReason: "toolUse" },
		);
		const providerSocket = provider.socket();
		if (!providerSocket) throw new Error("Headless provider worker did not connect");
		providerSocket.write(`${JSON.stringify({ type: "response", requestId: request.id, message })}\n`);
		traceSourceStage("wait for pending question update");
		const asked = await client.waitForEvent(
			(event) =>
				event.type === "question_updated" &&
				(event.question as Frame | undefined)?.sessionId === sessionId &&
				(event.question as Frame | undefined)?.state === "pending",
		);
		const questionId = (asked.question as Frame).questionId;
		const listed = await client.request("list_sessions");
		if (listed.success !== true) throw new Error(`Source list failed: ${JSON.stringify(listed)}`);
		const sessionSummary = ((listed.data as Frame).sessions as Frame[]).find((item) => item.sessionId === sessionId);
		if (!sessionSummary) throw new Error("Source list omitted the prompted session");
		const messageUpdated = await waitForSessionUpdate(
			client,
			sessionId,
			(session) => isOwnedRunningSession(session) && session.firstMessage === POLLED_SESSION_PROMPT,
		);
		const release = await verifyClientRelease(
			client,
			join(startedDaemon.runtimeDir, "pi", "server.sock"),
			sessionId,
			runtimeInstanceId,
		);
		traceSourceStage("stop worker and wait for removal and cancellation");
		const stopped = await client.request("stop_session", {
			sessionId,
			runtimeInstanceId,
		});
		if (stopped.success !== true) throw new Error(`Source stop failed: ${JSON.stringify(stopped)}`);
		const endedSession = await waitForSessionUpdate(client, sessionId, (session) => session.status === "ended");
		await client.waitForEvent(
			(event) =>
				event.type === "question_updated" &&
				(event.question as Frame | undefined)?.questionId === questionId &&
				(event.question as Frame | undefined)?.state === "cancelled",
		);
		const deleted = await client.request("delete_session", { sessionId });
		if (deleted.success !== true) throw new Error(`Source delete failed: ${JSON.stringify(deleted)}`);
		const removedSession = await client.waitForEvent(
			(event) => event.type === "session_removed" && event.sessionId === sessionId,
		);
		const sessions = sessionProjection(client.events, sessionId);
		const sessionCheckpoints = [startedEvent, messageUpdated, endedSession, removedSession].map(
			(event) => event.revision,
		);

		const abruptExit = await verifyAbruptWorkerExit(client, paths.workspaceDir, provider, startedDaemon.daemon);

		traceSourceStage("project source events");
		return {
			archiveActive,
			start: commandSessionProjection(started, sessionId),
			stop: commandSessionProjection(stopped, sessionId),
			release,
			abruptExit,
			sessions,
			sessionCheckpoints,
			questions: questionProjection(client.events, sessionId),
			summary: { firstMessage: sessionSummary.firstMessage },
		};
	} finally {
		await cleanup();
	}
}

async function main(): Promise<void> {
	const sourceModule = process.argv[2];
	if (!sourceModule) throw new Error("server daemon poll oracle requires the pinned source module path");
	const packageDir = dirname(dirname(dirname(sourceModule)));
	const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
	for await (const _line of lines) {
		const result = await runSourceScenario(packageDir);
		process.stdout.write(`${JSON.stringify(result)}\n`);
	}
}

void main().catch((error: unknown) => {
	console.error(error);
	// Exit at once so the Rust harness sees EOF instead of waiting on leftover daemon handles.
	process.exit(1);
});
