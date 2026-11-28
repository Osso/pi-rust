// Frozen relay, storage and Supervisor modules. Private databases only.
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

type SupervisorReplyRoute = {
    sessionId: string;
    agentId: string | null;
    requestId: string;
    host?: string;
};

type Request = {
    op: string;
    fn: string;
    args: string;
    path: string;
    frames: string[];
    host?: string;
    peer?: string;
    role?: "hub" | "spoke";
    route?: SupervisorReplyRoute;
    waiterId?: string;
};

async function loadApi(root: string) {
    const load = (file: string) => import(pathToFileURL(`${root}/${file}.ts`).href);
    return {
        store: await load("core/host-relay-store"),
        db: await load("core/session-control-db"),
        relay: await load("core/host-relay"),
        linkRelay: await load("cli/server-relay"),
        mail: await load("supervisor/mail"),
        interrupt: await load("supervisor/interrupt"),
        inspection: await load("supervisor/inspect-session"),
    };
}
type Api = Awaited<ReturnType<typeof loadApi>>;

const supervisorMailWaiters = new Map<string, { replies: unknown[]; stop: () => void }>();
type InspectionWaiter = { controller: AbortController; done: boolean; value?: string; error?: string };
const inspectionWaiters = new Map<string, InspectionWaiter>();

function runSupervisorMailOracle(api: Api, request: Request): unknown {
    switch (request.op) {
        case "mail": {
            const target = api.mail as Record<string, (...args: unknown[]) => unknown>;
            return Reflect.apply(target[request.fn], undefined, JSON.parse(request.args));
        }
        case "mailAnswerInspection":
            return answerSupervisorInspectionMail(api, request);
        case "mailWatchStart":
            return startSupervisorMailWatch(api, request);
        case "mailWatchRead":
            return readSupervisorMailWatch(request);
        case "mailWatchStop":
            return stopSupervisorMailWatch(request);
        default:
            throw new Error(`unknown Supervisor mail oracle operation: ${request.op}`);
    }
}

function runSupervisorInterruptOracle(api: Api, request: Request): true {
    const target = api.interrupt as Record<string, (...args: unknown[]) => unknown>;
    Reflect.apply(target[request.fn], undefined, JSON.parse(request.args));
    return true;
}

function answerSupervisorInspectionMail(api: Api, request: Request): true {
    const [path, peer, data, description, names = {}] = JSON.parse(request.args) as [
        string,
        string,
        Record<string, unknown>,
        string,
        Record<string, string>,
    ];
    api.mail.answerSessionInspectionRequest(path, peer, data, () => description, () => names);
    return true;
}

function startSupervisorMailWatch(api: Api, request: Request): true {
    if (!request.route || !request.waiterId) throw new Error("host relay oracle requires a Supervisor route and waiter ID");
    api.db.registerRuntimeMailboxListener(request.path, {
        sessionId: request.route.sessionId,
        agentId: request.route.agentId,
    }, process.pid);
    const replies: unknown[] = [];
    const stop = api.mail.watchSupervisorReplies(request.path, request.route, (reply: unknown) => replies.push(reply));
    supervisorMailWaiters.set(request.waiterId, { replies, stop });
    return true;
}

function readSupervisorMailWatch(request: Request): unknown[] {
    const waiter = supervisorMailWaiters.get(request.waiterId ?? "");
    if (!waiter) throw new Error("host relay oracle has no Supervisor waiter");
    return waiter.replies.splice(0);
}

function stopSupervisorMailWatch(request: Request): boolean {
    const waiter = supervisorMailWaiters.get(request.waiterId ?? "");
    waiter?.stop();
    supervisorMailWaiters.delete(request.waiterId ?? "");
    return waiter !== undefined;
}

