import { StringDecoder } from "node:string_decoder";
import { pathToFileURL } from "node:url";

type HeaderPair = [string, string];
type Request = {
	id: number;
	headers?: HeaderPair[] | null;
	text?: string | null;
	errorHeaders?: HeaderPair[] | null;
	errorMessage?: string | null;
};
type RetryAfterApi = {
	getRetryAfterMs(headers: Headers | undefined): number | undefined;
	getRetryAfterMsFromText(text: string | undefined): number | undefined;
	getErrorRetryAfterMs(error: unknown): number | undefined;
};

function normalizeError(error: unknown): { name: string; message: string } {
	if (error instanceof Error) return { name: error.name, message: error.message };
	return { name: "UnknownError", message: String(error) };
}

async function execute(request: Request, api: RetryAfterApi) {
	try {
		const headers = Array.isArray(request.headers) ? new Headers(request.headers) : undefined;
		const errorHeaders = Array.isArray(request.errorHeaders) ? new Headers(request.errorHeaders) : undefined;
		const error = { headers: errorHeaders, message: request.errorMessage ?? undefined };
		return {
			id: request.id,
			ok: true,
			output: {
				headerMs: api.getRetryAfterMs(headers) ?? null,
				textMs: api.getRetryAfterMsFromText(request.text ?? undefined) ?? null,
				errorMs: api.getErrorRetryAfterMs(error) ?? null,
			},
		};
	} catch (error) {
		return { id: request.id, ok: false, error: normalizeError(error) };
	}
}

function serve(api: RetryAfterApi): void {
	const decoder = new StringDecoder("utf8");
	let buffer = "";
	process.stdin.on("data", (chunk: string | Buffer) => {
		buffer += typeof chunk === "string" ? chunk : decoder.write(chunk);
		for (;;) {
			const lineFeed = buffer.indexOf("\n");
			if (lineFeed === -1) return;
			const request = JSON.parse(buffer.slice(0, lineFeed)) as Request;
			buffer = buffer.slice(lineFeed + 1);
			void execute(request, api).then((response) => {
				process.stdout.write(`${JSON.stringify(response)}\n`);
			});
		}
	});
}

async function main(): Promise<void> {
	const modulePath = process.argv[2];
	if (modulePath === undefined) throw new Error("retry-after oracle requires a source module path");
	const api = (await import(pathToFileURL(modulePath).href)) as RetryAfterApi;
	serve(api);
}

void main().catch((error: unknown) => {
	process.stderr.write(`retry-after oracle startup failed: ${normalizeError(error).message}\n`);
	process.exitCode = 1;
});
