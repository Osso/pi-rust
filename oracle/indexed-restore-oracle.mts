import fs, { mkdirSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { dirname } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import type { WritableSessionMetadata } from "@pi-oracle-source/coding-agent/src/core/session-control-db.ts";
import type { SessionManager as Manager } from "@pi-oracle-source/coding-agent/src/core/session-manager.ts";
import { selectApprovedModule } from "./approved-delta.mjs";

const modulePath = selectApprovedModule(
	process.argv[2],
	"packages/coding-agent/src/core/session-manager.ts",
	"fd5a8c9aa654b2d88fef67b19732d366f339d03e",
);
const source = pathToFileURL(modulePath);
const { SessionManager } = await import(source.href);
const { readSessionMetadata, writeSessionMetadata } = await import(new URL("./session-control-db.ts", source).href);

type SeedRequest = {
	op: "seed";
	file: string;
	records: string[];
	summarizedBytes: number;
	controlDbPath: string;
	metadata: WritableSessionMetadata | null;
};
type OpenRequest = {
	op: "open" | "readonly" | "continue";
	file: string;
	dir: string;
	cwd: string;
	controlDbPath?: string;
	cwdOverride?: string;
};
type MetadataRequest = { op: "metadata"; file: string; controlDbPath: string };
type Request = SeedRequest | OpenRequest | MetadataRequest;

function seed(request: SeedRequest) {
	const records = request.records.map((line) => JSON.stringify(JSON.parse(line)));
	const transcript = `${records.join("\n")}\n`.replace("<summarized>", "x".repeat(request.summarizedBytes));
	mkdirSync(dirname(request.file), { recursive: true });
	writeFileSync(request.file, transcript);
	if (request.metadata) writeSessionMetadata(request.controlDbPath, request.metadata);
	else if (readSessionMetadata(request.controlDbPath, request.file)) throw new Error("Expected missing metadata row");
	return Buffer.byteLength(transcript);
}

function snapshot(manager: Manager) {
	return {
		file: manager.getSessionFile(),
		cwd: manager.getCwd(),
		controlDbPath: manager.getMetadataControlDbPath() ?? null,
		name: manager.getSessionName() ?? null,
		persisted: manager.isPersisted(),
		header: JSON.stringify(manager.getHeader()),
		entries: manager.getEntries().map((entry) => JSON.stringify(entry)),
	};
}

function open(request: OpenRequest): Manager {
	switch (request.op) {
		case "open":
			return SessionManager.open(request.file, request.dir, request.cwdOverride, request.controlDbPath);
		case "readonly":
			return SessionManager.openReadOnly(request.file, request.dir, request.controlDbPath);
		case "continue":
			return SessionManager.continueRecent(request.cwd, request.dir);
	}
}

// Count the bytes returned by actual synchronous reads, as in the upstream regression.
function measureOpen(request: OpenRequest) {
	const originalReadSync = fs.readSync;
	let bytesRead = 0;
	fs.readSync = ((fd, buffer, offset, length, position) => {
		const count = originalReadSync(fd, buffer, offset, length, position);
		bytesRead += count;
		return count;
	}) as typeof fs.readSync;
	syncBuiltinESMExports();
	let manager: Manager;
	try {
		manager = open(request);
	} finally {
		fs.readSync = originalReadSync;
		syncBuiltinESMExports();
	}
	return { state: snapshot(manager), bytesRead };
}

function runProbe(request: Request) {
	if (request.op === "seed") return seed(request);
	if (request.op === "metadata") return readSessionMetadata(request.controlDbPath, request.file) ?? null;
	return measureOpen(request);
}

for await (const line of createInterface({ input: process.stdin })) {
	console.log(JSON.stringify(runProbe(JSON.parse(line) as Request)));
}
