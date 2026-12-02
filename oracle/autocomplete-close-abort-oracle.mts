import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import * as fs from "node:fs";
import { join } from "node:path";
const pause = () => new Promise((resolve) => setTimeout(resolve, 5));

function readPublishedPid(path: string): number {
	const text = fs.readFileSync(path, "utf8");
	const pid = Number(text);
	const isPositivePid = Number.isInteger(pid) && pid > 0 && pid <= 0x7fff_ffff;
	if (!isPositivePid || String(pid) !== text) {
		throw new Error(`invalid fd PID in ${path}: ${JSON.stringify(text)}`);
	}
	return pid;
}

function parentIsGone(pid: number): boolean {
	try {
		process.kill(pid, 0);
		return false;
	} catch (error) {
		if ((error as NodeJS.ErrnoException).code === "ESRCH") return true;
		throw error;
	}
}

async function main(): Promise<void> {
	const { CombinedAutocompleteProvider } = await import(
		pathToFileURL(`${process.argv[2]}/autocomplete.ts`).href
	);
	async function run(request: any): Promise<unknown> {
		const controller = new AbortController();
		const provider = new CombinedAutocompleteProvider(
			[],
			request.base,
			request.fd,
		);
		const pending = provider.getSuggestions(["@file"], 0, 5, {
			signal: controller.signal,
		});
		const parentPath = join(request.base, "parent.pid");
		const heldPath = join(request.base, "held.pid");
		const releasePath = join(request.base, "release");
		const deadline = Date.now() + 5000;
		try {
			while (
				(!fs.existsSync(parentPath) || !fs.existsSync(heldPath)) &&
				Date.now() < deadline
			)
				await pause();
			if (!fs.existsSync(parentPath) || !fs.existsSync(heldPath))
				throw new Error("fd fixture did not hold its pipe");
			const parentPid = readPublishedPid(parentPath);
			const heldPid = readPublishedPid(heldPath);
			while (!parentIsGone(parentPid)) {
				if (Date.now() >= deadline) {
					throw new Error("fd parent did not exit before abort");
				}
				await pause();
			}
			fs.readlinkSync(`/proc/${heldPid}/fd/1`);
			if (fs.existsSync(join(request.base, "released"))) {
				throw new Error("fd descendant released stdout before test release");
			}
			if (request.abort) {
				controller.abort(request.customReason ? false : undefined);
			}
			fs.writeFileSync(releasePath, "release");
			const result = await pending;
			return {
				parentGone: true,
				pipeHeld: true,
				aborted: controller.signal.aborted,
				customReason: controller.signal.reason === false,
				result: result
					? [
							result.items.map((item: any) => [
								item.value,
								item.label,
								item.description ?? null,
							]),
							result.prefix,
						]
					: null,
			};
		} finally {
			fs.writeFileSync(releasePath, "release");
		}
	}
	for await (const line of createInterface({ input: process.stdin })) {
		try {
			process.stdout.write(
				`${JSON.stringify({ ok: true, output: await run(JSON.parse(line)) })}\n`,
			);
		} catch (error) {
			process.stdout.write(
				`${JSON.stringify({ ok: false, error: String(error) })}\n`,
			);
		}
	}
}
void main();
