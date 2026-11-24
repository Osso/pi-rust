import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import { runOracle } from "./coding-agent-utils-oracle-support.ts";

type ToolApi = {
	createAskSupervisorToolDefinition(): {
		execute(
			id: string,
			params: unknown,
			signal: AbortSignal | undefined,
			update: (value: unknown) => void,
			context: unknown,
		): Promise<unknown>;
	};
};
type SessionApi = {
	SessionManager: { inMemory(cwd: string, options: { id: string }): unknown };
};
type RuntimeMailboxApi = {
	registerRuntimeMailboxListener(
		controlDbPath: string,
		recipient: { sessionId: string; agentId: string | null },
		pid: number,
	): unknown;
};
type ProjectResolverApi = {
	DEFAULT_SUPERVISOR_KB_DIR: string;
	resolveSupervisorProjectForCwd(cwd: string, kbDir: string): string;
};
type AvailabilityApi = {
	ensureSupervisorAvailable(input: { controlDbPath: string }): Promise<unknown>;
};
async function loadSibling(relative: string): Promise<unknown> {
	const source = process.argv[2];
	if (!source)
		throw new Error("ask supervisor oracle requires a source module");
	return import(pathToFileURL(join(dirname(source), relative)).href);
}

void runOracle(async (module, request) => {
	const requestContext = {
		cwd: request.cwd,
		controlDbPath: request.controlDbPath,
		sender: request.sender,
	};
	process.stderr.write(`ask-supervisor oracle received ${JSON.stringify(requestContext)}\n`);
	const sessions = (await loadSibling("../session-manager.ts")) as SessionApi;
	const updates: unknown[] = [];
	const context = {
		cwd: request.cwd,
		controlDbPath: request.controlDbPath,
		sessionManager: sessions.SessionManager.inMemory(request.cwd as string, {
			id: request.sender as string,
		}),
	};
	// The oracle runs without an AgentSession, so register the runtime that owns this mailbox.
	const mailbox = (await loadSibling("../session-control-db.ts")) as RuntimeMailboxApi;
	mailbox.registerRuntimeMailboxListener(
		request.controlDbPath as string,
		{ sessionId: request.sender as string, agentId: null },
		process.pid,
	);
	process.stderr.write("ask-supervisor oracle registered requester mailbox\n");
	const projectResolver = (await loadSibling("../../supervisor/project-resolver.ts")) as ProjectResolverApi;
	const projectId = projectResolver.resolveSupervisorProjectForCwd(
		request.cwd as string,
		projectResolver.DEFAULT_SUPERVISOR_KB_DIR,
	);
	process.stderr.write(`ask-supervisor oracle resolved project ${projectId}\n`);
	const availability = (await loadSibling("../../supervisor/ensure-running.ts")) as AvailabilityApi;
	try {
		const address = await availability.ensureSupervisorAvailable({
			controlDbPath: request.controlDbPath as string,
		});
		process.stderr.write(`ask-supervisor oracle resolved Supervisor ${JSON.stringify(address)}\n`);
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		process.stderr.write(`ask-supervisor oracle availability error ${message}\n`);
	}
	try {
		process.stderr.write("ask-supervisor oracle executing tool\n");
		const result = await (module as unknown as ToolApi)
			.createAskSupervisorToolDefinition()
			.execute(
				"advisory",
				request.params,
				request.aborted ? AbortSignal.abort("ignored") : undefined,
				(value) => updates.push(value),
				context,
			);
		process.stderr.write("ask-supervisor oracle tool returned\n");
		return { ok: true, result, updates };
	} catch (error) {
		if (!(error instanceof Error)) throw error;
		return { ok: false, error: error.message, updates };
	}
}).catch((error: unknown) => {
	process.stderr.write(`ask supervisor oracle failed: ${String(error)}\n`);
	process.exitCode = 1;
});
