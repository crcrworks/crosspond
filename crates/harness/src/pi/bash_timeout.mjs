// Per-run guard for Pi's built-in `bash` tool. Pi 1.5.2's schema documents
// `timeout` as optional with "no default timeout"; `resolveTimeoutMs(undefined)`
// returns undefined and the tool waits forever for a child that never exits.
// Fill in a finite default only when the caller named no timeout; an explicit
// timeout (including a longer one for a legitimate long build) is left as is.
export const DEFAULT_BASH_TIMEOUT_SECS = 600;

export default function (pi) {
  pi.on("tool_call", async (event) => {
    if (event.toolName !== "bash") return;
    if (!event.input || typeof event.input !== "object") return;
    if (event.input.timeout === undefined) {
      event.input.timeout = DEFAULT_BASH_TIMEOUT_SECS;
    }
  });
}
