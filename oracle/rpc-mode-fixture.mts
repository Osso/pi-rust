import { appendFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

type FixtureResources = { getExtensions(): unknown };
type RpcContext = {
	mode: string;
	shutdown(): void;
	switchSession(sessionPath: string): Promise<{ cancelled: boolean }>;
	showApprovalSelector(): void;
	showSandboxSelector(): void;
	toolDetachRegistry?: { register(handle: { detach(): boolean }): () => void };
	ui: {
		notify(message: string, type?: "info" | "warning" | "error"): void;
		setWidget(
			key: string,
			content?: string[],
			opts?: { placement: "aboveEditor" | "belowEditor" },
		): void;
		setTitle(title: string): void;
		setEditorText(text: string): void;
		pasteToEditor(text: string): void;
		getEditorText(): string;
		select(
			title: string,
			options: string[],
			opts?: { timeout?: number },
		): Promise<string | undefined>;
		confirm(title: string, message: string): Promise<boolean>;
		input(title: string): Promise<string | undefined>;
		editor(title: string): Promise<string | undefined>;
		questions(
			questions: Array<{
				question: string;
				header?: string;
				options?: Array<{ label: string; description?: string; preview?: string }>;
				multiSelect?: boolean;
			}>,
			options?: { timeout?: number; blocking?: boolean; toolCallId?: string },
		): Promise<{ answers: Record<string, string>; cancelled: boolean }>;
		setWorkingMessage(message?: string): void;
		setStatus(
			key: string,
			status: string | undefined | ((view: undefined) => string | undefined),
		): void;
	};
};
type FixtureApi = {
	on(
		event: "input",
		handler: (event: { images?: unknown }) => Promise<{ action: "handled" }>,
	): void;
	appendEntry(customType: string, data?: unknown): void;
	registerCommand(
		name: string,
		command: { handler(args: string, context: RpcContext): Promise<void> },
	): void;
	on(
		event: "user_bash",
		handler: (event: unknown, context: RpcContext) => Promise<unknown>,
	): void;
	on(
		event: "session_shutdown",
		handler: (event: unknown, context: RpcContext) => Promise<void>,
	): void;
	on(
		event: "session_start",
		handler: (event: unknown, context: RpcContext) => Promise<void>,
	): void;
};

export async function configureRpcResources(
	resources: FixtureResources,
	source: string,
	cwd: string,
) {
	const encoded = process.env.PI_HARNESS_RPC_FIXTURE;
	if (encoded === undefined) return;
	const config = JSON.parse(encoded) as {
		status?: "value" | "omit" | "throw";
		imagesProbe?: boolean;
		bashHook?: boolean;
		bashHookResult?: boolean;
		bashHookOperations?: boolean;
		bashHookThrow?: boolean;
		bashHookInvalid?: boolean;
		startupDialog?: boolean;
		askSecret?: boolean;
		defaultFooter?: boolean;
		sessionAutoname?: boolean;
		detachProbe?: boolean;
		stdoutProbe?: boolean;
		earlySignal?: "SIGINT" | "SIGTERM" | "SIGHUP";
		pendingShutdown?: boolean;
		shutdownFlood?: boolean;
		uiProbe?: boolean;
		questionsProbe?: boolean;
		questionsTimeout?: number;
		questionsReview?: boolean;
		questionsEscalate?: boolean;
		stateProbe?: boolean;
		fireProbe?: boolean;
		shutdownCommand?: boolean;
		switchProbe?: boolean;
		uiTimeout?: number;
		selectorProbe?: "approval" | "sandbox";
	};
	const root = process.env.PI_HARNESS_RPC_ROOT;
	if (root === undefined) throw new Error("RPC fixture root required");
	const loader = await import(
		pathToFileURL(join(source, "core/extensions/loader.ts")).href
	);
	const events = await import(
		pathToFileURL(join(source, "core/event-bus.ts")).href
	);
	const outputGuard = await import(
		pathToFileURL(join(source, "core/output-guard.ts")).href
	);
	const runtime = loader.createExtensionRuntime();
	const askSecret = config.askSecret
		? (await import(pathToFileURL(join(source, "../extensions/ask-secret/src/index.ts")).href)).default
		: undefined;
	const defaultFooter = config.defaultFooter
		? (await import(pathToFileURL(join(source, "../extensions/default-footer/src/index.ts")).href)).default
		: undefined;
	const sessionAutoname = config.sessionAutoname
		? (await import(pathToFileURL(join(source, "../extensions/session-autoname/src/index.ts")).href)).default
		: undefined;
	const extension = await loader.loadExtensionFromFactory(
		(api: FixtureApi) => {
			askSecret?.(api);
			defaultFooter?.(api);
			sessionAutoname?.(api);
			if (config.detachProbe)
				api.registerCommand("rpc-detach-fixture", {
					handler: async (_args, context) => {
						const registry = context.toolDetachRegistry;
						if (!registry) throw new Error("missing fixture detach registry");
						const detached = Promise.withResolvers<void>();
						const unregister = registry.register({ detach: () => {
							detached.resolve();
							return true;
						} });
						context.ui.notify("ready to detach");
						try {
							await detached.promise;
						} finally {
							unregister();
						}
					},
				});
			if (config.imagesProbe)
				api.on("input", async (event) => {
					appendFileSync(
						join(root, "images-report.jsonl"),
						`${JSON.stringify(event.images === undefined ? "absent" : event.images)}\n`,
					);
					return { action: "handled" };
				});
			if (config.shutdownCommand)
				api.registerCommand("rpc-shutdown-fixture", {
					handler: async (_args, context) => {
						context.shutdown();
					},
				});
			if (config.switchProbe)
				api.registerCommand("rpc-switch-fixture", {
					handler: async (path, context) => {
						await context.switchSession(path);
					},
				});
			if (config.fireProbe)
				api.registerCommand("rpc-fire-fixture", {
					handler: async (_args, context) => {
						context.ui.setWorkingMessage("working");
						context.ui.setWorkingMessage(undefined);
						context.ui.notify("notice-\ud800");
						context.ui.notify("warning", "warning");
						context.ui.setStatus("clear", undefined);
						context.ui.setStatus("text", "status-\udc00");
						context.ui.setWidget("clear");
						context.ui.setWidget("lines", ["one", "two-\ud800"], {
							placement: "belowEditor",
						});
						context.ui.setTitle("title-\udc00");
						context.ui.setEditorText("editor-\ud800");
						context.ui.pasteToEditor("paste-\udc00");
						writeFileSync(
							join(root, "fire-report.json"),
							JSON.stringify({ editor: context.ui.getEditorText() }),
						);
					},
				});
			if (config.selectorProbe)
				api.registerCommand("rpc-selectors-fixture", {
					handler: async (_args, context) => {
						if (config.selectorProbe === "approval") context.showApprovalSelector();
						else context.showSandboxSelector();
					},
				});
			if (config.uiProbe)
				api.registerCommand("rpc-ui-fixture", {
					handler: async (_args, context) => {
						const selected = await context.ui.select("select", ["one", "two"], {
							timeout: config.uiTimeout,
						});
						writeFileSync(
							join(root, "ui-selected.json"),
							JSON.stringify({ value: selected ?? null }),
						);
						const confirmed = await context.ui.confirm("confirm", "message");
						const input = await context.ui.input("input");
						const editor = await context.ui.editor("editor");
						writeFileSync(
							join(root, "ui-report.json"),
							JSON.stringify({ values: [selected, confirmed, input, editor] }),
						);
					},
				});
			if (config.stateProbe)
				api.registerCommand("rpc-state-fixture", {
					handler: async (_args, context) => {
						context.ui.setStatus("goal", "Goal: fix the footer");
						context.ui.setStatus("bwrap", "bwrap: workspace");
						context.ui.setStatus("old", "remove me");
						context.ui.setStatus("old", undefined);
						api.appendEntry("supervisor-status", { message: "Waiting for Supervisor…", displayId: "d1" });
						api.appendEntry("other-entry", { value: 1 });
						api.appendEntry("supervisor-status", { message: "Continue.", displayId: "d1" });
					},
				});
			if (config.questionsProbe)
				api.registerCommand("rpc-questions-fixture", {
					handler: async (_args, context) => {
						const escalated = config.questionsEscalate
							? new Promise<void>((resolve) => setTimeout(resolve, 10))
							: undefined;
						const result = await context.ui.questions(
							[
								{
									question: "Favorite color?",
									header: "Color",
									options: [{ label: "Blue", description: "Cool", preview: "#0000ff" }],
									multiSelect: false,
								},
							],
							{
								blocking: true,
								toolCallId: "tool-42",
								timeout: config.questionsTimeout,
								...(config.questionsReview ? { review: "supervisor" as const } : {}),
								...(escalated ? { escalated } : {}),
							},
						);
						writeFileSync(join(root, "questions-report.json"), JSON.stringify(result));
					},
				});
			if (config.shutdownFlood)
				api.registerCommand("rpc-flood-signal", {
					handler: async (_args, context) => {
						context.ui.notify("x".repeat(512 * 1024));
						const signal = config.earlySignal;
						if (!signal) throw new Error("flood fixture requires signal");
						process.nextTick(() => process.kill(process.pid, signal));
					},
				});
			if (config.earlySignal)
				api.on("session_shutdown", async () => {
					writeFileSync(
						join(root, "rpc-shutdown.json"),
						JSON.stringify({ disposed: true }),
					);
					if (config.pendingShutdown) {
						writeFileSync(
							join(root, "rpc-shutdown-ready.json"),
							JSON.stringify({ pid: process.pid }),
						);
						await new Promise<void>(() => {});
					}
				});
			if (
				config.bashHook ||
				config.bashHookResult ||
				config.bashHookOperations ||
				config.bashHookThrow ||
				config.bashHookInvalid
			)
				api.on("user_bash", async (event) => {
					appendFileSync(
						join(root, "bash-hook.jsonl"),
						`${JSON.stringify(event)}\n`,
					);
					if (config.bashHookThrow) throw new Error("rpc bash hook failed");
					if (config.bashHookInvalid)
						return {
							result: { output: 17, exitCode: 0, cancelled: false, truncated: false },
						};
					if (config.bashHookResult)
						return {
							result: {
								output: "handled output",
								exitCode: 17,
								cancelled: false,
								truncated: false,
							},
						};
					if (config.bashHookOperations)
						return {
							operations: {
								exec: async (
									command: string,
									cwd: string,
									options: { onData: (data: Buffer) => void },
								) => {
									writeFileSync(
										join(root, "bash-operations.json"),
										JSON.stringify({ command, cwd }),
									);
									options.onData(Buffer.from("operations output\n"));
									return { exitCode: 7 };
								},
							},
						};
					return undefined;
				});
			api.on("session_start", async (_event, context) => {
				if (context.mode !== "rpc") return;
				const signal = config.earlySignal;
				if (signal && !config.shutdownFlood)
					process.nextTick(() => process.kill(process.pid, signal));
				if (config.stdoutProbe)
					writeFileSync(
						join(root, "stdout-probe.json"),
						JSON.stringify({ takenOver: outputGuard.isStdoutTakenOver() }),
					);
				if (config.startupDialog) {
					const selected = await context.ui.select("startup select", ["one", "two"]);
					writeFileSync(
						join(root, "startup-dialog.json"),
						JSON.stringify({ value: selected ?? null }),
					);
				}
				if (config.status === undefined) return;
				try {
					context.ui.setStatus("callable-status", (view) => {
						appendFileSync(
							join(root, "status-calls.jsonl"),
							`${JSON.stringify(view ?? null)}\n`,
						);
						if (config.status === "throw")
							throw Object.assign(new TypeError("rpc-status-\ud800"), {
								code: "ESTATUS",
							});
						return config.status === "omit" ? undefined : "rpc-value-\udc00";
					});
					writeFileSync(
						join(root, "status-report.json"),
						JSON.stringify({ returned: true }),
					);
				} catch (error) {
					if (!(error instanceof Error)) throw error;
					writeFileSync(
						join(root, "status-report.json"),
						JSON.stringify({
							rejected: Object.assign(
								{ name: error.name, message: error.message },
								error,
							),
						}),
					);
					throw error;
				}
			});
		},
		cwd,
		events.createEventBus(),
		runtime,
		"<rpc-fixture>",
	);
	resources.getExtensions = () => ({
		extensions: [extension],
		errors: [],
		runtime,
	});
}
