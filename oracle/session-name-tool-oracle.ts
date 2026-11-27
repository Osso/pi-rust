import { requireCases, runOracle } from "./coding-agent-utils-oracle-support.ts";

type Step = { name?: string; externalName?: string | null; fail?: boolean };
type Case = {
	persisted?: boolean;
	child?: string;
	subagent?: boolean;
	initialName?: string | null;
	steps: Step[];
};
type Result = { content: unknown; details: unknown; isError?: boolean };
type SessionNameWriteResult = {
	name: string | undefined;
	hasStoredValue: boolean;
	written: boolean;
	revision: number | null;
};
type NamingTool = {
	name: string;
	label: string;
	description: string;
	promptGuidelines: string[];
	approvalRequired: boolean;
	parameters: unknown;
	execute(id: string, params: { name: string }, signal: undefined, update: undefined, ctx: unknown): Promise<Result>;
};
type Api = {
	registerTool(tool: NamingTool): void;
	setSessionName(name: string, expectedRevision?: number | null): SessionNameWriteResult;
};

async function runCase(register: (api: Api) => void, input: Case): Promise<unknown> {
	let tool: NamingTool | undefined;
	let currentName = input.initialName ?? undefined;
	let hasNameState = input.initialName !== undefined;
	let revision = hasNameState ? 1 : 0;
	let fail = false;
	const writes: string[] = [];
	const entries: Array<{ type: "message"; message: Record<string, unknown> }> = [];
	register({
		registerTool(value) { tool = value; },
		setSessionName(name, expectedRevision) {
			if (fail) throw new Error("name write failed");
			writes.push(name);
			const written =
				expectedRevision === undefined ||
					(expectedRevision === null ? !hasNameState && currentName === undefined : expectedRevision === revision);
			if (written) {
				currentName = Buffer.from(name, "utf8").toString("utf8");
				hasNameState = true;
				revision++;
			}
			return { name: currentName, hasStoredValue: hasNameState, written, revision };
		},
	});
	if (tool === undefined) throw new Error("set_session_name tool missing");
	const ctx = {
		multiAgentAgentId: input.child,
		sessionManager: {
			isSubagentSession: () => input.subagent ?? false,
			getSessionFile: () => input.persisted === false ? undefined : "/private/session.jsonl",
			getSessionId: () => "session-name-oracle",
			getSessionName: () => currentName,
			hasSessionNameState: () => hasNameState,
			getEntries: () => entries,
		},
	};
	const results: unknown[] = [];
	for (const step of input.steps) {
		if (Object.hasOwn(step, "externalName")) {
			currentName = step.externalName ?? undefined;
			hasNameState = true;
			revision++;
			continue;
		}
		fail = step.fail ?? false;
		try {
			const result = await tool.execute("name", { name: step.name ?? "" }, undefined, undefined, ctx);
			results.push(result);
			entries.push({
				type: "message",
				message: { role: "toolResult", toolName: "set_session_name", isError: result.isError ?? false, details: result.details },
			});
		} catch (error) {
			if (!(error instanceof Error)) throw error;
			results.push({ error: error.message });
			entries.push({
				type: "message",
				message: { role: "toolResult", toolName: "set_session_name", isError: true },
			});
		}
	}
	const { execute, ...metadata } = tool;
	return { metadata, results, writes, currentName: currentName ?? null, hasNameState };
}

runOracle(async (api, request) => {
	const register = api.default as (api: Api) => void;
	return await Promise.all(requireCases(request).map(value => runCase(register, value as Case)));
}).catch(error => { console.error(error); process.exitCode = 1; });
