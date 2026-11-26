import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import { runOracle } from "./coding-agent-utils-oracle-support.ts";

type AnswerInput = { id: number; answer: string };
type Supervisor = { sessionId: string; host: string };
type SqliteDatabase = {
	prepare(sql: string): { all(...values: unknown[]): unknown[] };
	close(): void;
};
type SqliteModule = { createSqliteDatabase(path: string): SqliteDatabase };
type AnswerToolModule = {
	sendRemoteUserQuestionAnswer(path: string, supervisor: Supervisor, params: AnswerInput): void;
};

void runOracle(async (api, request) => {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("answer-user-question oracle requires its source module");
	const tool = api as AnswerToolModule;
	const databaseModule = (await import(pathToFileURL(join(dirname(sourcePath), "../sqlite.ts")).href)) as SqliteModule;
	const databasePath = String(request.controlDbPath);
	const supervisor = {
		sessionId: String(request.sessionId),
		host: String(request.host),
	};
	for (const params of request.answers as AnswerInput[]) {
		tool.sendRemoteUserQuestionAnswer(databasePath, supervisor, params);
	}

	const db = databaseModule.createSqliteDatabase(databasePath);
	try {
		return db
			.prepare(
				"SELECT session_path AS sessionPath, message_id AS messageId, data FROM multi_agent_mailbox_messages WHERE session_path = ? ORDER BY rowid ASC",
			)
			.all("user-questions");
	} finally {
		db.close();
	}
});
