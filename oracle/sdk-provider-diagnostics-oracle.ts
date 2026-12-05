import { mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import { writeFinalStdout } from "./final-output.mjs";

type Session = {
	dispose(): void;
	agent: { state: { messages: Array<{ errorMessage?: string }> } };
	prompt(text: string): Promise<unknown>;
};
type Stream = { push(event: object): void };
type ProbePaths = { cwd: string; agentDir: string };
type CaptureModel = {
	id: string;
	name: string;
	api: string;
	provider: string;
	baseUrl: string;
	reasoning: boolean;
	input: string[];
	cost: {
		input: number;
		output: number;
		cacheRead: number;
		cacheWrite: number;
	};
	contextWindow: number;
	maxTokens: number;
};
type DiagnosticProviderRegistry = {
	registerProvider(
		name: string,
		config: {
			api: string;
			streamSimple: (
				model: CaptureModel,
				context: unknown,
				options?: {
					onDiagnostic?: (event: object, model: CaptureModel) => void;
				},
			) => Stream;
		},
	): void;
	unregisterProvider(name: string): void;
};
type SourceModules = Awaited<ReturnType<typeof loadSourceModules>>;
type SessionFixture = {
	session: Session;
	getCalls(): number;
	unregister(): void;
};

function readSourceModule(): string {
	const sourceModule = process.argv[2];
	if (sourceModule === undefined) {
		throw new Error("SDK session retry oracle requires a source module");
	}
	return sourceModule;
}

async function loadSourceModules(core: string) {
	const load = (name: string) => import(pathToFileURL(join(core, name)).href);
	const [sdk, auth, models, sessions, settings, ai] = await Promise.all([
		load("sdk.ts"),
		load("auth-storage.ts"),
		load("model-registry.ts"),
		load("session-manager.ts"),
		load("settings-manager.ts"),
		load("../../../ai/src/index.ts"),
	]);
	return {
		createAgentSession: sdk.createAgentSession,
		AuthStorage: auth.AuthStorage,
		ModelRegistry: models.ModelRegistry,
		SessionManager: sessions.SessionManager,
		SettingsManager: settings.SettingsManager,
		createAssistantMessageEventStream: ai.createAssistantMessageEventStream,
	};
}

function createCaptureModel(): CaptureModel {
	return {
		id: "capture-model",
		name: "Capture Model",
		api: "openai-codex-responses",
		provider: "diagnostics-capture",
		baseUrl: "https://capture.invalid/v1",
		reasoning: false,
		input: ["text"],
		cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
		contextWindow: 128000,
		maxTokens: 4096,
	};
}

function createErrorDiagnostic(sensitive: string): object {
	return {
		phase: "error",
		timestamp: 1791525600000,
		elapsedMs: 42,
		transport: "websocket",
		attempt: 1,
		failureKind: "api",
		upstreamErrorCode: "server_error",
		requestId: "13b5c7b6-a625-40c7-bcd5-295dd5895a75",
		payload: sensitive,
	};
}

function createErrorMessage(model: CaptureModel, sensitive: string) {
	return {
		role: "assistant",
		content: [],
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
		stopReason: "error",
		errorMessage: `An error occurred. You can retry your request. ${sensitive}`,
		timestamp: Date.now(),
	};
}

function createErrorStream(
	model: CaptureModel,
	sensitive: string,
	createAssistantMessageEventStream: () => Stream,
): Stream {
	const message = createErrorMessage(model, sensitive);
	const stream = createAssistantMessageEventStream();
	stream.push({ type: "start", partial: message });
	stream.push({ type: "error", reason: "error", error: message });
	return stream;
}

function registerDiagnosticsProvider(
	registry: DiagnosticProviderRegistry,
	model: CaptureModel,
	sensitive: string,
	createAssistantMessageEventStream: () => Stream,
): () => number {
	let calls = 0;
	registry.registerProvider(model.provider, {
		api: model.api,
		streamSimple: (callbackModel, _context, options) => {
			calls += 1;
			options?.onDiagnostic?.(createErrorDiagnostic(sensitive), callbackModel);
			return createErrorStream(
				callbackModel,
				sensitive,
				createAssistantMessageEventStream,
			);
		},
	});
	return () => calls;
}

async function createSessionFixture(
	modules: SourceModules,
	paths: ProbePaths,
	model: CaptureModel,
	sensitive: string,
): Promise<SessionFixture> {
	const authStorage = modules.AuthStorage.create(
		join(paths.agentDir, "auth.json"),
	);
	authStorage.setRuntimeApiKey(model.provider, sensitive);
	const registry = modules.ModelRegistry.create(
		authStorage,
		join(paths.agentDir, "models.json"),
	);
	const getCalls = registerDiagnosticsProvider(
		registry,
		model,
		sensitive,
		modules.createAssistantMessageEventStream,
	);
	const created = await modules.createAgentSession({
		cwd: paths.cwd,
		agentDir: paths.agentDir,
		model,
		authStorage,
		modelRegistry: registry,
		sessionManager: modules.SessionManager.inMemory(paths.cwd),
		noSupervisor: true,
		noTools: "all",
		settingsManager: modules.SettingsManager.inMemory({
			retry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
		}),
	});
	return {
		session: created.session as Session,
		getCalls,
		unregister: () => registry.unregisterProvider(model.provider),
	};
}

function createProbePaths(directory: string): ProbePaths {
	const paths = {
		cwd: join(directory, "project"),
		agentDir: join(directory, "agent"),
	};
	mkdirSync(paths.cwd);
	mkdirSync(paths.agentDir);
	return paths;
}

function readDiagnosticRecords(file: string): unknown[] {
	return readFileSync(file, "utf8")
		.trim()
		.split("\n")
		.map((line) => JSON.parse(line));
}

async function runProbe(
	sourceModule: string,
	directory: string,
): Promise<void> {
	const modules = await loadSourceModules(dirname(sourceModule));
	const sensitive = "secret-prompt-body-cookie-authorization-token";
	const fixture = await createSessionFixture(
		modules,
		createProbePaths(directory),
		createCaptureModel(),
		sensitive,
	);
	try {
		await fixture.session.prompt(sensitive);
		const file = join(
			directory,
			"agent",
			"logs",
			"provider-diagnostics",
			"codex.jsonl",
		);
		const finalMessage = fixture.session.agent.state.messages.at(-1);
		writeFinalStdout(`${JSON.stringify({
			calls: fixture.getCalls(),
			finalErrorContainsSensitive:
				finalMessage?.errorMessage?.includes(sensitive) ?? false,
			records: readDiagnosticRecords(file),
		})}\n`);
	} finally {
		fixture.session.dispose();
		fixture.unregister();
	}
}

async function main(): Promise<void> {
	const directory = mkdtempSync(join(tmpdir(), "pi-sdk-session-retry-"));
	try {
		await runProbe(readSourceModule(), directory);
	} finally {
		rmSync(directory, { recursive: true, force: true });
	}
}

void main().catch((error: unknown) => {
	const message = error instanceof Error ? error.message : String(error);
	process.stderr.write(`SDK session retry oracle failed: ${message}\n`);
	process.exitCode = 1;
});
