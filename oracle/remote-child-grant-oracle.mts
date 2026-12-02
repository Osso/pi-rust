import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";

const PIN = "77cc3aa7991052cf2c65bff8a839d1aff8e12991";
const AGENTS = "packages/coding-agent/extensions/agents-core/src";
if (process.env.PI_APPROVED_DELTA !== "1") throw new Error("This oracle requires the exact approved delta");

function importLocked(module: string) {
	return import(pathToFileURL(selectApprovedModule(process.argv[2], module, PIN)).href);
}

const [contracts, dispatch, remote, factories, grants, wire] = await Promise.all([
	importLocked(`${AGENTS}/contracts.ts`),
	importLocked(`${AGENTS}/dispatch.ts`),
	importLocked(`${AGENTS}/remote-child-session.ts`),
	importLocked(`${AGENTS}/session-factories.ts`),
	importLocked("packages/coding-agent/src/cli/server-remote-grants.ts"),
	importLocked("packages/coding-agent/src/cli/server-wire.ts"),
]);
const storePath = selectApprovedModule(process.argv[2], `${AGENTS}/contracts.ts`, PIN);
const { MultiAgentStore } = await import(new URL("../../../src/core/multi-agent-store.ts", pathToFileURL(storePath)).href);

type ParentFixture = { parent: string; cwd: string };
type RemoteFixture = ParentFixture & { target: string; sessionId: string; prompt: string };
type SpawnFixture = RemoteFixture & { op: "spawn"; optIn: boolean | null };
type CopyFixture = ParentFixture & { op: "copy"; sessionId: string; hosts: string[]; expectedHeld: string };
type Request = SpawnFixture | CopyFixture | (RemoteFixture & { op: "reattach" }) | { op: "inspect"; cases?: unknown[] };

function privateGrantDir(): string {
	const dir = process.env.PI_CODING_AGENT_DIR;
	if (!dir || dirname(dir) !== process.env.TMPDIR) throw new Error("Expected a private temporary grant fixture");
	return dir;
}

function requireInertSocket(): void {
	const runtimeDir = process.env.XDG_RUNTIME_DIR;
	if (!runtimeDir) throw new Error("Expected a private fixture socket");
	const state = dirname(runtimeDir);
	if (runtimeDir !== join(state, "run") || process.env.HOME !== join(state, "home")) {
		throw new Error("Expected the test runner's private socket directory");
	}
}

function fixtureContext(request: ParentFixture) {
	return {
		cwd: request.cwd,
		sessionManager: {
			getSessionId: () => request.parent,
			getSessionDir: () => request.cwd,
			getSessionFile: () => undefined,
			getLeafId: () => undefined,
		},
		settingsManager: {
			getMergedSettings: () => ({ server: { hub: wire.serverHostId(), hubCommand: [] } }),
			getAgentProfile: () => undefined,
		},
	};
}

async function probeSpawn(request: SpawnFixture) {
	requireInertSocket();
	const dir = privateGrantDir();
	const store = new MultiAgentStore();
	store.persistence = { controlDbPath: join(dir, "control.db"), sessionPath: join(dir, "parent.jsonl") };
	const dispatches = new Map();
	const params = { host: request.target, prompt: request.prompt, displayName: "Fixture child" };
	const options = request.optIn === null ? params : { ...params, grantHostAccess: request.optIn };
	const refuseLocal = () => {
		throw new Error("The inert remote child used a local factory");
	};
	const result = await dispatch.spawnAgent(
		store, refuseLocal, dispatches, new Map(), options, fixtureContext(request),
		{ notify: () => undefined }, new Map(), new Map(),
	);
	await dispatches.get(result.details.agent.id);
	return { dispatched: result.details.dispatched, error: result.details.agent.error?.message ?? null };
}

async function probeReattach(request: RemoteFixture) {
	requireInertSocket();
	privateGrantDir();
	const agent = {
		id: "inert-child",
		lifecycle: "running",
		transcript: { host: request.target, sessionId: request.sessionId },
	};
	const attach = remote.createRemoteAttachedSessionFactory({ getAgent: () => agent });
	try {
		const child = await attach({ agent, ctx: fixtureContext(request) });
		await child.prompt(request.prompt);
		await child.dispose();
		return { error: null };
	} catch (error) {
		if (!(error instanceof Error)) throw error;
		return { error: error.message };
	}
}

function inspectContract(cases: unknown[]) {
	const errors = cases.map((params) => {
		try {
			contracts.requireSpawnAgentParams(params);
			return null;
		} catch (error) {
			if (!(error instanceof Error)) throw error;
			return error.message;
		}
	});
	return { schema: contracts.spawnAgentSchema, errors };
}

function copyHeld(request: CopyFixture) {
	privateGrantDir();
	const { sessionManager } = factories.createChildSessionManager({
		agent: { cwd: request.cwd, displayName: "Fixture child" },
		context: "fresh",
		ctx: fixtureContext(request),
		options: { createSessionManager: () => ({ getSessionId: () => request.sessionId }) },
	});
	return request.hosts.map((host) => {
		const copied = grants.readHeldRemoteGrant(sessionManager.getSessionId(), host);
		return copied === request.expectedHeld;
	});
}

function probe(request: Request) {
	switch (request.op) {
		case "spawn": return probeSpawn(request);
		case "reattach": return probeReattach(request);
		case "inspect": return inspectContract(request.cases ?? []);
		case "copy": return copyHeld(request);
	}
}

for await (const line of createInterface({ input: process.stdin })) {
	try {
		const request = JSON.parse(line) as Request;
		console.log(JSON.stringify(await probe(request)));
	} catch {
		// Do not echo requests or error data that could contain fixture secrets.
		throw new Error("Pinned child grant oracle failed");
	}
}
