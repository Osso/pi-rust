import { createHash } from "node:crypto";
import fs from "node:fs";
import {
	existsSync,
	readdirSync,
	readFileSync,
	statSync,
	unlinkSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import {
	requireCases,
	runOracle,
} from "./coding-agent-utils-oracle-support.ts";

type Input = {
	chunks: number[][];
	reenter?: boolean;
	error?: string;
	chunkError?: string;
	env?: Record<string, string>;
	fault?: string;
	expectFile?: boolean;
	late?: boolean;
};
type Result = { output: string; fullOutputPath?: string };
type Api = {
	executeBashWithOperations(
		command: string,
		cwd: string,
		operations: unknown,
		options: unknown,
	): Promise<Result>;
};
type SnapshotOptions = {
	expectFile: boolean | undefined;
	discoverUnreturnedFile: boolean;
	fileBytesAtCompletion: number;
	caseIndex: number;
};
const environmentKeys = ["TMPDIR", "TMP", "TEMP", "PI_BASH_SPILL_FAIL"];
const SPILL_WAIT_TIMEOUT_MS = 3000;
const SPILL_POLL_INTERVAL_MS = 5;
const describe = (text: string) => ({
	length: text.length,
	digest: createHash("sha256").update(text).digest("hex"),
});
const spillNames = (directory: string) =>
	existsSync(directory)
		? readdirSync(directory).filter((name) =>
				/^pi-bash-[0-9a-f]{16}\.log$/.test(name),
			)
		: [];
// Node 26's stream close path bypasses the fixture's interposed close symbols.
function installSpillCloseFailureHook(): void {
	const prototype = fs.WriteStream.prototype;
	const originalDestroy = prototype._destroy;
	prototype._destroy = function (error, callback) {
		const isSpillWriter = String(this.path).includes("pi-bash-");
		const injectCloseFailure =
			process.env.PI_BASH_SPILL_FAIL === "close" && isSpillWriter;
		originalDestroy.call(this, error, (closeError) => {
			if (closeError || !injectCloseFailure) {
				callback(closeError);
				return;
			}
			callback(Object.assign(new Error("injected spill close failure"), { code: "EIO" }));
		});
	};
}
installSpillCloseFailureHook();

async function waitForFile(path: string, size: number): Promise<void> {
	const deadline = Date.now() + SPILL_WAIT_TIMEOUT_MS;
	while (!existsSync(path) || statSync(path).size !== size) {
		if (Date.now() >= deadline)
			throw new Error(`spill bytes did not finish: ${path}`);
		await new Promise((resolve) => setTimeout(resolve, SPILL_POLL_INTERVAL_MS));
	}
}
function listNewSpillFiles(before: Set<string>): string[] {
	return spillNames(tmpdir()).filter((name) => !before.has(name));
}

async function waitForExpectedSpill(before: Set<string>, caseIndex: number): Promise<string[]> {
	let names = listNewSpillFiles(before);
	const deadline = Date.now() + SPILL_WAIT_TIMEOUT_MS;
	while (names.length !== 1) {
		if (Date.now() >= deadline) {
			throw new Error(
				`case ${caseIndex}: expected one spill file in ${tmpdir()}; found ${names.join(",")}`,
			);
		}
		await new Promise((resolve) => setTimeout(resolve, SPILL_POLL_INTERVAL_MS));
		names = listNewSpillFiles(before);
	}
	return names;
}

async function describeSpillFile(path: string, expectedBytes: number): Promise<unknown> {
	await waitForFile(path, expectedBytes);
	const bytes = readFileSync(path);
	return {
		size: bytes.length,
		digest: createHash("sha256").update(bytes).digest("hex"),
		mode: statSync(path).mode & 0o777,
		directory: dirname(path),
		randomName: /^pi-bash-[0-9a-f]{16}\.log$/.test(basename(path)),
	};
}

async function snapshotSpill(
	result: unknown,
	chunks: string[],
	before: Set<string>,
	options: SnapshotOptions,
): Promise<unknown> {
	const names = options.expectFile ? await waitForExpectedSpill(before, options.caseIndex) : listNewSpillFiles(before);
	const valueResult = result as { value?: { fullOutputPath?: string } };
	const discoveredPath =
		options.discoverUnreturnedFile && names.length === 1 ? join(tmpdir(), names[0]) : undefined;
	const path = valueResult.value?.fullOutputPath ?? discoveredPath;
	const fullFile = path ? await describeSpillFile(path, options.fileBytesAtCompletion) : undefined;
	return { result, chunks: chunks.map(describe), fullFile };
}
async function runCase(api: Api, input: Input, caseIndex: number): Promise<unknown> {
	const before = new Set(spillNames(tmpdir()));
	const chunks: string[] = [];
	let onData: (data: Buffer) => void = () => {
		throw new Error("operation has not started");
	};
	let reentered = false;
	try {
		let result: unknown;
		try {
			const value = await api.executeBashWithOperations(
				"spill",
				"/cwd",
				{
					exec: async (
						_command: string,
						_cwd: string,
						options: { onData(data: Buffer): void },
					) => {
						onData = options.onData;
						for (const bytes of input.chunks) onData(Buffer.from(bytes));
						if (input.error) throw new Error(input.error);
						return { exitCode: 0 };
					},
				},
				{
					onChunk: (text: string) => {
						chunks.push(text);
						if (input.reenter && !reentered) {
							reentered = true;
							onData(Buffer.from("nested"));
						}
						if (input.chunkError !== undefined)
							throw new Error(input.chunkError);
					},
				},
			);
			result = {
				ok: true,
				value: { ...value, output: describe(value.output) },
			};
		} catch (error) {
			if (!(error instanceof Error)) throw error;
			result = { ok: false, error: error.message };
		}
		const fileBytesAtCompletion = Buffer.byteLength(chunks.join(""));
		if (input.late) onData(Buffer.from("late"));
		return await snapshotSpill(result, chunks, before, {
			expectFile: input.expectFile,
			discoverUnreturnedFile: input.fault === undefined,
			fileBytesAtCompletion,
			caseIndex,
		});
	} finally {
		delete process.env.PI_BASH_SPILL_FAIL;
		for (const name of spillNames(tmpdir()).filter((name) => !before.has(name)))
			unlinkSync(join(tmpdir(), name));
	}
}
void runOracle(async (module, request) => {
	const output = [];
	for (const [index, value] of requireCases(request).entries()) {
		const input = value as Input;
		const previous = environmentKeys.map((key) => process.env[key]);
		try {
			if (input.env) {
				for (const key of ["TMPDIR", "TMP", "TEMP"]) delete process.env[key];
				Object.assign(process.env, input.env);
			}
			if (input.fault && input.fault !== "open")
				process.env.PI_BASH_SPILL_FAIL = input.fault;
			output.push(await runCase(module as Api, input, index));
		} finally {
			for (const [index, key] of environmentKeys.entries()) {
				if (previous[index] === undefined) delete process.env[key];
				else process.env[key] = previous[index];
			}
		}
	}
	return output;
}).catch((error: unknown) => {
	process.stderr.write(`bash executor spill oracle failed: ${String(error)}\n`);
	process.exitCode = 1;
});
