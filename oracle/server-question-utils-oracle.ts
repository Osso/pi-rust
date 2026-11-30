import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type Frame = Record<string, unknown>;
type DirectQuestion = {
	dialogId: string;
	toolCallId: string;
	blocking: boolean;
	createdAt: string;
	questions: unknown[];
	review: "none" | "supervisor" | "escalated";
};
type Worker = {
	sessionId: string;
	directQuestions: Map<string, DirectQuestion>;
	answeredDirectQuestions: Map<string, { answers: Record<string, string>; question: Frame }>;
};
type WorkerFixture = {
	sessionId: string;
	directQuestions: Array<[string, DirectQuestion]>;
	answeredDirectQuestions: Array<[string, { answers: Record<string, string>; question: Frame }]>;
};
type ServerQuestionUtilsApi = {
	questionStoreHost: () => string;
	controlCenter: () => { controlDbPath: string; supervisorSessionId?: string } | undefined;
	makeQuestionSummary: (entry: Frame) => Frame;
	questionUpdates: (workers: Map<string, Worker>) => Frame[];
	questionSummaries: (workers: Map<string, Worker>) => Frame[];
	sameAnswers: (left: Record<string, string> | undefined, right: Record<string, string>) => boolean;
};
type Request = {
	id: number;
	operation: "state" | "projection" | "updates";
	entries?: Frame[];
	workers?: WorkerFixture[];
	answerChecks?: Array<{ left?: Record<string, string>; right: Record<string, string> }>;
};

function readSourcePath(): string {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server question utils oracle requires a source module path");
	return sourcePath;
}

function workerMap(fixtures: WorkerFixture[]): Map<string, Worker> {
	return new Map(
		fixtures.map((worker) => [
			worker.sessionId,
			{
				sessionId: worker.sessionId,
				directQuestions: new Map(worker.directQuestions),
				answeredDirectQuestions: new Map(worker.answeredDirectQuestions),
			},
		]),
	);
}

function runRequest(api: ServerQuestionUtilsApi, request: Request): Record<string, unknown> {
	if (request.operation === "state") {
		const center = api.controlCenter();
		return {
			id: request.id,
			host: api.questionStoreHost(),
			center: center === undefined ? null : center,
		};
	}
	if (request.operation === "projection") {
		return {
			id: request.id,
			summaries: (request.entries ?? []).map((entry) => api.makeQuestionSummary(entry)),
			answerChecks: (request.answerChecks ?? []).map(({ left, right }) => api.sameAnswers(left, right)),
		};
	}
	const workers = workerMap(request.workers ?? []);
	return {
		id: request.id,
		updates: api.questionUpdates(workers),
		summaries: api.questionSummaries(workers),
	};
}

async function main(): Promise<void> {
	const api = (await import(pathToFileURL(readSourcePath()).href)) as ServerQuestionUtilsApi;
	const input = createInterface({ input: process.stdin });
	input.on("line", (line) => {
		const request = JSON.parse(line) as Request;
		process.stdout.write(`${JSON.stringify(runRequest(api, request))}\n`);
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`server question utils oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
