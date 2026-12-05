import { createInterface } from "node:readline";
import { exitAfterOutput } from "./final-output.mjs";

for await (const _line of createInterface({ input: process.stdin })) {
	process.stderr.write("partial response fixture stderr\n");
	process.stdout.write('{"ok":');
	await exitAfterOutput(7);
}
