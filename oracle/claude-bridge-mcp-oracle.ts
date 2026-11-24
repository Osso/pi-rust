import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { runInThisContext } from "node:vm";

type RequestId = string | number | null;
type JsonRpcMessage = Record<string, unknown>;
type NormalizedError = { code: number; message: string };
type ToolDefinition = {
	name: string;
	description: string;
	inputSchema: unknown;
	handler: (toolCallId: string) => Promise<{ content: unknown[]; isError?: boolean; toolCallId: string }>;
};
type OracleRequest = {
	id: RequestId;
	op: "source" | "parseNative";
	method: "initialize" | "tools/list" | "tools/call";
	params?: Record<string, unknown>;
	rpcId?: string | number;
	responses?: JsonRpcMessage[];
	schema?: unknown;
	toolResult?: { content: unknown[]; isError?: boolean };
};
type OracleResponse =
	| { id: RequestId; ok: true; result: unknown; wire?: JsonRpcMessage[] }
	| { id: RequestId; ok: false; error: NormalizedError; wire?: JsonRpcMessage[] };
type SourceExecution = { result?: unknown; error?: NormalizedError; wire: JsonRpcMessage[] };

type Transport = {
	onmessage?: (message: JsonRpcMessage) => void;
	onclose?: () => void;
	onerror?: (error: Error) => void;
	start: () => Promise<void>;
	close: () => Promise<void>;
	send: (message: JsonRpcMessage) => Promise<void>;
};
type McpClient = {
	connect: (transport: Transport) => Promise<void>;
	getServerCapabilities: () => unknown;
	getServerVersion: () => unknown;
	listTools: () => Promise<unknown>;
	callTool: (params: Record<string, unknown>) => Promise<unknown>;
	close: () => Promise<void>;
};
type McpClientConstructor = new (info: { name: string; version: string }) => McpClient;
type SdkModules = {
	Client: McpClientConstructor;
	InMemoryTransport: { createLinkedPair: () => [Transport, Transport] };
	McpError: new (code: number, message: string) => Error & { code: number };
};

function loadSourceModule<T>(file: string): T {
	const ts = createRequire(file)("typescript") as typeof import("typescript");
	const source = readFileSync(file, "utf8");
	const compiled = ts.transpileModule(source, {
		compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
	}).outputText;
	const execute = runInThisContext(
		`(function(require, module, exports, __filename, __dirname) { ${compiled}\n})`,
		{ filename: file },
	) as (require: NodeRequire, module: { exports: unknown }, exports: unknown, file: string, directory: string) => void;
	const module = { exports: {} };
	execute(createRequire(file), module, module.exports, file, dirname(file));
	return module.exports as T;
}

function loadSdk(sourceRoot: string): SdkModules {
	const sourceRequire = createRequire(`${sourceRoot}/mcp-server.ts`);
	return {
		Client: sourceRequire("@modelcontextprotocol/sdk/client/index.js").Client as McpClientConstructor,
		InMemoryTransport: sourceRequire("@modelcontextprotocol/sdk/inMemory.js").InMemoryTransport as SdkModules["InMemoryTransport"],
		McpError: sourceRequire("@modelcontextprotocol/sdk/types.js").McpError as SdkModules["McpError"],
	};
}

function sourceTools(request: OracleRequest): ToolDefinition[] {
	const content = request.toolResult?.content ?? [{ type: "text", text: "source result" }];
	const inputSchema = request.schema === undefined
		? { type: "object", properties: { path: { type: "string" } }, required: ["path"] }
		: request.schema;
	return [
		{
			name: "read",
			description: "Read text",
			inputSchema,
			handler: async (toolCallId) => ({ content, isError: request.toolResult?.isError, toolCallId }),
		},
	];
}

class RecordingTransport implements Transport {
	readonly messages: JsonRpcMessage[] = [];
	private readonly inner: Transport;

	constructor(inner: Transport) {
		this.inner = inner;
	}

	set onmessage(handler: Transport["onmessage"]) {
		this.inner.onmessage = (message) => {
			this.messages.push(message);
			handler?.(message);
		};
	}

	get onmessage(): Transport["onmessage"] {
		return this.inner.onmessage;
	}

	set onclose(handler: Transport["onclose"]) {
		this.inner.onclose = handler;
	}

	get onclose(): Transport["onclose"] {
		return this.inner.onclose;
	}

	set onerror(handler: Transport["onerror"]) {
		this.inner.onerror = handler;
	}

	get onerror(): Transport["onerror"] {
		return this.inner.onerror;
	}

