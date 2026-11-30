import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type Frame = Record<string, unknown>;
type HubClient = { id: string };
type HubLink = { hostId: string };
type MachineLoad = { cpu: number; memory: number };
type ServerHub = {
	hostId: string;
	addListener: (listener: (frame: Frame) => void) => void;
	addClient: (send: (frame: Frame) => void) => HubClient;
	register: (
		hostId: string,
		serverInstanceId: string,
		write: (frame: Frame) => void,
		home?: string,
	) => HubLink | undefined;
	forward: (client: HubClient, frame: Frame) => boolean;
	accept: (link: HubLink, frame: Frame) => void;
	disconnect: (link: HubLink) => void;
	setLoad: (link: HubLink, load: MachineLoad) => void;
	removeClient: (client: HubClient) => void;
	machines: () => Frame[];
	cachedSessions: () => Frame[];
	cachedQuestions: () => Frame[];
};
type ServerHubApi = {
	ServerHub: new (hostId?: string) => ServerHub;
	reconnectDelay: (attempt: number, random?: () => number) => number;
};
type Request = {
	id: number;
	operation:
		| "routing"
		| "snapshot"
		| "listResponses"
		| "sessionEvents"
		| "disconnect"
		| "removeClient"
		| "delay";
};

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

function forwardListRequest(
	hub: ServerHub,
	client: HubClient,
	sent: Frame[],
	requestId: string,
	command: "list_sessions" | "list_questions",
): Frame | undefined {
	if (!hub.forward(client, { id: requestId, type: command, hostId: "travel-laptop" })) {
		throw new Error(`source hub refused ${command}`);
	}
	return sent.at(-1);
}

function acceptListResponse(
	hub: ServerHub,
	link: HubLink,
	request: Frame | undefined,
	command: "list_sessions" | "list_questions",
	data: Frame,
): void {
	hub.accept(link, { type: "response", id: request?.id, command, success: true, data });
}

function listResponsesState(api: ServerHubApi): Record<string, unknown> {
	const hub = new api.ServerHub("agent-server");
	const sent: Frame[] = [];
	const link = hub.register("travel-laptop", "travel-instance", (frame) => sent.push(frame));
	if (link === undefined) throw new Error("source hub refused the first link");
	const received: Frame[] = [];
	const client = hub.addClient((frame) => received.push(frame));
	const sessionsRequest = forwardListRequest(hub, client, sent, "client-sessions", "list_sessions");
	const questionsRequest = forwardListRequest(hub, client, sent, "client-questions", "list_questions");
	acceptListResponse(hub, link, sessionsRequest, "list_sessions", {
		sessions: [{ sessionId: "s1", status: "idle" }],
	});
	acceptListResponse(hub, link, questionsRequest, "list_questions", {
		questions: [{ questionId: "q1", state: "pending" }],
	});
	return { forwarded: sent.slice(2), received };
}

function sessionEventsState(api: ServerHubApi): Record<string, unknown> {
	const hub = new api.ServerHub("agent-server");
	const events: Frame[] = [];
	hub.addListener((frame) => events.push(frame));
	const link = hub.register("travel-laptop", "travel-instance", () => {});
	if (link === undefined) throw new Error("source hub refused the first link");
	hub.accept(link, {
		type: "session_updated",
		client: "hub",
		session: { sessionId: "s1", status: "running" },
	});
	hub.accept(link, {
		type: "session_updated",
		client: "hub",
		session: { sessionId: "s2", status: "idle" },
	});
	hub.accept(link, { type: "session_removed", client: "hub", sessionId: "s1" });
	return { sessions: hub.cachedSessions(), events: events.slice(1) };
}

function snapshotState(api: ServerHubApi): Record<string, unknown> {
	const hub = new api.ServerHub("agent-server");
	const events: Frame[] = [];
	hub.addListener((frame) => events.push(frame));
	const sent: Frame[] = [];
	const link = hub.register("travel-laptop", "travel-instance", (frame) => sent.push(frame), "/spoke/home");
	if (link === undefined) throw new Error("source hub refused the first link");
	hub.setLoad(link, { cpu: 13, memory: 47 });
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
	const machinesOnline = hub.machines().map((machine) => ({
		hostId: machine.hostId,
		status: machine.status,
		hasServerInstanceId: typeof machine.serverInstanceId === "string",
		home: machine.home,
		hasLoad: machine.load !== undefined,
		...(machine.hostId === "travel-laptop" ? { load: machine.load } : {}),
	}));
	hub.disconnect(link);
	const machinesOffline = hub.machines().map((machine) => ({
		hostId: machine.hostId,
		status: machine.status,
		hasServerInstanceId: typeof machine.serverInstanceId === "string",
		home: machine.home,
		hasLoad: machine.load !== undefined,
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
		machinesOnline,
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
	if (request.operation === "listResponses") return listResponsesState(api);
	if (request.operation === "sessionEvents") return sessionEventsState(api);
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
