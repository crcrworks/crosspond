// Per-run guard for Pi's built-in `bash` tool. Pi 1.5.2's schema documents
// `timeout` as optional with "no default timeout"; `resolveTimeoutMs(undefined)`
// returns undefined and the tool waits forever for a child that never exits.
// Fill in a finite context default only when the caller named no timeout; an
// explicit timeout (including a longer one for a legitimate long build) is
// left as is.
export const DEFAULT_BASH_TIMEOUT_SECS = 600;
export const MAIN_CHAT_BASH_TIMEOUT_SECS = 30;
export const MAIN_CHAT_TIMEOUT_NOTICE =
  "This command ran past the 30-second tool timeout of the bot's main conversation and was stopped. " +
  "It may already have changed files, git state, or running services before it stopped: check what it did before retrying it here. " +
  "Long-running work and periodic monitoring belong in a thread (`create_thread`) or an existing automation (`automation`, kind `once` or `recurring`, `thread: child`) — move the work there instead of retrying it in this conversation.";

export function timeoutForContext(context) {
  if (context === "main") return MAIN_CHAT_BASH_TIMEOUT_SECS;
  if (context === "thread") return DEFAULT_BASH_TIMEOUT_SECS;
  return DEFAULT_BASH_TIMEOUT_SECS;
}

export default function (pi, context = process.env.ZERON_TOOL_TIMEOUT_CONTEXT) {
  const defaultTimeout = timeoutForContext(context);

  pi.on("tool_call", async (event) => {
    if (event.toolName !== "bash") return;
    if (!event.input || typeof event.input !== "object") return;
    if (event.input.timeout === undefined) {
      event.input.timeout = defaultTimeout;
    }
  });

  pi.on("tool_result", async (event) => {
    if (context !== "main") return;
    if (event.toolName !== "bash") return;
    const content = Array.isArray(event.content) ? event.content : [];
    const text = content
      .filter((part) => part && part.type === "text" && typeof part.text === "string")
      .map((part) => part.text)
      .join("\n");
    const timedOut =
      text.includes("Command timed out after 30 seconds") ||
      text.includes("Command timed out after 30000 milliseconds");
    if (!timedOut) return;
    return {
      content: [
        ...content,
        { type: "text", text: `\n\n[Crosspond] ${MAIN_CHAT_TIMEOUT_NOTICE}` },
      ],
    };
  });
}
