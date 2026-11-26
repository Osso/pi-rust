import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { pathToFileURL } from "node:url";

const BAD_FILE_DESCRIPTOR_ERRNO = -9;
const PROC_FD_DIRECTORY = "/proc/self/fd";
const ERROR_EVENT_SETTLE_DELAY_MS = 100;

function injectWriteStreamCloseFailure(targetPath: string): void {
	const originalClose = fs.close;
	fs.close = (descriptor, callback) => {
		const descriptorPath = fs.readlinkSync(`${PROC_FD_DIRECTORY}/${descriptor}`);
		if (!descriptorPath.includes(targetPath)) return originalClose(descriptor, callback);

		originalClose(descriptor, (error) => {
			if (error) return callback(error);
			const closeError = Object.assign(new Error("EBADF: bad file descriptor, close"), {
				code: "EBADF",
				errno: BAD_FILE_DESCRIPTOR_ERRNO,
				syscall: "close",
			});
			callback(closeError);
		});
	};
	syncBuiltinESMExports();
}

function emit(event: string, error?: unknown): void {
	const system =
		error instanceof Error ? (error as NodeJS.ErrnoException) : undefined;
	const details = system
		? {
				name: system.name,
				message: system.message,
				code: system.code,
				errno: system.errno,
				syscall: system.syscall,
				path: system.path,
			}
		: undefined;
	process.stdout.write(`${JSON.stringify({ event, error: details })}\n`);
}

function emitSnapshot(snapshot: unknown): void {
	process.stdout.write(`${JSON.stringify({ event: "snapshot", snapshot })}\n`);
}

process.once("uncaughtException", (error) => {
	emit("uncaught", error);
	process.exitCode = 1;
});

const fault = process.env.PI_ACC_FAULT ?? "open";
if (fault === "close") {
	injectWriteStreamCloseFailure(process.env.PI_BASH_SPILL_PATH ?? "/pi-acc");
}

const source = (await import(pathToFileURL(process.argv[2]).href)) as {
	OutputAccumulator: new (options: {
		maxBytes: number;
		tempFilePrefix: string;
	}) => {
		append(data: Buffer): void;
		finish(): void;
		closeTempFile(): Promise<void>;
		snapshot(): {
			content: string;
			truncation: unknown;
			fullOutputPath?: string;
			fullOutputError?: string;
		};
	};
};
const accumulator = new source.OutputAccumulator({
	maxBytes: fault === "replay-write" ? 4 : 1,
	tempFilePrefix: fault === "open" ? "missing/pi-acc" : "pi-acc",
});
emit("append-start");
if (fault === "replay-write") accumulator.append(Buffer.from("ab"));
accumulator.append(Buffer.from("payload"));
emit("append-returned");
accumulator.finish();
if (process.env.PI_ACC_CLOSE === "1") {
	emit("close-start");
	try {
		await accumulator.closeTempFile();
		emit("close-resolved");
		if (fault === "close") {
			await accumulator.closeTempFile();
			emit("second-close-resolved");
		}
	} catch (error) {
		emit("close-rejected", error);
	}
}
await new Promise<void>((resolve) => setTimeout(resolve, ERROR_EVENT_SETTLE_DELAY_MS));
emitSnapshot(accumulator.snapshot());
