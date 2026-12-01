import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

import { requireCases, runOracle } from "./coding-agent-utils-oracle-support.ts";

type WriteCase = {
	dir: string;
	data: Record<string, unknown>;
	identity: Record<string, unknown>;
};

type ReadCase = {
	content: string;
	dir: string;
};

type SessionTarget = {
	runnerOptions: { args: string[]; command: string };
	sessionPath: string;
};

type RunnerWireCase = {
	params: unknown;
	piError: string;
	result: string;
	target: SessionTarget;
};

type PyrunArtifactApi = {
	readDetachedPyrunActivation(path: string): unknown;
	readDetachedPyrunLaunchManifest(path: string): unknown;
	writeDetachedPyrunActivation(path: string, identity: unknown): void;
	writeDetachedPyrunLaunchManifest(path: string, data: unknown): void;
};

// The frozen writer spreads its input. Supply the key order from the launch call
// in detached-evaluation.ts, not the order received from the Rust serializer.
function foregroundLaunchData(data: Record<string, unknown>): Record<string, unknown> {
	const runnerOptions = data.runnerOptions as Record<string, unknown>;
	const { args, command, detached, env, inheritEnv, inheritedProcessGroupId, cwd } = runnerOptions;
	return {
		activationPath: data.activationPath,
		bridgeRequestPath: data.bridgeRequestPath,
		bridgeResponsePath: data.bridgeResponsePath,
		foregroundCompletionPath: data.foregroundCompletionPath,
		artifacts: data.artifacts,
		controlDbPath: data.controlDbPath,
		params: data.params,
		runnerAddress: data.runnerAddress,
		runnerOptions: { args, command, detached, env, inheritEnv, inheritedProcessGroupId, cwd },
		runnerProcessIdentity: data.runnerProcessIdentity,
		sessionPath: data.sessionPath,
		sessionSocketPath: data.sessionSocketPath,
		startedAt: data.startedAt,
		supervisorProcessIdentity: data.supervisorProcessIdentity,
		toolCallId: data.toolCallId,
	};
}

function writeCases(api: PyrunArtifactApi, cases: unknown[]): unknown[] {
	return (cases as WriteCase[]).map((input) => {
		mkdirSync(input.dir, { recursive: true });
		const manifestPath = `${input.dir}/launch.json`;
		api.writeDetachedPyrunLaunchManifest(manifestPath, foregroundLaunchData(input.data));
		const content = readFileSync(manifestPath, "utf8");
		const activationPath = `${input.dir}/activation.json`;
		api.writeDetachedPyrunActivation(activationPath, input.identity);
		const activation = readFileSync(activationPath, "utf8");
		return {
			activation,
			content,
			readActivation: JSON.stringify(api.readDetachedPyrunActivation(activationPath)),
			readManifest: JSON.stringify(api.readDetachedPyrunLaunchManifest(manifestPath)),
		};
	});
}

function readInvalidCases(api: PyrunArtifactApi, cases: unknown[]): unknown[] {
	return (cases as ReadCase[]).map((input) => {
		mkdirSync(input.dir, { recursive: true });
		const manifestPath = `${input.dir}/launch.json`;
		writeFileSync(manifestPath, input.content);
		try {
			return { value: JSON.stringify(api.readDetachedPyrunLaunchManifest(manifestPath)) };
		} catch (error) {
			return { error: error instanceof Error ? error.message : String(error) };
		}
	});
}

function runnerWireCases(cases: unknown[]): unknown[] {
	return (cases as RunnerWireCase[]).map((input) => {
		const target = input.target;
		const key = JSON.stringify([target.sessionPath, target.runnerOptions.command, target.runnerOptions.args]);
		return {
			params: JSON.stringify(input.params),
			piError: JSON.stringify({ error: input.piError }),
			piNull: JSON.stringify({ result: null }),
			piUndefined: JSON.stringify({ result: undefined }),
			result: JSON.stringify(JSON.parse(input.result)),
			socketName: `${createHash("sha256").update(key).digest("hex").slice(0, 24)}.sock`,
		};
	});
}

async function main(): Promise<void> {
	const api = (await import(process.argv[2] ?? "")) as PyrunArtifactApi;
	await runOracle((_module, request) => {
		const cases = requireCases(request);
		if (request.operation === "write") return writeCases(api, cases);
		if (request.operation === "readInvalid") return readInvalidCases(api, cases);
		if (request.operation === "runnerWire") return runnerWireCases(cases);
		throw new Error(`unsupported operation ${request.operation}`);
	});
}

void main().catch((error: unknown) => {
	process.stderr.write(`coding-agent pyrun detached oracle startup failed: ${String(error)}\n`);
	process.exitCode = 1;
});
