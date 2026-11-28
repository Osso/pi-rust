import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type AgentRow = { sessionPath: string; id: string; data: unknown };

async function main() {
	const url = pathToFileURL(process.argv[2]);
	const { readActiveSessionAgents } = await import(url.href);
	const { withControlDb } = await import(new URL("../core/session-control-db/connection.ts", url).href);
	for await (const line of createInterface({ input: process.stdin })) {
		const request = JSON.parse(line);
		if (request.write) {
			withControlDb(request.db, (db) => {
				const stmt = db.prepare("INSERT OR REPLACE INTO multi_agent_agents(session_path, agent_id, data, updated_at) VALUES (?, ?, ?, ?)");
				for (const row of request.write as AgentRow[])
					stmt.run(row.sessionPath, row.id, JSON.stringify(row.data), new Date().toISOString());
			});
		}
		const summaries = readActiveSessionAgents(request.db, request.paths);
		process.stdout.write(`${JSON.stringify({ summaries: [...summaries] })}\n`);
	}
}

void main().catch((error) => {
	console.error(error);
	process.exitCode = 1;
});
