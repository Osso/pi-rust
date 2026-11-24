import { runOracle } from "./coding-agent-utils-oracle-support.ts";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { pathToFileURL } from "node:url";
import type { OracleRequest } from "./coding-agent-utils-oracle-support.ts";

async function processRequest(api: Record<string, unknown>, request: OracleRequest) {
    const moduleUrl = pathToFileURL(process.argv[2]);
    const db = await import(new URL("../core/session-control-db.ts", moduleUrl).href);
    const database = request.database as string;
    const id = db.postSupervisorRequest(database, {
        senderSessionId: "main", projectId: "pi", kind: request.kind, payload: {}, deadlineAt: "2099-01-01T00:00:00.000Z",
    });
    const claimed = db.claimNextSupervisorRequest(database, "runtime");
    if (request.blockCompletion) {
        const sqlite = await import(new URL("../core/sqlite.ts", moduleUrl).href);
        const connection = sqlite.createSqliteDatabase(database);
        connection.exec("CREATE TRIGGER block_complete BEFORE UPDATE OF status ON supervisor_requests WHEN NEW.status = 'completed' BEGIN SELECT RAISE(ABORT, 'blocked completion'); END");
        connection.close();
    }
    const branch: unknown[] = [];
    const calls: unknown[] = [];
    const feedback: unknown[] = [];
    const reviewed: string[] = [];
    let releasePrompt: (() => void) | undefined;
    const session = {
        sessionId: "resident-fixture",
        sessionManager: { getBranch: () => branch, getLeafId: () => branch.length ? "reply" : null },
        getContextUsage: () => ({ percent: request.percent }),
        compact: async (content: string) => { calls.push({ kind: "compact", content }); },
        prompt: async (content: string) => {
            calls.push({ kind: "prompt", content });
            if (request.cancelPrompt) {
                db.cancelSupervisorRequest(database, id, "main", "fixture cancelled");
                await new Promise<void>((resolve) => { releasePrompt = resolve; });
                calls.push({ kind: "prompt_cleanup" });
            }
            branch.push(request.entry);
        },
        abort: async () => {
            calls.push({ kind: "abort" });
            if (releasePrompt) {
                await new Promise((resolve) => setTimeout(resolve, 1));
                releasePrompt();
            }
        },
        sendCustomMessage: async (message: unknown) => {
            feedback.push({ message, status: db.readSupervisorRequest(database, id).status });
            if (request.feedbackError) throw new Error("feedback failed");
        },
    };
    const evaluate = async (instructions: string, signal: AbortSignal) => {
        reviewed.push(instructions);
        if (request.reviewError) throw new Error("review failed");
        if (request.cancelReview) {
            db.cancelSupervisorRequest(database, id, "main", "fixture cancelled");
            return new Promise((_resolve, reject) => signal.addEventListener("abort", () => reject(new Error("review cancelled")), { once: true }));
        }
        return request.decision;
    };
    const createReviewer = api.createSupervisorInstructionReviewer as (evaluate: unknown) => unknown;
    const reviewer = request.defaultReviewer ? undefined : createReviewer(evaluate);
    const handleRequest = api.processSupervisorRequest as (...args: unknown[]) => Promise<void>;
    const resources = await import(new URL("../../../ai/src/session-resources.ts", moduleUrl).href);
    const unregister = request.cleanupError ? resources.registerSessionResourceCleanup((sessionId?: string) => {
        if (sessionId === "resident-fixture") throw new Error("fixture cleanup failed");
    }) : () => {};
    let processError: string | null = null;
    try { await handleRequest(database, claimed, session, reviewer); }
    catch (error) { processError = (error as Error).message; }
    finally { unregister(); }
    const stored = db.readSupervisorRequest(database, id);
    return { status: stored.status, response: stored.response ?? null, feedback, calls, reviewed, processError };
}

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
    calls.push({ model: { id: model.id, provider: model.provider, api: model.api }, context, options: {
        apiKey: options.apiKey ?? null, env: options.env ?? null, headers: options.headers ?? null,
        maxRetries: options.maxRetries ?? null, maxRetryDelayMs: options.maxRetryDelayMs ?? null,
        reasoning: options.reasoning ?? null, timeoutMs: options.timeoutMs ?? null,
        websocketConnectTimeoutMs: options.websocketConnectTimeoutMs ?? null,
        cwd: options.cwd ?? null, cacheRetention: options.cacheRetention ?? null,
        signal: { present: !!signal, aborted: signal?.aborted ?? null },
    } });
}

