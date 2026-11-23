import { requireCases, runOracle } from "./coding-agent-utils-oracle-support.ts";

type Case =
	| { kind: "shorten"; path: unknown }
	| { kind: "str"; value: unknown }
	| { kind: "tabs"; text: string }
	| { kind: "display"; text: string }
	| { kind: "lineRange"; offset: unknown; limit: unknown }
	| { kind: "textOutput"; content: Array<Record<string, unknown>>; showImages: boolean }
	| { kind: "invalidArg" }
	| { kind: "toolPath"; path: string | null; cwd: string; emptyFallback?: string };

type Api = {
	shortenPath(path: unknown): string;
	str(value: unknown): string | null;
	replaceTabs(text: string): string;
	normalizeDisplayText(text: string): string;
	formatReadLineRange(offset: unknown, limit: unknown): string;
	getTextOutput(result: unknown, showImages: boolean): string;
	invalidArgText(theme: unknown): string;
	renderToolPath(rawPath: string | null, theme: unknown, cwd: string, options?: { emptyFallback?: string }): string;
};

async function loadTheme(sourcePath: string): Promise<unknown> {
	const { dirname, join } = await import("node:path");
	const { pathToFileURL } = await import("node:url");
	const themeModule = (await import(
		pathToFileURL(join(dirname(sourcePath), "../../modes/interactive/theme/theme.ts")).href
	)) as { initTheme(name?: string): void; theme: unknown };
	themeModule.initTheme("dark");
	return themeModule.theme;
}

function renderCase(input: Case, api: Api, theme: unknown): unknown {
	switch (input.kind) {
		case "shorten":
			return api.shortenPath(input.path);
		case "str":
			return api.str(input.value);
		case "tabs":
			return api.replaceTabs(input.text);
		case "display":
			return api.normalizeDisplayText(input.text);
		case "lineRange":
			return api.formatReadLineRange(input.offset, input.limit);
		case "textOutput":
			return api.getTextOutput({ content: input.content }, input.showImages);
		case "invalidArg":
			return api.invalidArgText(theme);
		case "toolPath":
			return api.renderToolPath(input.path, theme, input.cwd, { emptyFallback: input.emptyFallback });
	}
}

void runOracle(async (module, request) => {
	const api = module as unknown as Api;
	const fakeTheme = await loadTheme(process.argv[2] ?? "");
	const results = [];
	for (const value of requireCases(request)) {
		const input = value as Case;
		try {
			const output = renderCase(input, api, fakeTheme);
			results.push({ ok: true, value: output });
		} catch (error) {
			results.push({ ok: false, error: error instanceof Error ? `${error.name}: ${error.message}` : String(error) });
		}
	}
	return results;
}).catch((error: unknown) => {
	process.stderr.write(`coding-agent render-utils oracle startup failed: ${String(error)}\n`);
	process.exitCode = 1;
});
