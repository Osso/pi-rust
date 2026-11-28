import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

type ServerDaemonApi = {
	defaultHubCommand: (hub: string) => string[];
	handleServerCommand: (args: string[]) => Promise<boolean>;
};

type Request = {
	id: number;
	hub?: string;
	operation?: "server-command";
	args?: string[];
};

async function runRequest(api: ServerDaemonApi, request: Request): Promise<Record<string, unknown>> {
	if (request.operation !== "server-command") {
		return { id: request.id, command: api.defaultHubCommand(request.hub ?? "") };
	}
	const errors: string[] = [];
	const originalError = console.error;
	const previousExitCode = process.exitCode;
	try {
		console.error = (...values: unknown[]) => errors.push(values.map(String).join(" "));
		process.exitCode = undefined;
		const handled = await api.handleServerCommand(request.args ?? []);
		return { id: request.id, handled, exitCode: process.exitCode ?? null, errors };
	} finally {
		console.error = originalError;
		process.exitCode = previousExitCode;
	}
}

async function main(): Promise<void> {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server daemon oracle requires a source module path");
	const daemon = await import(pathToFileURL(sourcePath).href);
	const wire = await import(pathToFileURL(join(dirname(sourcePath), "server-wire.ts")).href);
	const api: ServerDaemonApi = { handleServerCommand: daemon.handleServerCommand, defaultHubCommand: wire.defaultHubCommand };
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		const request = JSON.parse(line) as Request;
		void runRequest(api, request).then((result) => {
			process.stdout.write(`${JSON.stringify(result)}\n`);
		});
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server daemon oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