function createReviewResultStream(model: { id: string; provider: string; api: string }, response: Record<string, unknown>) {
    return { result: async () => ({
        role: "assistant", api: model.api, provider: model.provider, model: model.id,
        usage: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } },
        timestamp: 0, ...response,
    }) };
}

function createReviewStreamSimple(
    request: OracleRequest,
    responses: Record<string, unknown>[],
    controller: AbortController,
    calls: unknown[],
    started: number,
) {
    return (model: { id: string; provider: string; api: string }, context: { messages: { timestamp: number }[] }, options: Record<string, unknown>) => {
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
        stream: () => { throw new Error("unexpected raw stream"); },
        streamSimple: createReviewStreamSimple(request, responses, controller, calls, started),
    };
    const register = compat.registerApiProvider as (provider: unknown, key: string) => void;
    register(provider, "supervisor-review-test");
    const unregister = compat.unregisterApiProviders as (key: string) => void;
    return () => unregister("supervisor-review-test");
}

async function evaluateInstructions(api: Record<string, unknown>, request: OracleRequest) {
    const moduleUrl = pathToFileURL(process.argv[2]);
    const compat = await import(new URL("../../../ai/src/compat.ts", moduleUrl).href) as Record<string, unknown>;
    const responses = [...request.responses as Record<string, unknown>[]];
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
    const session = request.noFeedbackMethod ? {} : {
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
        const replyTo = request.noReplyRoute ? undefined : {
            sessionId: "asking-session", agentId: "agent-7", requestId: "request-1",
        };
        const id = db.postSupervisorRequest(database, {
            senderSessionId: "asking-session", projectId: "pi", kind: "goal_idle_review", payload: {},
            deadlineAt: "2099-01-01T00:00:00.000Z", replyTo,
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
                return new Promise((_resolve, reject) => signal.addEventListener(
                    "abort", () => reject(new Error("fixture cancellation")), { once: true },
                ));
            }
            if (request.evaluateError) throw new Error(request.evaluateError as string);
            return request.response;
        };
        const complete = api.evaluateAndCompleteSupervisorRequest as (...args: unknown[]) => Promise<void>;
        await complete(database, claimed, evaluate, "supervisor");
        const stored = db.readSupervisorRequest(database, id);
        const mailbox = db.listRuntimeMailboxMessages(database).map((message) => ({
            kind: message.kind, body: message.body, recipient: message.recipient, sender: message.sender, storeRef: message.storeRef,
        }));
        return { status: stored?.status ?? null, response: stored?.response ?? null, mailbox };
    } finally {
        rmSync(tempDir, { force: true, recursive: true });
    }
}

async function waitForServiceState(predicate: () => boolean) {
    const deadline = Date.now() + 15000;
    while (!predicate()) {
        if (Date.now() >= deadline) throw new Error("service fixture timed out");
        await new Promise((resolve) => setTimeout(resolve, 10));
    }
}

