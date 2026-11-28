import { createInterface } from "node:readline";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";

type Request = {
    id: number;
    op: string;
    path: string;
    ref?: string;
    answers?: Record<string, string>;
    target?: { sessionId: string; host?: string };
    question?: string;
    parentRef?: string;
    supervisorSessionId?: string;
    senderSessionId?: string;
    routeRequestId?: string;
    host?: string;
    response?: Record<string, unknown>;
    blocking?: boolean;
    noReplyTo?: boolean;
    wire?: boolean;
};

async function loadApi(questionCenterPath: string) {
    const sourceRoot = dirname(dirname(questionCenterPath));
    const load = (file: string) => import(pathToFileURL(resolve(sourceRoot, file)).href);
    return {
        center: await load("questions/question-center.ts"),
        db: await load("core/session-control-db.ts"),
    };
}

type Api = Awaited<ReturnType<typeof loadApi>>;

function createCenter(api: Api, request: Request) {
    return { controlDbPath: request.path, supervisorSessionId: request.supervisorSessionId };
}

async function execute(api: Api, request: Request): Promise<unknown> {
    const center = createCenter(api, request);
    switch (request.op) {
        case "seedAgent": {
            const routeRequestId = request.routeRequestId ?? `source-${request.id}`;
            const id = api.db.postSupervisorRequest(request.path, {
                senderSessionId: request.senderSessionId ?? "source-asker",
                projectId: "question-center-fixture",
                kind: "question",
                payload: {
                    questions: [{ question: "Which test runner should this project use?" }],
                    ...(request.blocking === undefined ? {} : { blocking: request.blocking }),
                },
                ...(request.noReplyTo
                    ? {}
                    : {
                          replyTo: {
                              sessionId: request.senderSessionId ?? "source-asker",
                              agentId: null,
                              requestId: routeRequestId,
                              ...(request.host ? { host: request.host } : {}),
                          },
                      }),
                deadlineAt: "9999-12-31T23:59:59.999Z",
            });
            const token = `source-claim-${id}`;
            api.db.claimNextSupervisorRequest(request.path, token);
            api.db.completeSupervisorRequest(
                request.path,
                id,
                token,
                request.response ?? { kind: "escalate", reason: "The user must decide." },
            );
            return id;
        }
        case "seedUser":
            return api.db.postUserQuestion(request.path, {
                targetSessionId: request.target?.sessionId ?? "source-target",
                targetHost: request.target?.host,
                question: request.question ?? "Which deployment target?",
                parentId: request.parentRef ? Number(request.parentRef.slice(1)) : undefined,
            });
        case "answerUser":
            return api.db.recordUserQuestionAnswer(
                request.path,
                Number(request.ref?.slice(1)),
                request.answers?.answer ?? "source answer",
            );
        case "list":
            return api.center.listQuestionEntries(center);
        case "read":
            return api.center.readQuestionEntry(center, request.ref ?? "");
        case "answer": {
            const entry = api.center.readQuestionEntry(center, request.ref ?? "");
            return api.center.answerAgentQuestion(center, entry, request.answers ?? {});
        }
        case "ask": {
            const target = request.parentRef
                ? { followUpOf: api.center.readQuestionEntry(center, request.parentRef) }
                : request.target ?? { sessionId: "source-target" };
            return api.center.askAgent(center, target, request.question ?? "Which option?");
        }
        case "mail":
            return api.db.listRuntimeMailboxMessages(request.path);
        case "sessionNames":
            return Object.fromEntries(api.center.listSessionNames(center));
        default:
            throw new Error(`unknown question-center oracle operation: ${request.op}`);
    }
}

async function main(): Promise<void> {
    const questionCenterPath = process.argv[2];
    if (!questionCenterPath) throw new Error("question-center oracle requires the frozen module path");
    const api = await loadApi(questionCenterPath);
    for await (const line of createInterface({ input: process.stdin })) {
        let request: Request | undefined;
        try {
            request = JSON.parse(line) as Request;
            const result = await execute(api, request);
            const value = request.wire ? JSON.stringify(result) : result;
            process.stdout.write(`${JSON.stringify({ id: request.id, value })}\n`);
        } catch (error) {
            const message = error instanceof Error ? error.message : String(error);
            process.stdout.write(`${JSON.stringify({ id: request?.id, error: message })}\n`);
        }
    }
}

void main();
