import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type Profile = { home: string; name: string };
type CredentialEvent = "prepare" | "prepared" | "persist" | "persisted" | "settled";
type AuthEvent = { event: CredentialEvent; source?: "named" | "isolated" | "active" };
type AuthModule = {
	recordCredentialTrace(profile: Profile, event: CredentialEvent, source?: AuthEvent["source"]): void;
	recordAuthFailure(profile: Profile | undefined, text: string | undefined): void;
	createAuthStderrRecorder(profile: Profile): (data: string) => void;
};
type CliDebugOptions = { debug?: boolean; debugFile?: string; stderr?: (data: string) => void };
type DiagnosticsModule = {
	debug(...args: unknown[]): void;
	makeCliDebugOptions(tag: string, profile?: Profile): CliDebugOptions;
	diagDump(label: string, data: Record<string, unknown>): void;
};
type BaseRequest = { id: string; agentDir: string; profile: Profile };
type AuthRequest = BaseRequest & {
	kind: "auth";
	events: AuthEvent[];
	failures: string[];
	stderrChunks: string[];
};
type DiagnosticsRequest = BaseRequest & {
	kind: "diagnostics";
	debug: boolean;
	message: string;
	label: string;
	data: Record<string, unknown>;
	tag: string;
	stderrChunks: string[];
};
type Request = AuthRequest | DiagnosticsRequest;

function readText(path: string): string {
	return existsSync(path) ? readFileSync(path, "utf8") : "";
}

function executeAuth(request: AuthRequest, auth: AuthModule): Record<string, string> {
	for (const { event, source } of request.events) auth.recordCredentialTrace(request.profile, event, source);
	for (const failure of request.failures) auth.recordAuthFailure(request.profile, failure);
	const recordStderr = auth.createAuthStderrRecorder(request.profile);
	for (const chunk of request.stderrChunks) recordStderr(chunk);
	return { authLog: readText(join(request.agentDir, "claude-bridge-auth.jsonl")) };
}

function executeDiagnostics(request: DiagnosticsRequest, diagnostics: DiagnosticsModule): Record<string, unknown> {
	diagnostics.debug(request.message);
	diagnostics.diagDump(request.label, request.data);
	const options = diagnostics.makeCliDebugOptions(request.tag, request.profile);
	for (const chunk of request.stderrChunks) options.stderr?.(chunk);
	const authLog = readText(join(request.agentDir, "claude-bridge-auth.jsonl"));
	const debugLog = readText(join(request.agentDir, "claude-bridge.log"));
	const diagLog = readText(join(request.agentDir, "claude-bridge-diag.log"));
	return { options: { debug: options.debug, debugFile: options.debugFile }, authLog, debugLog, diagLog };
}

async function main(): Promise<void> {
	const sourceDir = process.argv[2];
	if (!sourceDir) throw new Error("Usage: claude-bridge-logging-oracle.ts <bridge-src-dir>");
	const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
	for await (const line of input) {
		const request = JSON.parse(line) as Request;
		process.env.PI_CODING_AGENT_DIR = request.agentDir;
		process.env.CLAUDE_BRIDGE_DEBUG = request.kind === "diagnostics" && request.debug ? "1" : "0";
		delete process.env.CLAUDE_BRIDGE_DEBUG_PATH;
		const authUrl = pathToFileURL(join(sourceDir, "auth-trace.ts")).href;
		const diagnosticsUrl = pathToFileURL(join(sourceDir, "diagnostics.ts")).href;
		const auth = (await import(authUrl)) as AuthModule;
		const diagnostics = (await import(diagnosticsUrl)) as DiagnosticsModule;
		const result = request.kind === "auth" ? executeAuth(request, auth) : executeDiagnostics(request, diagnostics);
		process.stdout.write(`${JSON.stringify({ id: request.id, ok: true, result })}\n`);
		return;
	}
}

void main().catch((error: unknown) => {
	process.stderr.write(`${error instanceof Error ? error.stack : String(error)}\n`);
	process.exitCode = 1;
});
