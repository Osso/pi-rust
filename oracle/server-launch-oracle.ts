import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type ServerLaunchApi = {
	workerLaunchPrefix: (isBunBinary: boolean, argv: string[], execArgv: string[]) => string[];
	removeStaleSocket: (path: string) => Promise<void>;
};
type Request = {
	id: number;
	operation: "prefix" | "remove";
	isBunBinary?: boolean;
	argv?: string[];
	execArgv?: string[];
	path?: string;
};

function readSourcePath(): string {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server launch oracle requires a source module path");
	return sourcePath;
}

function errorMessage(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

async function runRequest(api: ServerLaunchApi, request: Request): Promise<Record<string, unknown>> {
	if (request.operation === "prefix") {
		try {
			return {
				id: request.id,
				prefix: api.workerLaunchPrefix(request.isBunBinary === true, request.argv ?? [], request.execArgv ?? []),
			};
		} catch (error) {
			return { id: request.id, error: errorMessage(error) };
		}
	}

	const path = request.path ?? "";
	try {
		await api.removeStaleSocket(path);
		return { id: request.id, ok: true, exists: existsSync(path) };
	} catch (error) {
		return { id: request.id, ok: false, error: errorMessage(error), exists: existsSync(path) };
	}
}

async function main(): Promise<void> {
	const api = (await import(pathToFileURL(readSourcePath()).href)) as ServerLaunchApi;
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		void runRequest(api, JSON.parse(line) as Request).then((response) => {
			process.stdout.write(`${JSON.stringify(response)}\n`);
		});
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server launch oracle failed: ${errorMessage(error)}\n`);
	process.exitCode = 1;
});
