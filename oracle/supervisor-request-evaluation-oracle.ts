import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { runOracle } from "./coding-agent-utils-oracle-support.ts";
import type { OracleRequest } from "./coding-agent-utils-oracle-support.ts";

async function createReviewModelRegistry(moduleUrl: URL, agentDir: string) {
    const [authStorageModule, modelRegistryModule] = await Promise.all([
        import(new URL("../core/auth-storage.ts", moduleUrl).href) as Promise<{ AuthStorage: { create(path: string): unknown } }>,
        import(new URL("../core/model-registry.ts", moduleUrl).href) as Promise<{ ModelRegistry: { create(auth: unknown, path: string): unknown } }>,
    ]);
    const authStorage = authStorageModule.AuthStorage.create(join(agentDir, "auth.json"));
    return modelRegistryModule.ModelRegistry.create(authStorage, join(agentDir, "models.json"));
}

function normalizeReviewTimestamps(messages: { timestamp: number }[], started: number) {
    for (const message of messages) {
        if (!Number.isInteger(message.timestamp) || message.timestamp < started || message.timestamp > Date.now()) {
            throw new Error("invalid review timestamp");
        }
        message.timestamp = 0;
    }
}

function recordReviewProviderCall(
    calls: unknown[],
    model: { id: string; provider: string; api: string },
    context: { messages: { timestamp: number }[] },
    options: Record<string, unknown>,
) {
    const signal = options.signal as AbortSignal | undefined;
    calls.push({
        model: { id: model.id, provider: model.provider, api: model.api },
        context,
        options: {
            apiKey: options.apiKey ?? null,
            env: options.env ?? null,
            headers: options.headers ?? null,
            maxRetries: options.maxRetries ?? null,
            maxRetryDelayMs: options.maxRetryDelayMs ?? null,
            reasoning: options.reasoning ?? null,
            timeoutMs: options.timeoutMs ?? null,
            websocketConnectTimeoutMs: options.websocketConnectTimeoutMs ?? null,
            cwd: options.cwd ?? null,
            cacheRetention: options.cacheRetention ?? null,
            signal: { present: !!signal, aborted: signal?.aborted ?? null },
        },
    });
}

function createReviewResultStream(
    model: { id: string; provider: string; api: string },
    response: Record<string, unknown>,
) {
    return {
        result: async () => ({
            role: "assistant",
            api: model.api,
            provider: model.provider,
            model: model.id,
            usage: {
                input: 0,
                output: 0,
                cacheRead: 0,
                cacheWrite: 0,
                totalTokens: 0,
                cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
            },
            timestamp: 0,
            ...response,
        }),
    };
}

function createReviewStreamSimple(
    request: OracleRequest,
    responses: Record<string, unknown>[],
    controller: AbortController,
    calls: unknown[],
    started: number,
) {
    return (
        model: { id: string; provider: string; api: string },
        context: { messages: { timestamp: number }[] },
        options: Record<string, unknown>,
    ) => {
        normalizeReviewTimestamps(context.messages, started);
        recordReviewProviderCall(calls, model, context, options);
        const response = responses.shift();
        if (!response) throw new Error("unexpected fixture provider call");
        if (response.throw) throw new Error(response.throw as string);
        if (request.abortDuringStream) controller.abort();
        return createReviewResultStream(model, response);
    };
}

function registerInstructionReviewFixture(
    compat: Record<string, unknown>,
    request: OracleRequest,
    responses: Record<string, unknown>[],
    controller: AbortController,
    calls: unknown[],
    started: number,
): () => void {
    const provider = {
        api: "supervisor-review-fixture",
        stream: () => {
            throw new Error("unexpected raw stream");
        },
        streamSimple: createReviewStreamSimple(request, responses, controller, calls, started),
    };
    const register = compat.registerApiProvider as (provider: unknown, key: string) => void;
    register(provider, "supervisor-review-test");
    const unregister = compat.unregisterApiProviders as (key: string) => void;
    return () => unregister("supervisor-review-test");
}

async function evaluateInstructions(api: Record<string, unknown>, request: OracleRequest) {
    const moduleUrl = pathToFileURL(process.argv[2]);
    const compat = (await import(new URL("../../../ai/src/compat.ts", moduleUrl).href)) as Record<string, unknown>;
    const responses = [...(request.responses as Record<string, unknown>[])];
    const calls: unknown[] = [];
    const controller = new AbortController();
    if (request.aborted) controller.abort();
    const unregister = registerInstructionReviewFixture(compat, request, responses, controller, calls, Date.now());
    try {
        const agentDir = request.agentDir as string;
        const registry = await createReviewModelRegistry(moduleUrl, agentDir);
        const create = api.createSupervisorInstructionEvaluator as (
            registry: unknown,
            agentDir: string,
            cwd: string,
        ) => (instructions: string, signal: AbortSignal) => Promise<unknown>;
        const result = await create(registry, agentDir, agentDir)(request.instructions as string, controller.signal);
        return { result: result ?? null, error: null, calls };
    } catch (error) {
        return { result: null, error: (error as Error).message, calls };
    } finally {
        unregister();
    }
}

