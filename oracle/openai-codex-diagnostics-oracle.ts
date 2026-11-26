import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type Request = {
	id: string;
	operation?: "sse" | "websocket";
	simple?: boolean;
	modelId?: string;
	modelHeaders?: Record<string, string>;
	modelReasoning?: boolean;
	modelOffEffort?: string | null;
	reasoningEffort?: string;
	additionalHeaders?: Record<string, string | null>;
	sessionId?: string;
	cacheRetention?: "none" | "short" | "long";
	captureRequest?: boolean;
	payloadServiceTier?: string;
	retryStatus?: number;
	retryBody?: string;
	retryHeaders?: Array<[string, string]>;
	maxRetries?: number;
	networkFailure?: boolean;
	networkFailureMessage?: string;
	rawPayload?: string;
	usage?: { input_tokens: number; output_tokens: number; total_tokens: number };
	responseServiceTier?: string;
	transport?: "websocket" | "websocket-cached" | "auto";
	transportFailure?: boolean;
	cachedContinuationRecovery?: boolean;
	errors?: Array<Record<string, unknown>>;
	events?: unknown[];
	onPayloadReplacement?: unknown;
};

type Api = {
	closeOpenAICodexWebSocketSessions: (sessionId?: string) => void;
	getOpenAICodexWebSocketDebugStats: (sessionId: string) => unknown;
	resetOpenAICodexWebSocketDebugStats: (sessionId?: string) => void;
	streamSimple: (
		model: unknown,
		context: unknown,
		options: unknown,
	) => AsyncIterable<unknown> & {
			result: () => Promise<unknown>;
		};
	stream: (
		model: unknown,
		context: unknown,
		options: unknown,
	) => AsyncIterable<unknown> & {
			result: () => Promise<unknown>;
		};
};

function mockToken(): string {
	const payload = Buffer.from(
		JSON.stringify({
			"https://api.openai.com/auth": { chatgpt_account_id: "acc_test" },
		}),
		"utf8",
	).toString("base64");
	return `aaa.${payload}.bbb`;
}

function model(request: Partial<Request> = {}): Record<string, unknown> {
	const value: Record<string, unknown> = {
		id: request.modelId ?? "gpt-5.1-codex",
		name: "GPT-5.1 Codex",
		api: "openai-codex-responses",
		provider: "openai-codex",
		baseUrl: "https://chatgpt.com/backend-api",
		reasoning: request.modelReasoning ?? true,
		input: ["text"],
		cost: { input: 1, output: 2, cacheRead: 0.5, cacheWrite: 0.25 },
		contextWindow: 400000,
		maxTokens: 128000,
	};
	if (request.modelHeaders !== undefined) value.headers = request.modelHeaders;
	if (Object.hasOwn(request, "modelOffEffort")) value.thinkingLevelMap = { off: request.modelOffEffort };
	return value;
}

function context(): Record<string, unknown> {
	return {
		systemPrompt: "You are a helpful assistant.",
		messages: [{ role: "user", content: "Say hello", timestamp: 1 }],
	};
}

function normalizeDiagnostic(event: unknown): unknown {
	if (typeof event !== "object" || event === null) return event;
	const metadata = { ...(event as Record<string, unknown>) };
	delete metadata.timestamp;
	delete metadata.elapsedMs;
	return metadata;
}

async function drainStream(stream: AsyncIterable<unknown>): Promise<void> {
	for await (const event of stream) {
		void event;
	}
}

type SseCapture = {
	requestCount: number;
	requestHeaders: Record<string, string>[];
	payloads: unknown[];
};

function createSseFetch(request: Request, capture: SseCapture): typeof fetch {
	return (async (_input: RequestInfo | URL, init?: RequestInit) => {
		capture.requestCount++;
		capture.requestHeaders.push(
			Object.fromEntries(new Headers(init?.headers).entries()),
		);
		if (capture.requestCount === 1 && request.networkFailure)
			throw new TypeError(request.networkFailureMessage ?? "secret network detail");
		if (capture.requestCount === 1 && request.retryStatus !== undefined) {
			return new Response(request.retryBody ?? "", {
				status: request.retryStatus,
				headers: request.retryHeaders ?? [],
			});
		}
		const completion = {
			type: "response.completed",
			response: {
				status: "completed",
				...(request.responseServiceTier !== undefined ? { service_tier: request.responseServiceTier } : {}),
				usage: request.usage ?? { input_tokens: 0, output_tokens: 0, total_tokens: 0 },
			},
		};
		return new Response(request.rawPayload ?? `data: ${JSON.stringify(completion)}\n\n`, {
			status: 200,
			headers: { "content-type": "text/event-stream" },
		});
	}) as typeof fetch;
}

function requestPayloadWithServiceTier(payload: unknown, serviceTier: string | undefined): unknown {
	if (serviceTier === undefined) return payload;
	if (typeof payload !== "object" || payload === null) return payload;
	return { ...(payload as Record<string, unknown>), service_tier: serviceTier };
}