	async start(): Promise<void> {
		await this.inner.start();
	}

	async close(): Promise<void> {
		await this.inner.close();
	}

	async send(message: JsonRpcMessage): Promise<void> {
		await this.inner.send(message);
	}
}

class ReplayTransport implements Transport {
	onmessage?: Transport["onmessage"];
	onclose?: Transport["onclose"];
	onerror?: Transport["onerror"];
	private readonly responses = new Map<string, JsonRpcMessage>();

	constructor(responses: JsonRpcMessage[]) {
		for (const response of responses) this.responses.set(String(response.id), response);
	}

	async start(): Promise<void> {}

	async close(): Promise<void> {
		this.onclose?.();
	}

	async send(message: JsonRpcMessage): Promise<void> {
		if (message.id === undefined) return;
		const response = this.responses.get(String(message.id));
		if (!response) throw new Error(`No native response for request ${String(message.id)}`);
		queueMicrotask(() => this.onmessage?.(response));
	}
}

function normalizeError(error: unknown, McpError: SdkModules["McpError"]): NormalizedError {
	if (error instanceof McpError) return { code: error.code, message: error.message };
	return { code: -32603, message: error instanceof Error ? error.message : String(error) };
}

async function executeClientRequest(client: McpClient, request: OracleRequest): Promise<unknown> {
	switch (request.method) {
		case "initialize":
			return {
				protocolVersion: "2025-11-25",
				capabilities: client.getServerCapabilities(),
				serverInfo: client.getServerVersion(),
			};
		case "tools/list":
			return await client.listTools();
		case "tools/call":
			return await client.callTool({
				name: String(request.params?.name ?? "read"),
				arguments: request.params?.arguments ?? {},
				_meta: request.params?._meta as Record<string, unknown> | undefined,
			});
	}
}

async function executeSourceRequest(
	createToolServer: (name: string, tools: ToolDefinition[]) => {
		type: "sdk";
		name: string;
		instance: { connect: (transport: Transport) => Promise<void> };
	},
	request: OracleRequest,
	sourceRoot: string,
): Promise<SourceExecution> {
	const { Client, InMemoryTransport, McpError } = loadSdk(sourceRoot);
	const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
	const recording = new RecordingTransport(clientTransport);
	let client: McpClient | undefined;
	try {
		const server = createToolServer("custom-tools", sourceTools(request));
		client = new Client({ name: "native-wire-probe", version: "1.0.0" });
		await Promise.all([server.instance.connect(serverTransport), client.connect(recording)]);
		return { result: await executeClientRequest(client, request), wire: recording.messages };
	} catch (error) {
		return { error: normalizeError(error, McpError), wire: recording.messages };
	} finally {
		await client?.close();
	}
}

async function parseNativeRequest(request: OracleRequest, sourceRoot: string): Promise<unknown> {
	const { Client } = loadSdk(sourceRoot);
	const client = new Client({ name: "native-wire-probe", version: "1.0.0" });
	await client.connect(new ReplayTransport(request.responses ?? []));
	try {
		return await executeClientRequest(client, request);
	} finally {
		await client.close();
	}
}

async function execute(line: string, sourceRoot: string): Promise<OracleResponse> {
	let id: RequestId = null;
	const { McpError } = loadSdk(sourceRoot);
	try {
		const request = JSON.parse(line) as OracleRequest;
		id = request.id;
		if (request.op === "parseNative") {
			return { id, ok: true, result: await parseNativeRequest(request, sourceRoot) };
		}
		const module = loadSourceModule<{
			createToolServer: Parameters<typeof executeSourceRequest>[0];
		}>(`${sourceRoot}/mcp-server.ts`);
		const execution = await executeSourceRequest(module.createToolServer, request, sourceRoot);
		return execution.error
			? { id, ok: false, error: execution.error, wire: execution.wire }
			: { id, ok: true, result: execution.result, wire: execution.wire };
	} catch (error) {
		if (process.env.MCP_ORACLE_DEBUG === "1") console.error(error);
		return { id, ok: false, error: normalizeError(error, McpError) };
	}
}

async function main(): Promise<void> {
	const sourceRoot = resolve(process.argv[2]);
	const input = createInterface({ input: process.stdin });
	for await (const line of input) {
		if (!line) continue;
		process.stdout.write(`${JSON.stringify(await execute(line, sourceRoot))}\n`);
	}
}

void main().catch((error: unknown) => {
	process.stderr.write(`claude-bridge MCP oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
