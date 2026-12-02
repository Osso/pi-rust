import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";

const workerReads = new Set(["get_state", "get_messages", "get_agents"]);

async function runInertWorker() {
	for await (const line of createInterface({ input: process.stdin })) {
		const { id, type } = JSON.parse(line);
		if (!workerReads.has(type)) throw new Error("Unexpected command to the grant fixture worker");
		const data = type === "get_state" ? { sessionId: process.env.PI_SERVER_WORKER_TEST_SESSION_ID } : {};
		console.log(JSON.stringify({ type: "response", id, command: type, success: true, data }));
	}
}

if (process.argv[2] === "--mode") {
	await runInertWorker();
} else {
	const module = selectApprovedModule(
		undefined,
		"packages/coding-agent/src/cli/server-daemon.ts",
		"77cc3aa7991052cf2c65bff8a839d1aff8e12991",
	);
	const { runServer } = await import(pathToFileURL(module).href);
	await runServer();
}
