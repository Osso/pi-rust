// Give the native test the PID of the actual tsx worker, not the wrapper.
import { createInterface } from "node:readline";

for await (const _line of createInterface({ input: process.stdin })) {
	console.log(JSON.stringify({ pid: process.pid }));
}
