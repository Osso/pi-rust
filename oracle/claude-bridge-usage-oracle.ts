import readline from "node:readline";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

type ScriptedResponse = { status: number; retryAfter?: string; body: string };
type Request = {
	id: number;
	op: "all" | "capacity" | "report";
	home: string;
	name: string;
	profile?: string;
	configDir?: string;
	modelId?: string;
	args?: string;
	responses: ScriptedResponse[];
	now: number;
};
type UsageApi = {
	readAllClaudeUsage(accounts: unknown[], selected: string | undefined, runtime: unknown): Promise<unknown>;
	readClaudeSubscriptionCapacity(account: unknown, modelId: string, runtime: unknown): Promise<boolean>;
	reportClaudeUsage(
		args: string,
		ctx: unknown,
		readAccount: () => unknown,
		sendReport: (report: string) => void,
		runtime: unknown,
	): Promise<void>;
};

function writeCredentials(request: Request): void {
	const directory = request.profile
		? join(request.home, ".claude")
		: (request.configDir ?? join(request.home, ".claude"));
	const filename = request.profile ? `${request.profile}.credentials.json` : ".credentials.json";
	const path = join(directory, filename);
	mkdirSync(dirname(path), { recursive: true });
	writeFileSync(path, JSON.stringify({ claudeAiOauth: { accessToken: "fixture-token" } }), "utf8");
}

function scriptedRuntime(request: Request) {
	const requests: unknown[] = [];
	const sleeps: number[] = [];
	const notifications: unknown[] = [];
	const reports: string[] = [];
	const responses = [...request.responses];
	const runtime = {
		now: () => request.now,
		random: () => 0.5,
		sleep: async (delay: number) => {
			sleeps.push(delay);
		},
		fetch: async (url: string, init: RequestInit) => {
			requests.push({ url, headers: init.headers });
			const response = responses.shift();
			if (!response) throw new Error("no scripted usage response");
			return new Response(response.body, {
				status: response.status,
				headers: response.retryAfter === undefined ? {} : { "Retry-After": response.retryAfter },
			});
		},
	};
	return { runtime, requests, sleeps, notifications, reports };
}

async function execute(request: Request, api: UsageApi): Promise<unknown> {
	writeCredentials(request);
	const account = {
		home: request.home,
		name: request.name,
		...(request.profile ? { profile: request.profile } : {}),
		...(request.configDir ? { configDir: request.configDir } : {}),
	};
	const { runtime, requests, sleeps, notifications, reports } = scriptedRuntime(request);
	let result: unknown;
	let error: string | undefined;
	try {
		if (request.op === "all") {
			result = await api.readAllClaudeUsage([account], request.name, runtime);
		} else if (request.op === "capacity") {
			result = await api.readClaudeSubscriptionCapacity(account, request.modelId ?? "", runtime);
		} else {
			await api.reportClaudeUsage(
				request.args ?? "",
				{ ui: { notify: (message: string, kind: string) => notifications.push({ message, kind }) } },
				() => account,
				(report) => reports.push(report),
				runtime,
			);
		}
	} catch (caught) {
		error = caught instanceof Error ? caught.message : String(caught);
	}
	return { result, error, requests, sleeps, notifications, reports };
}

async function main(): Promise<void> {
	const moduleDir = process.argv[2];
	if (!moduleDir) throw new Error("Usage: claude-bridge-usage-oracle.ts <bridge-src-dir>");
	const api = (await import(pathToFileURL(join(moduleDir, "claude-usage.ts")).href)) as UsageApi;
	const input = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
	for await (const line of input) {
		const request = JSON.parse(line) as Request;
		try {
			const result = await execute(request, api);
			process.stdout.write(`${JSON.stringify({ id: request.id, ok: true, result })}\n`);
		} catch (error) {
			process.stdout.write(
				`${JSON.stringify({ id: request.id, ok: false, error: error instanceof Error ? error.message : String(error) })}\n`,
			);
		}
	}
}

void main().catch((error: unknown) => {
	process.stderr.write(`${error instanceof Error ? error.stack : String(error)}\n`);
	process.exitCode = 1;
});
