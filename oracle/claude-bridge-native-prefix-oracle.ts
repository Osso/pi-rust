import readline from "node:readline";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

type Request = {
	id: number;
	op: "prefix" | "attachments";
	records: unknown[];
	messages: unknown[];
	keptUuids?: string[];
	covered?: number;
};

type PrefixResult = { records: unknown[]; covered: number };
type ImportAttachment = { afterIndex: number; attachment: unknown };
type AttachmentResult = { attachments: ImportAttachment[]; skipped: string[] };
type FrozenAttachmentApi = {
	collectCarriedAttachments(records: unknown[]): { attachment: unknown }[];
	placeCarriedAttachments(
		carried: { attachment: unknown }[],
		messages: unknown[],
	): AttachmentResult;
};

function placeAttachments(request: Request, api: FrozenAttachmentApi): AttachmentResult {
	const keptUuids = new Set(request.keptUuids ?? []);
	const kept = request.records.filter((record) => {
		const uuid = (record as { uuid?: unknown }).uuid;
		return typeof uuid === "string" && keptUuids.has(uuid);
	});
	const carried = api.collectCarriedAttachments(request.records).filter(
		(item) => !kept.some((record) => (record as { attachment?: unknown }).attachment === item.attachment),
	);
	const covered = request.covered ?? 0;
	const placed = api.placeCarriedAttachments(carried, request.messages);
	return {
		attachments: placed.attachments
			.filter((attachment) => attachment.afterIndex >= covered)
			.map((attachment) => ({ ...attachment, afterIndex: attachment.afterIndex - covered })),
		skipped: placed.skipped,
	};
}

function writeResponse(id: number, result: unknown): void {
	process.stdout.write(`${JSON.stringify({ id, ok: true, result })}\n`);
}

async function main(): Promise<void> {
	const moduleDir = process.argv[2];
	if (!moduleDir) throw new Error("Usage: claude-bridge-native-prefix-oracle.ts <bridge-src-dir>");
	const attachments = (await import(pathToFileURL(join(moduleDir, "attachments.ts")).href)) as FrozenAttachmentApi;
	const prefix = (await import(pathToFileURL(join(moduleDir, "native-prefix.ts")).href)) as {
		nativePrefix(records: unknown[], messages: unknown[]): PrefixResult;
	};
	const input = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
	for await (const line of input) {
		const request = JSON.parse(line) as Request;
		try {
			const result = request.op === "prefix"
				? prefix.nativePrefix(request.records, request.messages)
				: placeAttachments(request, attachments);
			writeResponse(request.id, result);
		} catch (error) {
			process.stdout.write(
				`${JSON.stringify({ id: request.id, ok: false, error: error instanceof Error ? error.message : String(error) })}\n`,
			);
		}
	}
}

void main().catch((error: unknown) => {
	process.stderr.write(`${error instanceof Error ? error.stack : String(error)}\n`);
	process.exitCode = 1;
});
