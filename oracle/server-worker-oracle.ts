import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type Worker = {
	sessionId: string;
	runtimeInstanceId: string;
	turn: { busy: boolean; since: string };
	sequence: number;
	requestNumber: number;
	pending: Map<string, (response: unknown) => void>;
	clients: Set<{
		attachments: Map<string, { mode: string; buffering: boolean; events: unknown[] }>;
		send: (frame: unknown) => void;
	}>;
	directQuestions: Map<string, unknown>;
	answeredDirectQuestions: Map<string, unknown>;
	pendingDialogs: Map<string, Record<string, unknown>>;
	stderr: string;
	toolSession?: boolean;
};
type ServerWorkerApi = {
	parseWorkerLine: (worker: Worker, line: string) => void;
	rpcCommand: (worker: Worker, command: Record<string, unknown>) => Promise<unknown>;
	sessionSummaries: (workers: Map<string, Worker>) => unknown[];
	sessionSummaryForId: (workers: Map<string, Worker>, sessionId: string) => unknown;
};
type Request = { id: number; operation: string; sessionId?: string; toolSession?: boolean };

const IDLE_TURN = { busy: false, since: "2026-01-01T00:00:00.000Z" };
const RealDate = Date;
const FrozenDate = class extends RealDate {
	constructor(...args: [] | ConstructorParameters<typeof Date>) {
		if (args.length === 0) super("2026-01-02T03:04:05.000Z");
		else super(...args);
	}
};
globalThis.Date = FrozenDate as DateConstructor;

function readSourcePath(): string {
	const sourcePath = process.argv[2];
	if (sourcePath === undefined) throw new Error("server worker oracle requires a source module path");
	return sourcePath;
}

function runParse(api: ServerWorkerApi): Record<string, unknown> {
	const responses: unknown[] = [];
	const sent: unknown[] = [];
	const bufferedEvents: unknown[] = [];
	const worker: Worker = {
		sessionId: "session-1",
		runtimeInstanceId: "runtime-1",
		turn: { ...IDLE_TURN },
		sequence: 0,
		requestNumber: 0,
		pending: new Map([["server-1", (response) => responses.push(response)]]),
		clients: new Set([
			{
				attachments: new Map([["session-1", { mode: "observe", buffering: true, events: bufferedEvents }]]),
				send: (frame) => sent.push(frame),
			},
			{
				attachments: new Map([["session-1", { mode: "control", buffering: false, events: [] }]]),
				send: (frame) => sent.push(frame),
			},
		]),
		directQuestions: new Map(),
		answeredDirectQuestions: new Map(),
		pendingDialogs: new Map(),
		stderr: "",
	};

	api.parseWorkerLine(
		worker,
		'{"type":"response","id":"server-1","command":"get_state","success":true,"data":{"sessionId":"session-1"}}',
	);
	api.parseWorkerLine(worker, '{"type":"response","command":"get_state","success":true}');
	api.parseWorkerLine(
		worker,
		'{"type":"extension_ui_request","method":"questions","id":"dialog-1","toolCallId":"tool-1","blocking":true,"questions":[{"id":"q1","type":"text","message":"Continue?"}]}',
	);
	api.parseWorkerLine(
		worker,
		'{"type":"extension_ui_request","method":"questions","id":"dialog-2","questions":[{"id":"q2","type":"text","message":"Next?"}],"review":"supervisor"}',
	);
	api.parseWorkerLine(worker, '{"type":"extension_ui_request","method":"select","id":"dialog-select","title":"Choose"}');
	api.parseWorkerLine(worker, '{"type":"extension_ui_request","method":"confirm","id":"dialog-confirm","title":"Confirm"}');
	api.parseWorkerLine(worker, '{"type":"extension_ui_request","method":"input","id":"dialog-input","title":"Enter"}');
	api.parseWorkerLine(worker, '{"type":"extension_ui_request","method":"editor","id":"dialog-editor","title":"Edit"}');
	api.parseWorkerLine(worker, '{"type":"extension_ui_request","method":"alert","id":"dialog-alert","title":"Alert"}');
	const directQuestionsAfterRequest = structuredClone([...worker.directQuestions]);
	const pendingDialogsAfterRequest = [...worker.pendingDialogs.values()];
	api.parseWorkerLine(worker, '{"type":"extension_ui_update","id":"dialog-2","review":"escalated"}');
	api.parseWorkerLine(worker, '{"type":"extension_ui_dismiss","id":"dialog-confirm"}');
	api.parseWorkerLine(worker, '{"type":"extension_ui_dismiss","id":"dialog-1"}');
	api.parseWorkerLine(worker, '{bad frame');

	return {
		responses,
		pendingSize: worker.pending.size,
		sequence: worker.sequence,
		directQuestionsAfterRequest,
		directQuestions: [...worker.directQuestions],
		pendingDialogsAfterRequest,
		pendingDialogs: [...worker.pendingDialogs.values()],
		bufferedEvents,
		sent,
		stderr: worker.stderr,
	};
}

async function runRpc(api: ServerWorkerApi): Promise<Record<string, unknown>> {
	const sent: Record<string, unknown>[] = [];
	const worker = {
		sessionId: "session-1",
		runtimeInstanceId: "runtime-1",
		turn: { ...IDLE_TURN },
		sequence: 0,
		requestNumber: 0,
		pending: new Map<string, (response: unknown) => void>(),
		clients: new Set(),
		directQuestions: new Map(),
		answeredDirectQuestions: new Map(),
		pendingDialogs: new Map(),
		stderr: "",
		child: {
			stdin: {
				writable: true,
				write(data: string, callback: (error?: Error | null) => void) {
					const frame = JSON.parse(data) as Record<string, unknown>;
					sent.push(frame);
					queueMicrotask(() => {
						worker.pending.get(String(frame.id))?.({
							type: "response",
							id: frame.id,
							command: frame.type,
							success: true,
							data: frame,
						});
					});
					callback(null);
				},
			},
		},
	} as unknown as Worker;
	const response = await api.rpcCommand(worker, { type: "get_state", probe: "round-trip" });
	return { sent, response };
}

function summaryWorkerMap(request: Request): Map<string, Worker> {
	const worker = {
		sessionId: "s-owned",
		runtimeInstanceId: "r-owned",
		turn: { ...IDLE_TURN },
		toolSession: request.toolSession ?? false,
	} as Worker;
	return new Map([[worker.sessionId, worker]]);
}

async function runOperation(api: ServerWorkerApi, request: Request): Promise<unknown> {
	switch (request.operation) {
		case "parse":
			return runParse(api);
		case "rpc":
			return runRpc(api);
		case "summaries":
			return api.sessionSummaries(summaryWorkerMap(request));
		case "summaryForId":
			return api.sessionSummaryForId(new Map(), request.sessionId ?? "");
		case "summary":
			return api.sessionSummaryForId(summaryWorkerMap(request), request.sessionId ?? "");
		default:
			throw new Error(`unknown operation: ${request.operation}`);
	}
}

async function respond(api: ServerWorkerApi, line: string): Promise<void> {
	const request = JSON.parse(line) as Request;
	const result = await runOperation(api, request);
	process.stdout.write(`${JSON.stringify({ id: request.id, result })}\n`);
}

async function main(): Promise<void> {
	const api = (await import(pathToFileURL(readSourcePath()).href)) as ServerWorkerApi;
	const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
	input.on("line", (line) => void respond(api, line));
}

void main().catch((error: unknown) => {
	process.stderr.write(`server worker oracle failed: ${error instanceof Error ? error.message : String(error)}\n`);
	process.exitCode = 1;
});
