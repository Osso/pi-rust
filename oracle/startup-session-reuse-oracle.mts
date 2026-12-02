import { dirname } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";

const pinned = process.argv[2];
if (!pinned) throw new Error("open-session source module required");
const openModule = selectApprovedModule(pinned, "packages/coding-agent/src/cli/open-session.ts");
const source = dirname(dirname(openModule));
const { openSessionOrExit } = await import(pathToFileURL(openModule).href);
const { SessionManager } = await import(pathToFileURL(`${source}/core/session-manager.ts`).href);
const { readSessionMetadata } = await import(pathToFileURL(`${source}/core/session-control-db.ts`).href);

type Request = {
	op: "seed" | "open" | "existing-id";
	sessionFile: string;
	sessionId: string;
	sessionDir: string;
	headerCwd: string;
	cwd: string;
	controlDbPath: string;
	name: string;
};

function snapshot(manager: InstanceType<typeof SessionManager>, db: string) {
	const sessionFile = manager.getSessionFile();
	const metadata = readSessionMetadata(db, sessionFile);
	return {
		sessionFile,
		sessionId: manager.getSessionId(),
		cwd: manager.getCwd(),
		controlDbPath: manager.getMetadataControlDbPath() ?? null,
		name: manager.getSessionName() ?? null,
		headerCwd: manager.getHeader()?.cwd ?? null,
		storedCwd: metadata?.cwd ?? null,
		storedName: metadata?.name ?? null,
	};
}

function seedSession(request: Request) {
	const manager = SessionManager.create(request.headerCwd, request.sessionDir, { id: request.sessionId });
	manager.appendMessage({ role: "user", content: "Startup selection fixture", timestamp: 1 });
	manager.persistForRecovery();
	manager.setMetadataControlDbPath(request.controlDbPath, { cwdOverride: request.cwd });
	manager.setSessionName(request.name);
	return manager;
}

async function openExistingId(request: Request) {
	const sessions = await SessionManager.list(request.cwd, request.sessionDir, undefined, request.controlDbPath);
	const existing = sessions.find((session) => session.id === request.sessionId);
	if (!existing) throw new Error(`Missing indexed fixture ${request.sessionId}`);
	return SessionManager.open(existing.path, request.sessionDir, undefined, request.controlDbPath);
}

async function runProbe(request: Request) {
	if (request.op === "seed") return snapshot(seedSession(request), request.controlDbPath);
	if (request.op === "existing-id") return snapshot(await openExistingId(request), request.controlDbPath);
	const manager = openSessionOrExit(request.sessionFile, request.cwd, request.sessionDir, request.controlDbPath, true);
	return snapshot(manager, request.controlDbPath);
}

for await (const line of createInterface({ input: process.stdin })) {
	console.log(JSON.stringify(await runProbe(JSON.parse(line) as Request)));
}
