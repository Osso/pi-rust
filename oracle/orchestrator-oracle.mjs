import { pathToFileURL } from "node:url";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
const root = process.argv[2];
const input = JSON.parse(readFileSync(0, "utf8"));
const load = (name) => import(pathToFileURL(`${root}/packages/orchestrator/src/${name}.ts`).href);
const captureParse = (parse, line) => {
    try {
        return { ok: true, value: parse(line) };
    } catch (error) {
        return { ok: false, error: error instanceof Error ? error.message : String(error) };
    }
};
let output;
switch (input.op) {
    case "config": {
        for (const key of ["PI_ORCHESTRATOR_DIR", "PI_CONFIG_DIR"]) delete process.env[key];
        Object.assign(process.env, input.env, { HOME: input.home });
        const config = await load("config");
        output = { dir: config.getOrchestratorDir(), auth: config.getAuthPath(), machine: config.getMachinePath(), instances: config.getInstancesPath(), socket: config.getSocketPath(), version: config.VERSION, bun: config.isBunBinary };
        break;
    }
    case "foundation": {
        const config = await load("config");
        const protocol = await load("ipc/protocol");
        const storage = await load("storage");
        storage.saveMachine(input.machine);
        storage.saveInstances(input.instances);
        storage.upsertInstance(input.replacement);
        storage.removeInstance(input.removeId);
        output = {
            dir: config.getOrchestratorDir(),
            version: config.VERSION,
            encoded: input.messages.map(protocol.encodeMessage),
            parsed: input.messages.map((v) => protocol.parseRequestLine(JSON.stringify(v))),
            machine: storage.loadMachine(), instances: storage.loadInstances(),
            machineBytes: readFileSync(config.getMachinePath(), "utf8"),
            instanceBytes: readFileSync(config.getInstancesPath(), "utf8"),
        };
        break;
    }
    case "read_storage": {
        const storage = await load("storage");
        output = { machine: storage.loadMachine(), instances: storage.loadInstances() };
        break;
    }
    case "protocol_validation_matrix": {
        const protocol = await load("ipc/protocol");
        output = {
            requests: input.cases.requests.map((line) => captureParse(protocol.parseRequestLine, line)),
            responses: input.cases.responses.map((line) => captureParse(protocol.parseResponseLine, line)),
            rpcClient: input.cases.rpcClient.map((line) => captureParse(protocol.parseRpcClientMessage, line)),
        };
        break;
    }
    case "framing_parser_matrix": {
        const protocol = await load("ipc/protocol");
        const parseTrimmed = (parser, line) => captureParse(parser, line.trim());
        output = {
            requests: input.frames.map((line) => parseTrimmed(protocol.parseRequestLine, line)),
            responses: input.frames.map((line) => parseTrimmed(protocol.parseResponseLine, line)),
            rpcClient: input.frames.map((line) => parseTrimmed(protocol.parseRpcClientMessage, line)),
        };
        break;
   }
    case "storage_validation_matrix": {
        const config = await load("config");
        const storage = await load("storage");
        const directory = config.getOrchestratorDir();
        const machinePath = config.getMachinePath();
        const instancesPath = config.getInstancesPath();
        mkdirSync(directory, { recursive: true });
        const writeFixture = (path, contents) => {
            if (contents === null) {
                if (existsSync(path)) rmSync(path);
            } else {
                writeFileSync(path, contents, "utf8");
            }
        };
        const capture = (read) => {
            try {
                return { ok: true, value: read() ?? null };
            } catch (error) {
                return { ok: false, error: error instanceof Error ? error.message : String(error) };
            }
        };
        output = input.cases.map((fixture) => {
            writeFixture(machinePath, fixture.machine);
            writeFixture(instancesPath, fixture.instances);
            return { machine: capture(() => storage.loadMachine()), instances: capture(() => storage.loadInstances()) };
        });
        break;
    }
    default: throw new Error(`Unsupported oracle operation: ${input.op}`);
}
process.stdout.write(`${JSON.stringify(output)}\n`);