async function startCompactionHttpAndSeedTranscript(moduleUrl: URL) {
    const http = await import("node:http");
    const config = await import(new URL("../config.ts", moduleUrl).href);
    const sessions = await import(new URL("../core/session-manager.ts", moduleUrl).href);
    let remoteRequests = 0;
    const server = http.createServer((incoming, response) => {
        remoteRequests++;
        incoming.on("end", () => { response.writeHead(500).end('{"error":{"message":"unexpected remote compaction"}}'); });
        incoming.resume();
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const address = server.address();
    if (!address || typeof address === "string") throw new Error("expected HTTP fixture address");
    const modelPath = join(config.getAgentDir(), "models.json");
    const models = JSON.parse(readFileSync(modelPath, "utf8"));
    for (const provider of Object.values(models.providers) as Record<string, unknown>[]) {
        provider.api = "openai-codex-responses";
        provider.baseUrl = `http://127.0.0.1:${address.port}`;
    }
    writeFileSync(modelPath, JSON.stringify(models));
    const authPath = join(config.getAgentDir(), "auth.json");
    const auth = JSON.parse(readFileSync(authPath, "utf8"));
    for (const record of Object.values(auth) as Record<string, unknown>[]) {
        record.key = "x.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiZml4dHVyZSJ9fQ.x";
    }
    writeFileSync(authPath, JSON.stringify(auth));
    const manager = sessions.SessionManager.create(process.env.PI_KB_DIR, join(config.getAgentDir(), "supervisor-sessions"), { id: "supervisor" });
    const text = "history ".repeat(10000);
    for (let turn = 0; turn < 2; turn++) {
        manager.appendMessage({ role: "user", content: text, timestamp: 0 });
        manager.appendMessage({ role: "assistant", api: "openai-codex-responses", provider: "openai-codex", model: "gpt-6.1-sol",
            content: [{ type: "text", text }], stopReason: "stop", timestamp: 0,
            usage: { input: 180000, output: 20000, cacheRead: 0, cacheWrite: 0, totalTokens: 200000,
                cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } } });
    }
    return { remoteRequests: () => remoteRequests, close: () => new Promise<void>((resolve) => server.close(() => resolve())) };
}

async function serviceLifecycle(api: Record<string, unknown>, request: OracleRequest) {
    const moduleUrl = pathToFileURL(process.argv[2]);
    const compat = await import(new URL("../../../ai/src/compat.ts", moduleUrl).href);
    const db = await import(new URL("../core/session-control-db.ts", moduleUrl).href);
    const events = await import(new URL("../../../ai/src/utils/event-stream.ts", moduleUrl).href);
    const wake = await import(new URL("./request-wake.ts", moduleUrl).href);
    const database = db.getControlDbPath();
    const calls: string[] = [];
    const response = { kind: "continue", instructions: "Evidence is available.", reason: "bounded" };
    const compactionFixture = request.compaction ? await startCompactionHttpAndSeedTranscript(moduleUrl) : undefined;
    const provider = {
        api: request.compaction ? "openai-codex-responses" : "supervisor-review-fixture",
        stream: () => { throw new Error("unexpected raw stream"); },
        streamSimple: (model: { api: string; provider: string; id: string }, context: { systemPrompt?: string; tools?: unknown[] }) => {
            const review = context.systemPrompt?.startsWith("You are Pi's stateless Supervisor instruction veto gate.");
            const compaction = !review && context.tools === undefined;
            calls.push(review ? "review" : compaction ? "compaction" : "request");
            const message = {
                role: "assistant", api: model.api, provider: model.provider, model: model.id, timestamp: 0,
                content: review || compaction ? [{ type: "text", text: review ? "ACCEPT" : "Frozen local compaction summary." }] : [{ type: "toolCall", id: "decision", name: "supervisor_response", arguments: response }],
                stopReason: review || compaction ? "stop" : "toolUse",
                usage: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0,
                    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } },
            };
            const stream = events.createAssistantMessageEventStream();
            stream.push({ type: "start", partial: message });
            stream.push({ type: "done", reason: message.stopReason, message });
            stream.end();
            return stream;
        },
    };
    let finished = false;
    let error: string | null = null;
    const run = api.runSupervisorService as () => Promise<void>;
    const running = run().catch((failure) => { error = failure.message; }).finally(() => { finished = true; });
    try {
        await waitForServiceState(() => finished || existsSync(`${database}.supervisor-console.sock`));
        if (finished) throw new Error(`service startup failed: ${error}`);
        if (!existsSync(`${database}.supervisor.sock`)) throw new Error("wake socket did not start");
        compat.registerApiProvider(provider, "supervisor-service-test");
        const id = db.postSupervisorRequest(database, { senderSessionId: "main", projectId: "fixture", kind: "goal_idle_review",
            payload: { objective: "Verify the fixture." }, deadlineAt: "2099-01-01T00:00:00.000Z" });
        if (request.blockCompletion) {
            const sqlite = await import(new URL("../core/sqlite.ts", moduleUrl).href);
            const connection = sqlite.createSqliteDatabase(database);
            connection.exec("CREATE TRIGGER block_complete BEFORE UPDATE OF status ON supervisor_requests WHEN NEW.status = 'completed' BEGIN SELECT RAISE(ABORT, 'blocked completion'); END");
            connection.close();
        }
        wake.notifySupervisorRequest(database);
        await waitForServiceState(() => finished || db.readSupervisorRequest(database, id).status === "completed");
        if (!finished) process.kill(process.pid, "SIGTERM");
        await running;
        const stored = db.readSupervisorRequest(database, id);
        const config = await import(new URL("../config.ts", moduleUrl).href);
        const sessionDir = join(config.getAgentDir(), "supervisor-sessions");
        const compactions = readdirSync(sessionDir).filter((file) => file.endsWith(".jsonl")).flatMap((file) =>
            readFileSync(join(sessionDir, file), "utf8").trim().split("\n").map((line) => JSON.parse(line))
                .filter((entry) => entry.type === "compaction").map((entry) => ({ summary: entry.summary, fromHook: entry.fromHook ?? null })));
        return { error, calls, status: stored.status, response: stored.response ?? null,
            consoleClosed: !existsSync(`${database}.supervisor-console.sock`),
            wakeClosed: !existsSync(`${database}.supervisor.sock`), compactions,
            remoteCompactions: compactionFixture?.remoteRequests() ?? 0 };
    } finally {
        if (!finished) { process.kill(process.pid, "SIGTERM"); await running; }
        compat.unregisterApiProviders("supervisor-service-test");
        await compactionFixture?.close();
    }
}

