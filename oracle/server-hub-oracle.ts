import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type Frame = Record<string, unknown>;
type HubClient = { id: string };
type HubLink = { hostId: string };
type ServerHub = {
	hostId: string;
	addListener: (listener: (frame: Frame) => void) => void;
	addClient: (send: (frame: Frame) => void) => HubClient;
	register: (hostId: string, serverInstanceId: string, write: (frame: Frame) => void) => HubLink | undefined;
	forward: (client: HubClient, frame: Frame) => boolean;
	accept: (link: HubLink, frame: Frame) => void;
	disconnect: (link: HubLink) => void;
	removeClient: (client: HubClient) => void;
	machines: () => Frame[];
	cachedSessions: () => Frame[];
	cachedQuestions: () => Frame[];
};
type ServerHubApi = {
	ServerHub: new (hostId?: string) => ServerHub;
	reconnectDelay: (attempt: number, random?: () => number) => number;
};
type Request = { id: number; operation: "routing" | "snapshot" | "disconnect" | "removeClient" | "delay" };

function readSourcePath(): string {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server hub oracle requires a source module path");
	return sourcePath;
}

function routeFrames(api: ServerHubApi): Record<string, unknown> {
	const hub = new api.ServerHub("agent-server");
	const sent: Frame[] = [];
	const link = hub.register("travel-laptop", "travel-instance", (frame) => sent.push(frame));
	if (link === undefined) throw new Error("source hub refused the first link");
	const received: Frame[] = [];
	const client = hub.addClient((frame) => received.push(frame));
	hub.forward(client, { id: "c-1", type: "attach_session", hostId: "travel-laptop", sessionId: "s1" });
	hub.accept(link, { type: "response", id: "hub-3", command: "attach_session", success: true, data: {} });
	hub.accept(link, { type: "session_event", sessionId: "s1", sequence: 1, client: client.id });
	return { forwarded: sent.at(-1), received };
}

function snapshotState(api: ServerHubApi): Record<string, unknown> {
	const hub = new api.ServerHub("agent-server");
	const events: Frame[] = [];
	hub.addListener((frame) => events.push(frame));
	const sent: Frame[] = [];
	const link = hub.register("travel-laptop", "travel-instance", (frame) => sent.push(frame));
	if (link === undefined) throw new Error("source hub refused the first link");
	hub.accept(link, {
		type: "response",
		id: sent[0]?.id,
		command: "list_sessions",
		success: true,
		data: { sessions: [{ sessionId: "s1", status: "idle" }] },
	});
	hub.accept(link, {
		type: "question_updated",
		client: "hub",
		question: { questionId: "q1", state: "pending" },
	});
	const duplicateRefused = hub.register("travel-laptop", "duplicate-instance", () => {}) === undefined;
	const cachedOnline = hub.cachedSessions();
	hub.disconnect(link);
	const machinesOffline = hub.machines().map((machine) => ({
		hostId: machine.hostId,
		status: machine.status,
		hasServerInstanceId: typeof machine.serverInstanceId === "string",
	}));
	const cachedOffline = hub.cachedSessions();
	const nextSent: Frame[] = [];
	const reconnect = hub.register("travel-laptop", "next-instance", (frame) => nextSent.push(frame));
	if (reconnect === undefined) throw new Error("source hub refused the reconnect");
	const cachedReconnected = hub.cachedSessions();
	hub.accept(reconnect, {
		type: "question_updated",
		client: "hub",
		question: { questionId: "q1", state: "answered" },
	});
	return {
		initialRequestTypes: sent.slice(0, 2).map((frame) => frame.type),
		duplicateRefused,
		cachedOnline,
		machinesOffline,
		cachedOffline,
		cachedReconnected,
		questionsAfterAnswer: hub.cachedQuestions(),
		eventTypes: events.map((event) => event.type),
		reconnectRequestTypes: nextSent.map((frame) => frame.type),
	};
}

function disconnectedRequest(api: ServerHubApi): Record<string, unknown> {
	const hub = new api.ServerHub("agent-server");
	const link = hub.register("aso", "aso-instance", () => {});
	if (link === undefined) throw new Error("source hub refused the first link");
	const received: Frame[] = [];
	const client = hub.addClient((frame) => received.push(frame));
	hub.forward(client, { id: "c-9", type: "start_session", hostId: "aso", cwd: "/tmp" });
	hub.disconnect(link);
	const canForward = hub.forward(client, { id: "c-10", type: "list_sessions", hostId: "aso" });
	return { responses: received, canForward };
}

function removeClientState(api: ServerHubApi): Record<string, unknown> {
	const hub = new api.ServerHub("agent-server");
	const spokeFrames: Frame[] = [];
	const link = hub.register("travel-laptop", "travel-instance", (frame) => spokeFrames.push(frame));
	if (link === undefined) throw new Error("source hub refused the first link");
	const clientFrames: Frame[] = [];
	const client = hub.addClient((frame) => clientFrames.push(frame));
	hub.forward(client, { id: "c-1", type: "attach_session", hostId: "travel-laptop", sessionId: "s1" });
	const forwarded = spokeFrames.at(-1);
	hub.removeClient(client);
	hub.accept(link, { type: "response", id: forwarded?.id, command: "attach_session", success: true, data: {} });
	return { forwarded, closeFrame: spokeFrames.at(-1), clientFrames };
}

function runRequest(api: ServerHubApi, request: Request): Record<string, unknown> {
	if (request.operation === "routing") return routeFrames(api);
	if (request.operation === "snapshot") return snapshotState(api);
	if (request.operation === "disconnect") return disconnectedRequest(api);
	if (request.operation === "removeClient") return removeClientState(api);
	return {
		delays: [0, 1, 2, 10].map((attempt) => api.reconnectDelay(attempt, () => 1)),
		minimum: api.reconnectDelay(0, () => 0),
	};
}

async function main(): Promise<void> {
	const api = (await import(pathToFileURL(readSourcePath()).href)) as ServerHubApi;
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		const request = JSON.parse(line) as Request;
		process.stdout.write(`${JSON.stringify({ id: request.id, result: runRequest(api, request) })}\n`);
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server hub oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
