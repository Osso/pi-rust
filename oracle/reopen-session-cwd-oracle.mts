import { dirname } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";

const pinned = process.argv[2];
if (!pinned) throw new Error("coding-agent source root required");
const runtimeModule = selectApprovedModule(
	`${pinned}/core/agent-session-runtime.ts`,
	"packages/coding-agent/src/core/agent-session-runtime.ts",
);
const source = dirname(dirname(runtimeModule));
const { AgentSessionRuntime } = await import(pathToFileURL(runtimeModule).href);
const { SessionManager } = await import(pathToFileURL(`${source}/core/session-manager.ts`).href);
const { MissingSessionCwdError, reopenSessionWithCwd } = await import(
	pathToFileURL(`${source}/core/session-cwd.ts`).href
);
const { readSessionMetadata } = await import(pathToFileURL(`${source}/core/session-control-db.ts`).href);

type Manager = InstanceType<typeof SessionManager>;
type Request = {
	op: "switch" | "import" | "restart" | "fork" | "reopen" | "read";
	root: string;
	sessionFile: string;
	controlDbPath: string;
	selectedCwd: string;
	headerCwd: string;
	cwdOverride?: string;
};

function readSnapshot(manager: Manager, db: string) {
	const sessionFile = manager.getSessionFile();
	return {
		sessionFile,
		cwd: manager.getCwd(),
		controlDbPath: manager.getMetadataControlDbPath() ?? null,
		storedCwd: readSessionMetadata(db, sessionFile)?.cwd ?? null,
		headerCwd: manager.getHeader()?.cwd ?? null,
	};
}

function sessionFor(manager: Manager) {
	return {
		sessionManager: manager,
		sessionFile: manager.getSessionFile(),
		cwd: manager.getCwd(),
		isStreaming: false,
		noSupervisor: false,
		detachAllRunningTools() {},
	};
}

async function replaceSession(request: Request) {
	const db = request.controlDbPath;
	const current =
		request.op === "restart" || request.op === "fork"
			? SessionManager.open(request.sessionFile)
			: SessionManager.create(request.root, dirname(request.sessionFile));
	current.setMetadataControlDbPath(db);
	current.persistForRecovery();

	const runtime = Object.create(AgentSessionRuntime.prototype);
	runtime.lifecycleTransitionTail = Promise.resolve();
	runtime._session = sessionFor(current);
	runtime._services = { cwd: current.getCwd(), agentDir: request.root };
	runtime.emitBeforeSwitch = async () => ({ cancelled: false });
	runtime.emitBeforeFork = async () => ({ cancelled: false });
	runtime.teardownCurrent = async () => {};
	runtime.finishSessionReplacement = async () => {};
	let factory: { cwd: string; managerCwd: string; controlDbPath: string | null } | undefined;
	runtime.createRuntime = async (options: { cwd: string; sessionManager: Manager }) => {
		const manager = options.sessionManager;
		factory = {
			cwd: options.cwd,
			managerCwd: manager.getCwd(),
			controlDbPath: manager.getMetadataControlDbPath() ?? null,
		};
		// Reattach as the CLI runtime factory does, after observing its actual inputs.
		manager.setMetadataControlDbPath(db);
		return { session: sessionFor(manager), services: { cwd: options.cwd, agentDir: request.root } };
	};
	runtime.apply = (result: { session: unknown; services: unknown }) => {
		runtime._session = result.session;
		runtime._services = result.services;
	};

	await invokeReplacement(runtime, request, current);
	return { ok: true, factory, runtimeCwd: runtime.cwd, ...readSnapshot(runtime.session.sessionManager, db) };
}

async function invokeReplacement(
	runtime: InstanceType<typeof AgentSessionRuntime>,
	request: Request,
	current: Manager,
) {
	let result: { cancelled: boolean };
	switch (request.op) {
		case "switch":
			result = await runtime.switchSession(request.sessionFile, { cwdOverride: request.selectedCwd });
			break;
		case "import":
			result = await runtime.importFromJsonl(request.sessionFile);
			break;
		case "restart":
			await runtime.restart();
			return;
		case "fork":
			result = await runtime.fork(current.getLeafId(), { position: "at" });
			break;
		default:
			throw new Error(`Unsupported replacement operation: ${request.op}`);
	}
	if (result.cancelled) throw new Error(`unexpected ${request.op} cancellation`);
}

async function runProbe(request: Request) {
	if (request.op === "read") {
		const manager = SessionManager.open(
			request.sessionFile,
			undefined,
			request.cwdOverride,
			request.controlDbPath,
		);
		return readSnapshot(manager, request.controlDbPath);
	}
	if (request.op === "reopen") {
		const manager = reopenSessionWithCwd(
			{
				sessionFile: request.sessionFile,
				sessionCwd: request.headerCwd,
				fallbackCwd: request.selectedCwd,
			},
			undefined,
			request.selectedCwd,
			request.controlDbPath,
		);
		return readSnapshot(manager, request.controlDbPath);
	}
	try {
		return await replaceSession(request);
	} catch (error) {
		if (!(error instanceof Error)) throw error;
		if (!(error instanceof MissingSessionCwdError) || !("issue" in error)) throw error;
		return { ok: false, name: error.name, issue: error.issue, message: error.message };
	}
}

for await (const line of createInterface({ input: process.stdin })) {
	console.log(JSON.stringify(await runProbe(JSON.parse(line) as Request)));
}
