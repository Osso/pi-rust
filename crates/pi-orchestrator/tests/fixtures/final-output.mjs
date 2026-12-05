import { writeFileSync } from "node:fs";

/** Write a final response from an exit listener, where async writes cannot finish.
 * @param {string | Buffer} frame
 */
export function writeFinalStdout(frame) {
	// Node uses nonblocking pipes for stdout. Set blocking before writing all bytes.
	const stdout = /** @type {NodeJS.WriteStream & { _handle?: { setBlocking(blocking: boolean): void } }} */ (process.stdout);
	stdout._handle?.setBlocking(true);
	writeFileSync(1, frame);
}

/** Drain queued output before a forced exit, preserving write order on each stream.
 * @param {number} code
 * @returns {Promise<never>}
 */
export async function exitAfterOutput(code) {
	await Promise.all([process.stdout, process.stderr].map((stream) => new Promise((resolve, reject) => {
		stream.write("", (error) => error ? reject(error) : resolve(undefined));
	})));
	process.exit(code);
}
