import { requireCases, runOracle } from "./coding-agent-utils-oracle-support.ts";

type ArtifactRead<T> = { hasUnreadBytes: boolean; values: T[] };
type ArtifactRecord = { kind?: unknown; result?: { value?: unknown } };
type ReaderApi = {
	createJsonLineReadCursor: () => unknown;
	readNewArtifactRecords: (path: string, cursor: unknown) => ArtifactRead<unknown>;
};

runOracle((api, request) => {
	const reader = api as ReaderApi;
	return requireCases(request).map((value) => {
		const { path } = value as { path: string };
		const cursor = reader.createJsonLineReadCursor();
		const unreadStates: boolean[] = [];
		const records: ArtifactRecord[] = [];
		for (;;) {
			const result = reader.readNewArtifactRecords(path, cursor);
			records.push(...(result.values as ArtifactRecord[]));
			unreadStates.push(result.hasUnreadBytes);
			if (!result.hasUnreadBytes) break;
		}
		return {
			records: records.map((record) => ({
				kind: record.kind,
				valueLength: typeof record.result?.value === "string" ? record.result.value.length : null,
			})),
			unreadStates,
		};
	});
}).catch((error: unknown) => {
	console.error(error);
	process.exitCode = 1;
});