function createSseStream(
	api: Api,
	request: Request,
	capture: SseCapture,
	diagnostics: unknown[],
	retries: unknown[],
): AsyncIterable<unknown> & { result: () => Promise<unknown> } {
	const captureRequest = request.captureRequest === true;
	const payloadServiceTier = request.payloadServiceTier;
	const onPayload =
		captureRequest || payloadServiceTier !== undefined
			? (payload: unknown) => {
					const outgoing = requestPayloadWithServiceTier(payload, payloadServiceTier);
					if (captureRequest) capture.payloads.push(outgoing);
					return outgoing;
				}
			: undefined;
	const startStream = request.simple === false ? api.stream : api.streamSimple;
	return startStream(model(request), context(), {
		apiKey: mockToken(),
		transport: "sse",
		maxRetries: request.maxRetries,
		sessionId: request.sessionId,
		cacheRetention: request.cacheRetention,
		reasoningEffort: request.reasoningEffort,
		headers: request.additionalHeaders,
		onDiagnostic: (event: unknown) => diagnostics.push(normalizeDiagnostic(event)),
		onRetry: (event: unknown) => retries.push(event),
		...(onPayload ? { onPayload } : {}),
	});
}

async function runSse(api: Api, request: Request): Promise<unknown> {
	const capture: SseCapture = {
		requestCount: 0,
		requestHeaders: [],
		payloads: [],
	};
	const diagnostics: unknown[] = [];
	const retries: unknown[] = [];
	const originalFetch = globalThis.fetch;
	globalThis.fetch = createSseFetch(request, capture);

	try {
		const stream = createSseStream(api, request, capture, diagnostics, retries);
		await drainStream(stream);
		const requestTranscript =
			request.captureRequest === true
				? { requestHeaders: capture.requestHeaders, payloads: capture.payloads }
				: {};
		const result = await stream.result();
		return {
			requestCount: capture.requestCount,
			...requestTranscript,
			diagnostics,
			retries,
			result,
		};
	} finally {
		globalThis.fetch = originalFetch;
	}
}

type ConnectionCounter = { count: number };
type WebSocketCapture = {
	frames: Array<{ connectionId: number; frame: unknown }>;
	headers: Array<Record<string, string>>;
};

function dispatchWebSocketEvents(socket: EventTarget, events: unknown[]): void {
	for (const event of events) {
		socket.dispatchEvent(
			Object.assign(new Event("message"), { data: JSON.stringify(event) }),
		);
	}
}

function completedResponseEvents(responseId: string, messageId: string, text: string): unknown[] {
	const message = {
		type: "message",
		id: messageId,
		role: "assistant",
		status: "completed",
		content: [{ type: "output_text", text }],
	};
	return [
		{ type: "response.created", response: { id: responseId } },
		{
			type: "response.output_item.added",
			output_index: 0,
			item: { ...message, status: "in_progress", content: [] },
		},
		{ type: "response.output_text.delta", output_index: 0, delta: text },
		{ type: "response.output_item.done", output_index: 0, item: message },
		{
			type: "response.completed",
			response: {
				id: responseId,
				status: "completed",
				end_turn: null,
				usage: {
					input_tokens: 5,
					output_tokens: 3,
					total_tokens: 8,
					input_tokens_details: { cached_tokens: 0 },
				},
			},
		},
	];
}

function cachedRecoveryEvents(requestIndex: number): unknown[] {
	if (requestIndex === 0) return completedResponseEvents("resp_1", "msg_resp_1", "Hello");
	if (requestIndex === 1) {
		return [{
			type: "error",
			status: 400,
			error: {
				code: "previous_response_not_found",
				message: "Previous response with id 'resp_1' not found.",
				param: "previous_response_id",
			},
		}];
	}
	return completedResponseEvents("resp_2", "msg_resp_2", "Recovered");
}

function createMockWebSocket(
	request: Request,
	connections: ConnectionCounter,
	capture: WebSocketCapture,
): typeof WebSocket {
	const errors = request.errors ?? [];
	class MockWebSocket extends EventTarget {
		private readonly connection = connections.count++;

		constructor(...args: unknown[]) {
			super();
			const options = args[1] as { headers?: Record<string, string> } | undefined;
			capture.headers.push(options?.headers ?? {});
			queueMicrotask(() => this.dispatchEvent(new Event("open")));
		}

		send(data: string): void {
			capture.frames.push({ connectionId: this.connection, frame: JSON.parse(data) as unknown });
			if (request.transportFailure) {
				queueMicrotask(() => this.dispatchEvent(new Event("error")));
				return;
			}
			if (request.cachedContinuationRecovery) {
				const events = cachedRecoveryEvents(capture.frames.length - 1);
				queueMicrotask(() => dispatchWebSocketEvents(this, events));
				return;
			}
			const error =
				errors[this.connection] ??
				errors[errors.length - 1] ??
				{ code: "server_error" };
			const events = request.events ?? [{ type: "error", error }];
			queueMicrotask(() => dispatchWebSocketEvents(this, events));
		}

		close(): void {}
	}
	return MockWebSocket as unknown as typeof WebSocket;
}

