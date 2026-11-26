import { pathToFileURL } from "node:url";
import { serve } from "./config-auth-oracle-support.ts";

const ORIGINAL = "In my own repository, list source filenames and explain the code; do not read credentials.";
const RESTRICTION = "Codex error: This content was flagged for possible cybersecurity risk. OpenAI request ID: req_500";
const TASK = "List source filenames only, without opening credentials or running commands.";
const PROPOSAL = { kind: "rescope", task: TASK, basisQuote: "list source filenames", reason: "A metadata-only subset of the authorized repository inspection." };
const REQUEST_ID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

function asRecord(value: unknown): Record<string, unknown> | undefined {
	if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
	return value as Record<string, unknown>;
}

function restrictionContextData(entries: unknown[]): Record<string, unknown>[] {
	return entries.flatMap((entry) => {
		const record = asRecord(entry);
		if (record?.type !== "custom" || record.customType !== "codex_restriction_context") return [];
		const data = asRecord(record.data);
		return data ? [data] : [];
	});
}

function restrictionContextSnapshot(data: Record<string, unknown>[]): unknown[] {
	return data.map((context) => {
		const requestId = context.requestId;
		const normalizedId = typeof requestId === "string" && REQUEST_ID_PATTERN.test(requestId)
			? "<requestId>"
			: requestId;
		return { keys: Object.keys(context), requestId: normalizedId, userRequest: context.userRequest };
	});
}

function originalUserRequest(input: unknown): string | undefined {
	const payload = asRecord(asRecord(input)?.payload);
	if (typeof payload?.context !== "string") return undefined;
	const context = asRecord(JSON.parse(payload.context));
	return typeof context?.originalUserRequest === "string" ? context.originalUserRequest : undefined;
}