void runOracle(async (api, request) => {
    if (request.operation === "serviceLifecycle") return serviceLifecycle(api, request);
    if (request.operation === "fileGate") {
        const block = api.blockSupervisorFileAccess as (kbDir: string, event: unknown) => unknown;
        return block(request.kbDir as string, { toolName: request.toolName, input: request.input }) ?? null;
    }
    if (request.operation === "evaluateInstructions") return evaluateInstructions(api, request);
    if (request.operation === "applyInstructionVeto") return applyInstructionVeto(api, request);
    if (request.operation === "evaluateAndComplete") return evaluateAndCompleteRequest(api, request);
    if (request.operation === "consoleSnapshot") {
        const create = api.createSupervisorConsoleSnapshot as (input: unknown) => {
            identity: { pid: number; executable: string; entrypoint?: string; instanceId: string };
        };
        const input = { cwd: request.cwd, generation: request.generation, managedBy: request.managedBy,
            session: { sessionId: request.sessionId, sessionManager: { getBranch: () => [] } } };
        const snapshot = create(input);
        if (snapshot.identity.pid !== process.pid || snapshot.identity.executable !== process.execPath || snapshot.identity.entrypoint !== process.argv[1]) {
            throw new Error("snapshot does not identify the running process");
        }
        if (!/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(snapshot.identity.instanceId)) {
            throw new Error("snapshot instance is not a v4 UUID");
        }
        if (create(input).identity.instanceId !== snapshot.identity.instanceId) throw new Error("unstable snapshot instance");
        return { ...snapshot, identity: { ...snapshot.identity, pid: 0, executable: "<executable>",
            entrypoint: "<entrypoint>", instanceId: "<uuid>" } };
    }
    if (request.operation === "processRequest") return processRequest(api, request);
    if (request.operation === "modelRequirements") {
        const create = api.createSupervisorInstructionEvaluator as (agentDir: string) => unknown;
        try {
            create(request.agentDir as string);
            return { available: true, error: null };
        } catch (error) {
            return { available: false, error: (error as Error).message };
        }
    }
    if (request.operation === "openSession") {
        const open = api.openSupervisorSession as (agentDir: string, kbDir: string, database: string) => {
            getSessionFile(): string | undefined; getSessionId(): string; getCwd(): string;
        };
        const session = open(request.agentDir as string, request.kbDir as string, request.database as string);
        const file = session.getSessionFile();
        if (!file) throw new Error("Expected resident session file");
        return {
            files: readdirSync(join(request.agentDir as string, "supervisor-sessions")).sort(),
            file: basename(file), id: session.getSessionId(), cwd: session.getCwd(),
        };
    }
    throw new Error(`Unknown supervisor main operation: ${request.operation}`);
}).catch((error: unknown) => {
    process.stderr.write(`supervisor main oracle failed: ${String(error)}\n`);
    process.exitCode = 1;
});
