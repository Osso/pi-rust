// Current-pin request and report oracle for the new usage providers.

import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { requireCases, runOracle } from "./coding-agent-utils-oracle-support.ts";
import type { OracleRequest } from "./coding-agent-utils-oracle-support.ts";

interface ResponseFixture {
	url: string;
	body: string;
	status?: number;
	statusText?: string;
}

interface UsageCase {
	name: string;
	kind: "deepseek" | "platform";
	keys: Record<string, string>;
	responses: ResponseFixture[];
	models?: unknown[];
	agentDir?: string;
}

interface RecordedRequest {
	method: string;
	url: string;
	headers: Record<string, string>;
}

interface UsageContext {
	modelRegistry: {
		getAll(): unknown[];
		authStorage: {
			has(provider: string): boolean;
			getApiKey(provider: string): Promise<string | null>;
		};
	};
}

interface DeepseekModule {
	readDeepseekRows(context: UsageContext): Promise<unknown[]>;
	formatDeepseekUsage(rows: unknown[]): string;
}

interface OpenAiPlatformModule {
	readOpenAiPlatformRows(context: UsageContext): Promise<unknown[]>;
	formatOpenAiPlatformReport(rows: unknown[]): { title: string; table: string };
}

function readRecord(value: unknown): Record<string, unknown> {
	if (typeof value !== "object" || value === null || Array.isArray(value)) {
		throw new Error("usage oracle expected an object");
	}
	return value as Record<string, unknown>;
}

function readString(value: unknown, field: string): string {
	if (typeof value !== "string") throw new Error(`usage oracle expected string field ${field}`);
	return value;
}

function readUsageCase(value: unknown): UsageCase {
	const record = readRecord(value);
	const kind = record.kind;
	if (kind !== "deepseek" && kind !== "platform") throw new Error("usage oracle received unsupported case kind");
	const keys: Record<string, string> = Object.fromEntries(
		Object.entries(readRecord(record.keys)).map(
			([provider, key]): [string, string] => [provider, readString(key, `keys.${provider}`)],
		),
	);
	if (!Array.isArray(record.responses)) throw new Error("usage oracle expected response fixtures");
	const responses = record.responses.map((value): ResponseFixture => {
		const response = readRecord(value);
		return {
			url: readString(response.url, "response.url"),
			body: readString(response.body, "response.body"),
			status: typeof response.status === "number" ? response.status : undefined,
			statusText: typeof response.statusText === "string" ? response.statusText : undefined,
		};
	});
	return {
		name: readString(record.name, "name"),
		kind,
		keys,
		responses,
		models: Array.isArray(record.models) ? record.models : [],
		agentDir: typeof record.agentDir === "string" ? record.agentDir : undefined,
	};
}

function headersObject(headers: HeadersInit | undefined): Record<string, string> {
	return Object.fromEntries(Array.from(new Headers(headers), ([name, value]) => [name.toLowerCase(), value]));
}

function normalizeUrl(url: string): string {
	return url.replace(/(start_time=)\d+/, "$1<month-start>");
}

function installFetch(responses: ResponseFixture[], requests: RecordedRequest[]): void {
	const used = new Set<number>();
	globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
		const url = String(input);
		requests.push({
			method: init?.method ?? "GET",
			url: normalizeUrl(url),
			headers: headersObject(init?.headers),
		});
		const index = responses.findIndex((response, candidate) => {
			if (used.has(candidate)) return false;
			return response.url.endsWith("*") ? url.startsWith(response.url.slice(0, -1)) : response.url === url;
		});
		if (index < 0) {
			return new Response(`no fixture for ${url}`, { status: 500, statusText: "unexpected request" });
		}
		used.add(index);
		const response = responses[index];
		return new Response(response.body, {
			status: response.status ?? 200,
			statusText: response.statusText ?? "OK",
		});
	}) as typeof fetch;
}

function createContext(input: UsageCase): UsageContext {
	return {
		modelRegistry: {
			getAll: () => input.models ?? [],
			authStorage: {
				has: (provider) => Object.hasOwn(input.keys, provider),
				getApiKey: async (provider) => input.keys[provider] ?? null,
			},
		},
	};
}

interface UsageModules {
	deepseek: DeepseekModule;
	platform: OpenAiPlatformModule;
}

function sortRequestsByUrl(requests: readonly RecordedRequest[]): RecordedRequest[] {
	return [...requests].sort((left, right) => (left.url < right.url ? -1 : left.url > right.url ? 1 : 0));
}

async function loadUsageModules(sourceDirectory: string): Promise<UsageModules> {
	const deepseekPath = pathToFileURL(resolve(sourceDirectory, "deepseek-usage.ts")).href;
	const platformPath = pathToFileURL(resolve(sourceDirectory, "openai-platform-usage.ts")).href;
	const deepseek = (await import(deepseekPath)) as unknown as DeepseekModule;
	const platform = (await import(platformPath)) as unknown as OpenAiPlatformModule;
	return { deepseek, platform };
}

async function runUsageCase(input: UsageCase, modules: UsageModules): Promise<Record<string, unknown>> {
	const originalFetch = globalThis.fetch;
	const originalAgentDir = process.env.PI_CODING_AGENT_DIR;
	const requests: RecordedRequest[] = [];
	try {
		if (input.agentDir) process.env.PI_CODING_AGENT_DIR = input.agentDir;
		else delete process.env.PI_CODING_AGENT_DIR;
		installFetch(input.responses, requests);
		const context = createContext(input);
		if (input.kind === "deepseek") {
			const rows = await modules.deepseek.readDeepseekRows(context);
			return {
				name: input.name,
				table: modules.deepseek.formatDeepseekUsage(rows),
				requests: sortRequestsByUrl(requests),
			};
		}
		const rows = await modules.platform.readOpenAiPlatformRows(context);
		const report = modules.platform.formatOpenAiPlatformReport(rows);
		return {
			name: input.name,
			title: report.title,
			table: report.table,
			requests: sortRequestsByUrl(requests),
		};
	} finally {
		globalThis.fetch = originalFetch;
		if (originalAgentDir === undefined) delete process.env.PI_CODING_AGENT_DIR;
		else process.env.PI_CODING_AGENT_DIR = originalAgentDir;
	}
}

void runOracle(async (_api, request: OracleRequest) => {
	const sourceModulePath = process.argv[2];
	if (!sourceModulePath) throw new Error("usage oracle requires the source module path");
	const sourceDirectory = dirname(sourceModulePath);
	const modules = await loadUsageModules(sourceDirectory);
	const results: Record<string, unknown>[] = [];
	for (const value of requireCases(request)) {
		results.push(await runUsageCase(readUsageCase(value), modules));
	}
	return { results };
});