async function applyInstructionVeto(api: Record<string, unknown>, request: OracleRequest) {
    const controller = new AbortController();
    if (request.aborted) controller.abort();
    const feedback: unknown[] = [];
    const reviewed: string[] = [];
    const evaluate = async (instructions: string) => {
        reviewed.push(instructions);
        if (request.abortDuringReview) {
            controller.abort();
            throw new Error("review cancelled");
        }
        if (request.reviewError) throw new Error(request.reviewError as string);
        return request.decision;
    };
    const createReviewer = api.createSupervisorInstructionReviewer as (
        evaluate: (instructions: string, signal: AbortSignal) => Promise<unknown>,
    ) => unknown;
    const reviewer = createReviewer(evaluate);
    const session = request.noFeedbackMethod
        ? {}
        : {
              sendCustomMessage: async (message: unknown) => {
                  feedback.push(message);
                  if (request.feedbackError) throw new Error("feedback failed");
              },
          };
    const apply = api.applySupervisorInstructionVeto as (...args: unknown[]) => Promise<unknown>;
    try {
        const result = await apply({ kind: request.kind }, request.rawResponse, session, reviewer, controller.signal);
        return { result: result ?? null, error: null, reviewed, feedback };
    } catch (error) {
        return { result: null, error: (error as Error).message, reviewed, feedback };
    }
}

async function evaluateAndCompleteRequest(api: Record<string, unknown>, request: OracleRequest) {
    const moduleUrl = pathToFileURL(process.argv[2]);
    const db = await import(new URL("../core/session-control-db.ts", moduleUrl).href);
    const tempDir = mkdtempSync(join(tmpdir(), "pi-supervisor-request-evaluation-"));
    try {
        const database = db.getControlDbPath(tempDir);
        const replyTo = request.noReplyRoute
            ? undefined
            : { sessionId: "asking-session", agentId: "agent-7", requestId: "request-1" };
        const id = db.postSupervisorRequest(database, {
            senderSessionId: "asking-session",
            projectId: "pi",
            kind: (request.requestKind as string | undefined) ?? "goal_idle_review",
            payload: (request.payload as Record<string, unknown> | undefined) ?? {},
            deadlineAt: request.deadline as string,
            replyTo,
        });
        const claimed = db.claimNextSupervisorRequest(database, "runtime");
        if (!claimed) throw new Error("expected claimed Supervisor request");
        if (request.cancelBeforeEvaluation) {
            if (!replyTo) throw new Error("cancellation fixture requires a reply route");
            if (!db.cancelSupervisorRequest(database, replyTo, "fixture cancellation")) {
                throw new Error("expected route cancellation");
            }
        }
        const evaluate = async (_prompt: string, signal: AbortSignal) => {
            if (request.cancelBeforeEvaluation) {
                return new Promise((_resolve, reject) =>
                    signal.addEventListener("abort", () => reject(new Error("fixture cancellation")), { once: true }),
                );
            }
            if (request.evaluateError) throw new Error(request.evaluateError as string);
            return request.response;
        };
        const complete = api.evaluateAndCompleteSupervisorRequest as (...args: unknown[]) => Promise<void>;
        await complete(database, claimed, evaluate, "supervisor");
        const stored = db.readSupervisorRequest(database, id);
        const mailbox = db.listRuntimeMailboxMessages(database).map((message) => ({
            kind: message.kind,
            body: message.body,
            recipient: message.recipient,
            sender: message.sender,
            storeRef: message.storeRef,
        }));
        return { status: stored?.status ?? null, response: stored?.response ?? null, mailbox };
    } finally {
        rmSync(tempDir, { force: true, recursive: true });
    }
}

void runOracle(async (api, request) => {
    if (request.operation === "evaluateInstructions") return evaluateInstructions(api, request);
    if (request.operation === "applyInstructionVeto") return applyInstructionVeto(api, request);
    if (request.operation === "evaluateAndComplete") return evaluateAndCompleteRequest(api, request);
    throw new Error(`Unknown Supervisor request-evaluation operation: ${request.operation}`);
}).catch((error: unknown) => {
    process.stderr.write(`Supervisor request-evaluation oracle failed: ${String(error)}\n`);
    process.exitCode = 1;
});
