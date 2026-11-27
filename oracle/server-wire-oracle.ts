import { Readable } from "node:stream";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type Frame = Record<string, unknown>;
type FrameSink = {
	destroyed: boolean;
	writableLength: number;
	write: (line: string) => boolean;
	destroy: (error?: Error) => void;
};
type ServerWireApi = {
	writeFrame: (sink: FrameSink, frame: unknown) => void;
	readFrames: (
		stream: Readable,
		onFrame: (frame: Frame) => void,
		onInvalid: (line: string) => void,
	) => void;
	serverHostId: () => string;
	socketPath: () => string;
};
type Request = {
	id: string | number;
	operation: "encode" | "decode" | "identity";
	frame?: unknown;
	chunks?: string[];
};

function readSourcePath(): string {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server wire oracle requires a source module path");
	return sourcePath;
}

function encode(api: ServerWireApi, frame: unknown): string {
	let line = "";
	const sink: FrameSink = {
		destroyed: false,
		writableLength: 0,
		write(value) {
			line = value;
			return true;
		},
		destroy() {
			this.destroyed = true;
		},
	};
	api.writeFrame(sink, frame);
	return line;
}

async function decode(api: ServerWireApi, chunks: string[]): Promise<{ frames: Frame[]; invalid: string[] }> {
	const stream = Readable.from(chunks);
	const frames: Frame[] = [];
	const invalid: string[] = [];
	api.readFrames(stream, (frame) => frames.push(frame), (line) => invalid.push(line));
	await new Promise<void>((resolve, reject) => {
		stream.once("end", resolve);
		stream.once("error", reject);
	});
	return { frames, invalid };
}

async function runRequest(api: ServerWireApi, request: Request): Promise<Record<string, unknown>> {
	if (request.operation === "encode") return { id: request.id, line: encode(api, request.frame) };
	if (request.operation === "identity") {
		return { id: request.id, hostId: api.serverHostId(), socketPath: api.socketPath() };
	}
	return { id: request.id, ...(await decode(api, request.chunks ?? [])) };
}

async function main(): Promise<void> {
	const api = (await import(pathToFileURL(readSourcePath()).href)) as ServerWireApi;
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		void runRequest(api, JSON.parse(line) as Request).then((response) => {
			process.stdout.write(`${JSON.stringify(response)}\n`);
		});
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server wire oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
