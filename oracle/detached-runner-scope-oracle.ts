import { dirname } from "node:path";
import { pathToFileURL } from "node:url";
import { readFileSync, existsSync } from "node:fs";
import { runOracle } from "./coding-agent-utils-oracle-support.ts";

type Invocation = { executable: string; args: string[] };
type ScopeModule = {
	runnerInvocationOutsideService(invocation: Invocation, cgroup: string): Invocation;
	runnerEnvOutsideService(env: NodeJS.ProcessEnv, cgroup: string, source: NodeJS.ProcessEnv): NodeJS.ProcessEnv;
};

void runOracle(async (module, request) => {
	if (request.op === "invocation") {
		const scope = module as unknown as ScopeModule;
		const cgroup = request.cgroup as string;
		return {
			invocation: scope.runnerInvocationOutsideService(request.invocation as Invocation, cgroup),
			env: scope.runnerEnvOutsideService(request.env as NodeJS.ProcessEnv, cgroup, request.source as NodeJS.ProcessEnv),
		};
	}
	const codingAgent = dirname(dirname(dirname(process.argv[2])));
	const isBash = request.op === "bash";
	const runner = await import(pathToFileURL(isBash
		? `${codingAgent}/src/core/detached-bash-runner.ts`
		: `${codingAgent}/extensions/pyrun/src/detached-runner.ts`).href);
	const pid = (isBash ? runner.launchDetachedBashRunner : runner.launchDetachedPyrunRunner)(request.manifest, {cgroup: request.cgroup});
	const log = request.log as string;
	for (let attempt = 0; attempt < 200; attempt++) {
		if (existsSync(log)) {
			const record = readFileSync(log, "utf8");
			if (record.endsWith("\n")) return {pid, record: JSON.parse(record)};
		}
		await new Promise(resolve => setTimeout(resolve, 10));
	}
	throw new Error(`scope fixture record missing: ${log}`);
});
