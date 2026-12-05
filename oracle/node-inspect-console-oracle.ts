import { WriteStream } from "node:tty";
import { inspect } from "node:util";
import { serve } from "./config-auth-oracle-support.ts";
// `env` requests answer tty.WriteStream#getColorDepth(env); others inspect like console.log.
serve((request) =>
	request.env === undefined
		? { text: inspect(request.value, { colors: request.colors === true }) }
		: { depth: WriteStream.prototype.getColorDepth(request.env as NodeJS.ProcessEnv) },
);
