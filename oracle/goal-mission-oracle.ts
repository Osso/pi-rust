import { requireCases, runOracle } from "./coding-agent-utils-oracle-support.ts";

type Command = { handler: (args: string, ctx: unknown) => Promise<unknown> | unknown };
type GoalWork = {
	start: (ctx: unknown) => void;
	runStarted: (ctx: unknown) => void;
	runEnding: <T>(ctx: unknown, handler: () => Promise<T>) => Promise<T>;
	clearAll: () => void;
};
type RegisterMissionCommand = (
	pi: Record<string, unknown>,
	clearGoalSchedules: (sessionId: string) => void,
	goalWork: GoalWork,
) => void;

function normalizeMissionEntry(entry: { customType: string; data: unknown }) {
	if (typeof entry.data !== "object" || entry.data === null || Array.isArray(entry.data)) return entry;
	const data = entry.data as Record<string, unknown>;
	if (typeof data.pausedAt !== "string") return entry;
	return { ...entry, data: { ...data, pausedAt: "<timestamp>" } };
}

runOracle(async (api, request) => {
	const registerMissionCommand = api.registerMissionCommand as RegisterMissionCommand;
	const sessionId = "goal-mission-oracle";
	const entries: { type: "custom"; customType: string; data: unknown }[] = [];
	const commands = new Map<string, Command>();
	let goalJson: string | undefined;
	const sessionManager = {
		getEntries: () => entries,
		getSessionId: () => sessionId,
		getSessionGoalJson: () => goalJson,
		setSessionGoalJson: (value: string) => {
			goalJson = value;
		},
		clearSessionGoalJson: () => {
			goalJson = undefined;
		},
		isSubagentSession: () => false,
	};
	const pi = {
		appendEntry: (customType: string, data: unknown) => {
			entries.push({ type: "custom", customType, data });
		},
		registerCommand: (name: string, command: Command) => commands.set(name, command),
	};
	const ctx = {
		cwd: process.cwd(),
		sessionManager,
		ui: { notify: () => {}, requestRender: () => {}, setStatus: () => {} },
		isIdle: () => true,
		hasPendingMessages: () => false,
	};
	const goalWork: GoalWork = {
		start: () => {},
		runStarted: () => {},
		runEnding: async (_ctx, handler) => handler(),
		clearAll: () => {},
	};
	registerMissionCommand(pi, () => {}, goalWork);
	const command = commands.get("mission");
	if (!command) throw new Error("Mission command was not registered");
	for (const action of requireCases(request)) {
		await command.handler(action as string, ctx);
	}
	return { entries: entries.map(({ customType, data }) => normalizeMissionEntry({ customType, data })) };
}).catch(error => {
	console.error(error);
	process.exitCode = 1;
});
