import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";
const [root, mode, payload] = process.argv.slice(2);
const load = (name) => import(pathToFileURL(`${root}/packages/orchestrator/src/${name}.ts`).href);
if (mode === "client") {
    const { sendIpcRequest } = await load("ipc/client");
    process.stdout.write(`${JSON.stringify(await sendIpcRequest(JSON.parse(payload)))}\n`);
} else {
    const serverModule = selectApprovedModule(`${root}/packages/orchestrator/src/ipc/server.ts`, "packages/orchestrator/src/ipc/server.ts");
    const { startIpcServer } = await import(pathToFileURL(serverModule).href);
    const handler = async (request) => request.type === "rpc_stream"
        ? { type: "rpc_ready", ok: true, instance: { id: "i" } }
        : mode === "server-echo" ? request : { type: "list_result", ok: true, instances: [] };
    handler.openRpcStream = (_id, response, event, ui) => {
        if (mode === "server-dialog") {
            let releaseDialog;
            return {
                async handleRequest(request) {
                    if (request.type === "new_session") {
                        event({ type: "dialog_waiting" });
                        await new Promise((resolve) => {
                            releaseDialog = resolve;
                        });
                    } else if (request.type === "extension_ui_response") {
                        releaseDialog?.();
                        return;
                    }
                    response({ type: "response", command: request.type, success: true, id: request.id });
                },
                close() {},
            };
        }
        return {
            async handleRequest(request) {
                if (request.type === "extension_ui_response") return;
                response({ type: "response", command: request.type, success: true, id: request.id });
            },
            close() {},
        };
    };
    const server = await startIpcServer(handler);
    process.stdout.write("ready\n");
    process.stdin.resume();
    process.stdin.on("end", () => server.close());
}