function createWebSocketStream(
	api: Api,
	request: Request,
	sessionId: string,
	diagnostics: unknown[],
	retries: unknown[],
	streamContext: unknown = context(),
): ReturnType<Api["stream"]> {
	const hasPayloadReplacement = Object.hasOwn(request, "onPayloadReplacement");
	return api.stream(model(request), streamContext, {
		apiKey: mockToken(),
		transport: request.transport ?? "websocket",
		sessionId,
		cacheRetention: request.cacheRetention,
		onDiagnostic: (event: unknown) =>
			diagnostics.push(normalizeDiagnostic(event)),
		onRetry: (event: unknown) => retries.push(event),
		...(hasPayloadReplacement
			? { onPayload: () => request.onPayloadReplacement }
			: {}),
	});
}

type StreamCapture = { events: unknown[]; result: unknown };

async function collectStream(stream: ReturnType<Api["stream"]>): Promise<StreamCapture> {
	const events: unknown[] = [];
	for await (const event of stream) events.push(structuredClone(event));
	return { events, result: await stream.result() };
}

async function runCachedContinuationRecovery(
	api: Api,
	request: Request,
	sessionId: string,
	diagnostics: unknown[],
	retries: unknown[],
): Promise<{ first: StreamCapture; second: StreamCapture }> {
	const firstContext = context();
	const firstStream = createWebSocketStream(api, request, sessionId, diagnostics, retries, firstContext);
	const first = await collectStream(firstStream);
	const secondContext = {
		...firstContext,
		messages: [
			...(firstContext.messages as unknown[]),
			first.result,
			{ role: "user", content: "Now finish", timestamp: 2 },
		],
	};
	const secondStream = createWebSocketStream(api, request, sessionId, diagnostics, retries, secondContext);
	const second = await collectStream(secondStream);
	return { first, second };
}

async function runSingleWebSocket(
	api: Api,
	request: Request,
	sessionId: string,
	diagnostics: unknown[],
	retries: unknown[],
): Promise<{ result: unknown }> {
	const stream = createWebSocketStream(api, request, sessionId, diagnostics, retries);
	await drainStream(stream);
	return { result: await stream.result() };
}

async function runWebSocket(api: Api, request: Request): Promise<unknown> {
	const connections: ConnectionCounter = { count: 0 };
	const diagnostics: unknown[] = [];
	const retries: unknown[] = [];
	const capture: WebSocketCapture = { frames: [], headers: [] };
	const sessionId = request.sessionId ?? "diagnostic-session";
	const originalWebSocket = globalThis.WebSocket;
	api.resetOpenAICodexWebSocketDebugStats(sessionId);
	globalThis.WebSocket = createMockWebSocket(request, connections, capture);
	try {
		const streamOutput = request.cachedContinuationRecovery
			? await runCachedContinuationRecovery(api, request, sessionId, diagnostics, retries)
			: await runSingleWebSocket(api, request, sessionId, diagnostics, retries);
		return {
			connections: connections.count,
			...(request.captureRequest ? { frames: capture.frames, websocketHeaders: capture.headers } : {}),
			diagnostics,
			retries,
			stats: api.getOpenAICodexWebSocketDebugStats(sessionId),
			...streamOutput,
		};
	} finally {
		api.closeOpenAICodexWebSocketSessions(sessionId);
		api.resetOpenAICodexWebSocketDebugStats(sessionId);
		globalThis.WebSocket = originalWebSocket;
	}
}

async function run(api: Api, request: Request): Promise<unknown> {
	return request.operation === "websocket" ? runWebSocket(api, request) : runSse(api, request);
}

async function main(): Promise<void> {
	const modulePath = process.argv[2];
	if (modulePath === undefined) throw new Error("diagnostic oracle requires the pinned AI source directory");
	const api = (await import(pathToFileURL(`${modulePath}/api/openai-codex-responses.ts`).href)) as Api;
	for await (const line of createInterface({ input: process.stdin })) {
		const request = JSON.parse(line) as Request;
		try {
			process.stdout.write(`${JSON.stringify({ id: request.id, ok: true, output: await run(api, request) })}\n`);
		} catch (error) {
			const normalized = error instanceof Error ? { name: error.name, message: error.message } : { name: "UnknownError", message: String(error) };
			process.stdout.write(`${JSON.stringify({ id: request.id, ok: false, error: normalized })}\n`);
		}
	}
}

void main().catch((error: unknown) => {
	process.stderr.write(`Codex diagnostic oracle startup failed: ${String(error)}\n`);
	process.exitCode = 1;
});
