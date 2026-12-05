import { writeSync } from "node:fs";
import { createInterface } from "node:readline";

for await (const _line of createInterface({ input: process.stdin })) {
	writeSync(2, "partial response fixture stderr\n");
	writeSync(1, '{"ok":');
	process.exit(7);
}
