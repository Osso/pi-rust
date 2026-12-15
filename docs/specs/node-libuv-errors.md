# Node/libuv errors

- Raw Linux OS error numbers use one shared Node/libuv code and description table, captured from Node 26.11.1 / libuv 1.52.1 (`util.getSystemErrorMap()`, 85 entries). **VERIFIED:** `EFTYPE` maps to raw errno 4028, not 134.
- A raw error number outside the libuv table uses the OS errno name and its lowercase OS description (live finding 2026-12-15: a full disk quota printed `Unknown system error -122` instead of `EDQUOT: quota exceeded`). Only a number the OS does not name either keeps `Unknown system error <negative-number>` for both code and description. Do not substitute an ErrorKind code. Test: `node_fs_errors::errno_outside_the_libuv_table_is_named_by_the_os`.
- ErrorKind-only synthetic errors retain their explicit compatibility mapping and custom diagnostics without inventing errno.
- Filesystem, stream, spawn and POSIX homedir consumers share this authority. Error records own code strings because unknown numbers produce dynamic names.
- [Shared process cwd/chdir](process-cwd.md) owns process state and preserves these records through its callers.
- [Traceability](../porting/traceability/node-fs-errors.md) maps behavior to differential proof. The source worktree remains immutable.
