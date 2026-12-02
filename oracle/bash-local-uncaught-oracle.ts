import { mkdirSync, rmSync, unlinkSync } from "node:fs";
import { join } from "node:path";
import { requireCases, runOracle } from "./coding-agent-utils-oracle-support.ts";

const OBSERVATION_TIMEOUT_MS = 3_000;
const DURABLE_MARKER = "__PI_BASH_DURABLE_READY__";
const DURABLE_MARKER_BYTES = Buffer.from(DURABLE_MARKER);

type Api = { createLocalBashOperations(): { exec(command: string, cwd: string, options: unknown): Promise<unknown> } };

function fixtureCommand(mode: string, outputPath: string): string {
	switch (mode) {
		case "detachpoll":
			// Bound the child even if the oracle exits before it can clean up.
			return `printf '%s' '${DURABLE_MARKER}'; exec sleep ${OBSERVATION_TIMEOUT_MS / 1_000}`;
		case "poll":
			return `rm '${outputPath}'; sleep 1.3`;
		case "prepoll":
			return "sleep 1.3";
		default:
			return `printf '${process.env.PI_GREP_READ_FAILURE_MARKER}' ${mode === "stderr" ? ">&2" : ""}`;
	}
}

function abortAfterDurableMarker(outputPath: string, controller: AbortController): (chunk: Buffer) => void {
	return chunk => {
		if (!chunk.equals(DURABLE_MARKER_BYTES)) return;
		unlinkSync(outputPath);
		controller.abort();
	};
}

async function observeExecution(api: Api, mode: string, cwd: string, directory: string): Promise<unknown> {
	let onUncaught: (error: Error & { code?: string; errno?: number; syscall?: string; path?: string }) => void = () => {};
	let timeout: NodeJS.Timeout | undefined;
	const stopChild = mode === "detachpoll" ? new AbortController() : undefined;
	const observed = new Promise(resolve => {
		onUncaught = error => resolve({ uncaught: { name: error.name, message: error.message, ...(error.code === undefined ? {} : { code: error.code }), ...(error.errno === undefined ? {} : { errno: error.errno }), ...(error.syscall === undefined ? {} : { syscall: error.syscall }), ...(error.path === undefined ? {} : { path: error.path }) }, constructor: error.constructor.name, string: String(error) });
		process.once("uncaughtException", onUncaught);
		timeout = setTimeout(() => resolve({ oracleTimeout: true }), OBSERVATION_TIMEOUT_MS);
		const durable = mode === "poll" || mode === "prepoll" || mode === "detachpoll";
		const outputPath = join(directory, "output.log");
		const controller = new AbortController();
		if (mode === "prepoll") {
			controller.abort();
			process.env.PI_BASH_FAIL_OPEN_PATH = outputPath;
		}
		const onData = mode === "detachpoll" ? abortAfterDurableMarker(outputPath, controller) : () => {};
		const detach = durable ? { artifacts: { directory, outputPath }, signal: controller.signal } : undefined;
		void api.createLocalBashOperations().exec(fixtureCommand(mode, outputPath), cwd, {
			onData, signal: stopChild?.signal, detach,
		}).then(value => resolve({ ok: true, value }), error => resolve({ ok: false, error: error.message }));
	});
	return observed.finally(() => {
		stopChild?.abort();
		process.removeListener("uncaughtException", onUncaught);
		if (timeout) clearTimeout(timeout);
	});
}
void runOracle(async (module, request) => {
	const output = [];
	const cwd = String(request.cwd);
	for (const value of requireCases(request)) {
		const mode = String(value);
		const directory = join(cwd, `uncaught-${mode}`);
		if (mode === "poll" || mode === "prepoll" || mode === "detachpoll") mkdirSync(directory);
		try { output.push(await observeExecution(module as Api, mode, cwd, directory)); }
		finally { rmSync(directory, { recursive: true, force: true }); }
	}
	return output;
}).catch((error: unknown) => {
	process.stderr.write(`bash uncaught oracle failed: ${String(error)}\n`);
	process.exitCode = 1;
});
