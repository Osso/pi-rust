import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type ScopeModel = { provider: string; id: string; thinkingLevel?: string };
type RequestCase = { scope: ScopeModel[] | null; idLists: (string[] | null)[] };
type Request = { id: number; cases: RequestCase[] };
type ApiScope = { model: { provider: string; id: string }; thinkingLevel?: string };
type Api = {
	scopedModelId: (scoped: ApiScope) => string;
	createScopedModelPatternMapper: (scope: readonly ApiScope[] | null) => (ids: string[] | null) => string[] | null;
};

async function main(): Promise<void> {
	const sourceRoot = process.argv[2];
	if (!sourceRoot) {
		throw new Error("missing source root argument");
	}
	const api = (await import(
		pathToFileURL(`${sourceRoot}/modes/interactive/scoped-model-patterns.ts`).href
	)) as unknown as Api;

	for await (const line of createInterface({ input: process.stdin })) {
		const request = JSON.parse(line) as Request;
		const output = request.cases.map(({ scope, idLists }) => {
			const scoped = scope?.map(({ provider, id, thinkingLevel }) => ({
				model: { provider, id },
				thinkingLevel,
			})) ?? null;
			const mapper = api.createScopedModelPatternMapper(scoped);
			return {
				scopedIds: scoped?.map(api.scopedModelId) ?? null,
				mapped: idLists.map((ids) => mapper(ids)),
			};
		});
		process.stdout.write(`${JSON.stringify({ id: request.id, ok: true, output })}\n`);
	}
}

void main();