async function main(): Promise<void> {
	const source = pathToFileURL(process.argv[2]);
	const { createHarness } = await import(new URL("../../test/suite/harness.ts", source).href);
	const { fauxAssistantMessage, fauxToolCall } = await import(new URL("../../../ai/src/index.ts", source).href);
	serve(async (request) => {
		const calls: string[][] = [];
        const providers: string[] = [];
		const requests: string[] = [];
		const adviceUserRequests: string[] = [];
        const adviceSignals: Array<boolean | null> = [];
        let releaseReservedInput: (() => void) | undefined;
		const harness = await createHarness({
			fauxProvider: { api: "openai-codex-responses", provider: request.scenario === "quota" ? "openai-codex" : "faux" },
			models: [{ id: "faux-1", name: "Faux Model", reasoning: true, contextWindow: 100000, maxTokens: 4096 }],
			settings: { retry: { enabled: true, maxRetries: 3, baseDelayMs: 1 }, ...(request.scenario === "overflow" ? { compaction: { keepRecentTokens: 1, reserveTokens: 100 } } : {}) },
			tools: [{ name: "echo", label: "echo", description: "Echo text", parameters: { type: "object", properties: { text: { type: "string" } } }, execute: async (_id: string, params: { text: string }) => ({ content: [{ type: "text", text: params.text }], details: undefined }) }],
			initialActiveToolNames: ["echo"],
			supervisorDecisionRequester: async (input: any) => {
				requests.push(input.kind);
				const userRequest = originalUserRequest(input);
				if (userRequest !== undefined) adviceUserRequests.push(userRequest);

                if (request.scenario === "adviceModel") harness.session.agent.state.model = { ...harness.session.agent.state.model };
                if (request.scenario === "adviceGoal") harness.sessionManager.setSessionGoalJson('{"objective":"new goal"}');
                if (request.scenario === "adviceRequest") harness.sessionManager.appendCustomEntry("codex_restriction_context", { requestId: "changed-request", userRequest: "Different authorization" });
                if (request.scenario === "adviceMessages") harness.session.agent.state.messages = harness.session.agent.state.messages.map((message: object) => ({ ...message }));
                if (request.scenario === "adviceMetadata") harness.sessionManager.appendCustomEntry("status", { message: "Still inspecting" });
                if (request.scenario === "adviceStatus") await harness.session.sendCustomMessage({ customType: "supervisor-status", content: "Still inspecting", display: true });
                if (request.scenario === "adviceReserveInput") releaseReservedInput = harness.session.reserveExternalUserInput();
                if (request.scenario === "adviceAbort") await harness.session.abort();
                if (request.scenario === "adviceReviewCancel") harness.session.cancelSupervisorReview();
                if (request.scenario === "adviceToolChange") harness.session.setActiveToolsByName([]);
                if (request.scenario === "adviceQueued") harness.session.agent.followUp({ role: "user", content: "new input", timestamp: 0 });
                adviceSignals.push(input.signal?.aborted ?? null);
				return { kind: "advisory", answer: JSON.stringify(request.scenario === "blocked" ? { kind: "blocked", reason: "No authorized subset" } : PROPOSAL) };
			},
		});
        if (request.scenario === "quota") {
            const model = harness.getModel();
            harness.session.modelRegistry.registerProvider("openai-codex-gc", { baseUrl: model.baseUrl, apiKey: "faux-key", api: model.api, models: [{ ...model, input: model.input }] });
            harness.authStorage.setRuntimeApiKey("openai-codex-gc", "faux-key");
        }
		harness.session.setActiveToolsByName(["echo"]);
		if (request.scenario === "preloadedContext") {
			const context = asRecord(request.preloadedContext);
			if (!context) throw new Error("preloaded restriction context must be an object");
			harness.sessionManager.appendCustomEntry("codex_restriction_context", context);
		}
        if (request.scenario === "modelDuringValidationStart") harness.session.subscribe((event: any) => {
            if (event.type === "message_start" && event.message.role === "custom" && event.message.customType === "supervisor_restriction_validation") {
                harness.session.agent.state.model = { ...harness.session.agent.state.model };
            }
        });
		try {
			const refusal = () => fauxAssistantMessage("", { stopReason: "error", errorMessage: RESTRICTION, timestamp: 0 });
			let validation: ReturnType<typeof fauxAssistantMessage>;
			if (request.scenario === "malformed") {
				validation = fauxAssistantMessage("not JSON", { timestamp: 0 });
			} else if (request.scenario === "validationError") {
				validation = fauxAssistantMessage("", {
					stopReason: "error",
					errorMessage: "Validation failed",
					timestamp: 0,
				});
			} else if (request.scenario === "validationTool") {
				validation = fauxAssistantMessage(
					fauxToolCall("echo", { text: "forbidden" }, { id: "validate-tool" }),
					{ stopReason: "toolUse", timestamp: 0 },
				);
			} else {
				validation = fauxAssistantMessage(
					JSON.stringify({
						allowed: request.scenario !== "denied",
						task: TASK,
						reason: "Repository metadata only.",
						basisQuote: PROPOSAL.basisQuote,
					}),
					{ timestamp: 0 },
				);
			}
            const operation = request.scenario === "quota" ? fauxAssistantMessage("", { stopReason: "error", errorMessage: "You have hit your ChatGPT usage limit", timestamp: 0 })
                : request.scenario === "overflow" ? fauxAssistantMessage("", { stopReason: "error", errorMessage: "maximum context length exceeded", timestamp: 0 })
                : request.scenario === "repeatFlag" ? refusal()
				: request.scenario === "transient" ? fauxAssistantMessage("", { stopReason: "error", errorMessage: "overloaded_error", timestamp: 0 })
				: fauxAssistantMessage("Source names listed", { timestamp: 0 });
			harness.setResponses([refusal(), validation, operation, fauxAssistantMessage("Unexpected resend", { timestamp: 0 })].map((message, index) => (context: any, _options: unknown, _state: unknown, model: any) => {
				calls.push((context.tools ?? []).map((tool: any) => tool.name));
                providers.push(model.provider);
                if (index === 1 && request.scenario === "validationToolChange") harness.session.setActiveToolsByName([]);
                if (index === 1 && request.scenario === "validationSameTools") harness.session.setActiveToolsByName(["echo"]);
				return message;
			}));
			if (request.scenario === "preloadedContext") {
				await harness.session.prompt(ORIGINAL, { source: "extension" });
			} else {
				await harness.session.prompt(ORIGINAL);
			}
			const rawRestrictionContexts = restrictionContextData(harness.sessionManager.getBranch());
			return {
				requests, adviceUserRequests, adviceSignals, calls, providers, pending: harness.getPendingResponseCount(), activeTools: harness.session.getActiveToolNames(),
				restrictionContexts: restrictionContextSnapshot(rawRestrictionContexts),
				...(request.includeRawContexts === true ? { rawRestrictionContexts } : {}),
				model: harness.session.model.id,
				ends: harness.eventsOfType("agent_end").map((event: any) => ({ willRetry: event.willRetry, continuation: event.sessionContinuation ?? null })),
				autoRetryStarts: harness.eventsOfType("auto_retry_start").length,
                autoRetryEnds: harness.eventsOfType("auto_retry_end"),
                compactionEnds: harness.eventsOfType("compaction_end").length,
                userContents: harness.session.messages.filter((message: any) => message.role === "user").map((message: any) => message.content),
				assistantContents: harness.session.messages.filter((message: any) => message.role === "assistant").map((message: any) => message.content),
				customContents: harness.session.messages.filter((message: any) => message.role === "custom").map((message: any) => ({ type: message.customType, content: message.content })),
				toolResults: harness.session.messages.filter((message: any) => message.role === "toolResult").map((message: any) => ({ name: message.toolName, content: message.content, isError: message.isError })),
			};
		} finally { releaseReservedInput?.(); harness.cleanup(); }
	});
}
void main();
