import { pathToFileURL } from "node:url";

type ProviderDiagnosticsApi = {
	serializeProviderDiagnostic(event: object, model: object, context: object): string | undefined;
};

type Request =
	| { operation: "serialize"; event: object; model: object; context: object }
	| { operation: "parse"; line: string };

async function main(): Promise<void> {
	const sourceModule = process.argv[2];
	const requestJson = process.argv[3];
	if (sourceModule === undefined || requestJson === undefined) {
		throw new Error("provider diagnostics oracle requires a source module and request");
	}

	const api = (await import(pathToFileURL(sourceModule).href)) as ProviderDiagnosticsApi;
	const request = JSON.parse(requestJson) as Request;
	const result =
		request.operation === "serialize"
			? (api.serializeProviderDiagnostic(request.event, request.model, request.context) ?? null)
			: JSON.parse(request.line);
	process.stdout.write(JSON.stringify(result));
}

void main().catch((error: unknown) => {
	const message = error instanceof Error ? error.message : String(error);
	process.stderr.write(`provider diagnostics oracle failed: ${message}\n`);
	process.exitCode = 1;
});
