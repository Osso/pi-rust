import fs, { existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { join } from "node:path";
import {
	requireCases,
	runOracle,
} from "./coding-agent-utils-oracle-support.ts";

type Api = {
	writeDetachedBashActivation(path: string, identity: unknown): void;
};

const BAD_FILE_DESCRIPTOR_ERRNO = -9;

function snapshot(path: string): unknown {
	if (!existsSync(path)) return null;
	const status = statSync(path);
	return status.isDirectory()
		? { directory: true }
		: { bytes: readFileSync(path).toString("hex"), mode: status.mode & 0o777 };
}

function withInjectedCloseFailure<T>(targetPath: string, operation: () => T): T {
	const originalCloseSync = fs.closeSync;
	fs.closeSync = (descriptor) => {
		const descriptorPath = fs.readlinkSync(`/proc/self/fd/${descriptor}`);
		if (descriptorPath !== targetPath) return originalCloseSync(descriptor);

		originalCloseSync(descriptor);
		throw Object.assign(new Error("EBADF: bad file descriptor, close"), {
			code: "EBADF",
			errno: BAD_FILE_DESCRIPTOR_ERRNO,
			syscall: "close",
		});
	};
	try {
		syncBuiltinESMExports();
		return operation();
	} finally {
		fs.closeSync = originalCloseSync;
		syncBuiltinESMExports();
	}
}
void runOracle(async (api, request) => {
	const records = [];
	for (const [index, value] of requireCases(request).entries()) {
		const mode = value as string;
		const directory = join(String(request.root), `source-${index}`);
		mkdirSync(directory);
		const path = join(directory, "activation.json");
		if (mode === "open-directory") mkdirSync(`${path}.tmp`);
		const dirFault = mode.startsWith("dir-");
		process.env.PI_BASH_SPILL_PATH = directory;
		if (dirFault) process.env.PI_BASH_SPILL_EXACT = "1";
		else delete process.env.PI_BASH_SPILL_EXACT;
		if (mode === "success" || mode === "open-directory")
			delete process.env.PI_BASH_SPILL_FAIL;
		else process.env.PI_BASH_SPILL_FAIL = dirFault ? mode.slice(4) : mode;
		let result: unknown;
		const writeActivation = () => (api as Api).writeDetachedBashActivation(path, request.identity);
		try {
			if (mode.includes("close")) {
				withInjectedCloseFailure(dirFault ? directory : `${path}.tmp`, writeActivation);
			} else {
				writeActivation();
			}
			result = { ok: true };
		} catch (error) {
			if (!(error instanceof Error)) throw error;
			result = { ok: false, error: error.message };
		}
		delete process.env.PI_BASH_SPILL_FAIL;
		records.push({
			result,
			temporary: snapshot(`${path}.tmp`),
			final: snapshot(path),
		});
	}
	return records;
}).catch((error: unknown) => {
	console.error(error);
	process.exitCode = 1;
});
