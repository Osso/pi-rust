import { once } from "node:events";
import { type Server, type Socket, createServer } from "node:net";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";

const PIN = "77cc3aa7991052cf2c65bff8a839d1aff8e12991";
if (process.env.PI_APPROVED_DELTA !== "1") throw new Error("This oracle requires the exact approved delta");

function importLocked(module: string) {
	return import(pathToFileURL(selectApprovedModule(process.argv[2], module, PIN)).href);
}

const [{ runRemoteTool, stopRemoteToolSessions }, { serverHostId, socketPath, readFrames, writeFrame }] =
	await Promise.all([
		importLocked("packages/coding-agent/extensions/agents-core/src/remote-host.ts"),
		importLocked("packages/coding-agent/src/cli/server-wire.ts"),
	]);

function requirePrivateSocket(): void {
	const dir = process.env.PI_CODING_AGENT_DIR;
	if (!dir) throw new Error("Expected a private agent directory");
	const state = dirname(dir);
	const isPrivate = dir === join(state, "agent")
		&& process.env.HOME === join(state, "home")
		&& socketPath() === join(state, "run/pi/server.sock");
	if (!isPrivate) throw new Error("Expected the test runner's private grant directory and socket");
}
requirePrivateSocket();

const sockets = new Map<Socket, string[]>();
let server: Server | undefined;

type Frame = Record<string, unknown>;
type ToolCommand = { type: "call_tool"; toolName: string; params: { text: string } };

function replyData(frame: Frame) {
	switch (frame.type) {
		case "hello":
		case "stop_session": return {};
		case "start_session": return { session: { sessionId: "inert-worker", runtimeInstanceId: "inert-start" } };
		case "attach_session": return { runtimeInstanceId: "inert-attached" };
		case "session_rpc": return { response: replyToTool(frame.command as ToolCommand) };
		default: throw new Error("Unexpected command on inert peer");
	}
}

function replyToTool(command: ToolCommand) {
	if (command.type !== "call_tool" || command.toolName !== "inert_fixture") {
		throw new Error("Unexpected tool on inert peer");
	}
	const { text } = command.params;
	if (text === "inert-refusal") return { success: false, error: "fixture refusal" };
	return { success: true, data: { result: { content: [{ type: "text", text }] } } };
}

function acceptSocket(socket: Socket): void {
	const chunks: string[] = [];
	sockets.set(socket, chunks);
	readFrames(socket, (frame: Frame) => {
		const data = replyData(frame);
		writeFrame(socket, { type: "response", id: frame.id, command: frame.type, success: true, data });
	}, () => socket.destroy(new Error("Invalid frame on inert peer")));
	socket.on("data", (chunk: string) => chunks.push(chunk));
}

async function listen(): Promise<true> {
	server = createServer(acceptSocket).listen(socketPath());
	await once(server, "listening");
	return true;
}

async function closePeer(): Promise<string[]> {
	if (!server) throw new Error("Inert peer did not listen");
	for (const socket of sockets.keys()) socket.destroy();
	const closed = once(server, "close");
	server.close();
	await closed;
	return [...sockets.values()].map((chunks) => chunks.join(""));
}

type Call = { op: "call"; sessionId: string; host: string; cwd: string; tool: string; params: { text: string } };
type Probe = Call | { op: "stop" | "listen" | "close" };

async function callTool(request: Call) {
	const context = {
		sessionManager: { getSessionId: () => request.sessionId },
		settingsManager: { getMergedSettings: () => ({ server: { hub: serverHostId(), hubCommand: [] } }) },
	};
	try {
		const result = await runRemoteTool(context, request.host, request.cwd, request.tool, request.params);
		return { result };
	} catch (error) {
		if (!(error instanceof Error)) throw error;
		return { error: error.message };
	}
}

async function probe(request: Probe) {
	switch (request.op) {
		case "call": return callTool(request);
		case "listen": return listen();
		case "close": return closePeer();
		case "stop":
			await stopRemoteToolSessions();
			return true;
	}
}

for await (const line of createInterface({ input: process.stdin })) {
	const result = await probe(JSON.parse(line) as Probe);
	console.log(JSON.stringify(result));
}