function runInspectionOracle(api: Api, request: Request): unknown {
    if (request.op === "inspect") {
        const target = api.inspection as Record<string, (...args: unknown[]) => unknown>;
        return Reflect.apply(target[request.fn], undefined, JSON.parse(request.args));
    }
    const waiterId = request.waiterId;
    if (!waiterId) throw new Error("host relay oracle requires an inspection waiter ID");
    if (request.op === "inspectStart") return startRemoteInspection(api, request, waiterId);
    if (request.op === "inspectRead" || request.op === "inspectCancel") {
        return readRemoteInspection(request, waiterId);
    }
    throw new Error(`unknown inspection oracle operation: ${request.op}`);
}

function startRemoteInspection(api: Api, request: Request, waiterId: string): true {
    const [path, inspectorSessionId, target] = JSON.parse(request.args) as [
        string,
        string,
        { sessionId: string; host: string },
    ];
    api.db.registerRuntimeMailboxListener(path, { sessionId: inspectorSessionId, agentId: null }, process.pid);
    const waiter: InspectionWaiter = { controller: new AbortController(), done: false };
    inspectionWaiters.set(waiterId, waiter);
    const inspect = api.inspection.inspectRemoteSession as (...args: unknown[]) => Promise<string>;
    void inspect(path, inspectorSessionId, target, waiter.controller.signal).then(
        (value) => {
            waiter.value = value;
            waiter.done = true;
        },
        (failure: unknown) => {
            waiter.error = failure instanceof Error ? failure.message : String(failure);
            waiter.done = true;
        },
    );
    return true;
}

function readRemoteInspection(request: Request, waiterId: string): unknown {
    const waiter = inspectionWaiters.get(waiterId);
    if (!waiter) throw new Error("host relay oracle has no inspection waiter");
    if (request.op === "inspectCancel") {
        waiter.controller.abort();
        return true;
    }
    if (!waiter.done) return { done: false };
    inspectionWaiters.delete(waiterId);
    return { done: true, value: waiter.value, error: waiter.error };
}

function runProtocol(api: Api, request: Request): unknown {
    const frames: unknown[] = [];
    const errors: string[] = [];
    const relay = api.relay.startHostRelay({
        controlDbPath: request.path, host: request.host ?? "fixture-local", peer: request.peer ?? "fixture-peer",
        role: request.role ?? "spoke", send: (frame: unknown) => frames.push(frame),
        onError: (error: Error) => errors.push(error.message),
    });
    try { for (const frame of request.frames) relay.receive(JSON.parse(frame)); }
    finally { relay.stop(); }
    return { frames, error: errors[0] ?? null, errors };
}

function runLinkProtocol(api: Api, request: Request): unknown {
    const frames: unknown[] = [];
    const relay = api.linkRelay.startLinkRelay(request.role ?? "spoke", request.peer ?? "fixture-peer", (frame: unknown) => frames.push(frame));
    try { for (const frame of request.frames) relay.receive(JSON.parse(frame)); }
    finally { relay.stop(); }
    return frames;
}

async function execute(api: Api, request: Request): Promise<unknown> {
    if (request.op === "interrupt") return runSupervisorInterruptOracle(api, request);
    if (request.op.startsWith("mail")) return runSupervisorMailOracle(api, request);
    if (request.op.startsWith("inspect")) return runInspectionOracle(api, request);
    if (request.op === "protocol") return runProtocol(api, request);
    if (request.op === "linkProtocol") return runLinkProtocol(api, request);
    if (request.op === "raw") {
        return api.db.withControlDb(request.path, (sql: { prepare(query: string): { all(): unknown } }) => sql.prepare(request.args).all());
    }
    const target = request.op === "db" ? api.db : api.store;
    return Reflect.apply(target[request.fn], undefined, JSON.parse(request.args));
}

async function main(): Promise<void> {
    const root = process.argv[2];
    if (!root) throw new Error("host relay oracle requires frozen coding-agent src");
    const api = await loadApi(root);
    for await (const line of createInterface({ input: process.stdin })) {
        try {
            const result = await execute(api, JSON.parse(line));
            process.stdout.write(JSON.stringify({ ok: true, wire: JSON.stringify(result ?? null) }) + "\n");
        } catch (failure) {
            process.stdout.write(JSON.stringify({ ok: false, error: (failure as Error).message }) + "\n");
        }
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
