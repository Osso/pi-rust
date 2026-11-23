import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

interface Request {
	operation: "archive-and-import" | "import-existing";
	homeDir: string;
	sessionDir: string;
	projectDir: string;
	id: string;
}

const sourceRoot = process.argv[2];
if (!sourceRoot) throw new Error("coding-agent source root required");
const { importExternalSessionAlias } = await import(
	pathToFileURL(join(sourceRoot, "core/external-session-importer.ts")).href
);
const { archiveSessionFile } = await import(
	pathToFileURL(join(sourceRoot, "core/session-archive-storage.ts")).href
);
const { readSessionTranscriptBytes } = await import(
	pathToFileURL(join(sourceRoot, "core/session-transcript.ts")).href
);

function writeCodexFixture(request: Request): void {
	const sourceDirectory = join(request.homeDir, ".codex/sessions/2026");
	mkdirSync(sourceDirectory, { recursive: true });
	const metadata = JSON.stringify({
		type: "session_meta",
		payload: { id: request.id, cwd: request.projectDir },
	});
	writeFileSync(join(sourceDirectory, `rollout-${request.id}.jsonl`), `${metadata}\n`);
}

function writePiTranscript(path: string, id: string, projectDir: string): void {
	const entries = [
		{
			type: "session",
			version: 3,
			id: `codex-${id}`,
			timestamp: "2026-05-01T03:47:00.000Z",
			cwd: projectDir,
		},
		{
			type: "custom",
			customType: "pi-only",
			id: "pi-only-entry",
			parentId: null,
			timestamp: "2026-05-01T03:47:01.000Z",
		},
	];
	writeFileSync(path, `${entries.map((entry) => JSON.stringify(entry)).join("\n")}\n`);
}

for await (const line of createInterface({ input: process.stdin })) {
	const request = JSON.parse(line) as Request;
	writeCodexFixture(request);
	mkdirSync(request.sessionDir, { recursive: true });
	const destinationPath = join(request.sessionDir, `codex-${request.id}.jsonl`);
	const archivedPath = `${destinationPath}.zst`;
	if (request.operation === "archive-and-import") {
		writePiTranscript(destinationPath, request.id, request.projectDir);
		archiveSessionFile(destinationPath);
	}
	const before = readSessionTranscriptBytes(destinationPath).toString("utf8");
	const imported = await importExternalSessionAlias(`codex/${request.id}`, {
		homeDir: request.homeDir,
		sessionDir: request.sessionDir,
	});
	const after = readSessionTranscriptBytes(destinationPath).toString("utf8");
	console.log(
		JSON.stringify({
			path: imported?.path ?? null,
			archivedPath,
			plainExists: existsSync(destinationPath),
			archiveExists: existsSync(archivedPath),
			before,
			after,
		}),
	);
}
