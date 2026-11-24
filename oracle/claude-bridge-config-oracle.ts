import readline from "node:readline";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

type Request = {
	id: number;
	op: "writeNotice" | "load";
	agentDir: string;
	cwd?: string;
	global?: string;
	project?: string;
	initial?: string;
};

type ConfigApi = {
	markStartupNoticeShown(): string;
	loadConfig(cwd: string): unknown;
};

function writeNotice(request: Request, api: ConfigApi): unknown {
	process.env.PI_CODING_AGENT_DIR = request.agentDir;
	const path = join(request.agentDir, "claude-bridge.json");
	if (request.initial !== undefined) {
		mkdirSync(dirname(path), { recursive: true });
		writeFileSync(path, request.initial, "utf8");
	}
	const written = api.markStartupNoticeShown();
	const content = readFileSync(written, "utf8");
	const date = (JSON.parse(content) as { startupNoticeShown: string }).startupNoticeShown;
	return { path: written, content, date };
}

function loadConfig(request: Request, api: ConfigApi): unknown {
	process.env.PI_CODING_AGENT_DIR = request.agentDir;
	const cwd = request.cwd;
	if (!cwd) throw new Error("load requires cwd");
	const globalPath = join(request.agentDir, "claude-bridge.json");
	const projectPath = join(cwd, ".pi", "claude-bridge.json");
	for (const [path, content] of [[globalPath, request.global], [projectPath, request.project]] as const) {
		if (content === undefined) continue;
		mkdirSync(dirname(path), { recursive: true });
		writeFileSync(path, content, "utf8");
	}
	return api.loadConfig(cwd);
}

async function main(): Promise<void> {
	const moduleDir = process.argv[2];
	if (!moduleDir) throw new Error("Usage: claude-bridge-config-oracle.ts <bridge-src-dir>");
	const api = (await import(pathToFileURL(join(moduleDir, "config.ts")).href)) as ConfigApi;
	const input = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
	for await (const line of input) {
		const request = JSON.parse(line) as Request;
		try {
			const result = request.op === "writeNotice"
				? writeNotice(request, api)
				: loadConfig(request, api);
			process.stdout.write(`${JSON.stringify({ id: request.id, ok: true, result })}\n`);
		} catch (error) {
			process.stdout.write(
				`${JSON.stringify({ id: request.id, ok: false, error: error instanceof Error ? error.message : String(error) })}\n`,
			);
		}
	}
}

void main().catch((error: unknown) => {
	process.stderr.write(`${error instanceof Error ? error.stack : String(error)}\n`);
	process.exitCode = 1;
});
