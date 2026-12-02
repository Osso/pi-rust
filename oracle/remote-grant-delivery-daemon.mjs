import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const workerReads = new Set(["get_state", "get_messages", "get_agents"]);

async function runInertWorker() {
	for await (const line of createInterface({ input: process.stdin })) {
		const { id, type } = JSON.parse(line);
		if (!workerReads.has(type)) throw new Error("Unexpected command to the grant fixture worker");
		const data = type === "get_state" ? { sessionId: process.env.PI_SERVER_WORKER_TEST_SESSION_ID } : {};
		console.log(JSON.stringify({ type: "response", id, command: type, success: true, data }));
	}
}

const sourceOrWorkerMode = process.argv[2];
if (sourceOrWorkerMode === "--mode") {
	await runInertWorker();
} else {
	if (!sourceOrWorkerMode) throw new Error("Remote grant delivery oracle requires a source module path");
	const { runServer } = await import(pathToFileURL(sourceOrWorkerMode).href);
	await runServer();
}
