# Privileged commands (sudo)

Some maintenance work an agent needs — restarting a system service, writing a
config file under `/etc`, repairing a package — needs administrator rights on
the person's macOS or Linux machine. Crosspond asks the person for that one
command in a masked card and runs it once with `sudo`, without ever giving the
password to the model or storing it in the Vault.

## Why not the Vault

The Vault is for reusable credentials. A login password is not a reusable
credential for an agent: `docs/design/vault.md` keeps agents and plugins from
reading Vault values and allows secrets to be used only through a host proxy.
The host-owned one-shot sudo executor is that host proxy for elevation:

- the password is never written to the Local Vault, the transcript, the
  workspace, or a log;
- an agent cannot read or answer the card;
- only the command's exit status, bounded output and timing come back.

## Flow

1. An agent in a chat with full access calls the MCP tool
   `run_privileged_command` with `command`, optional `cwd`, `reason` and
   `timeout_secs`. The tool (or the app) calls the device-local RPC
   `RequestPrivilegedCommand`. Agents may name only their own chat and must
   already be allowed to run commands there.
2. The engine records a ledger row of kind `PrivilegedCommand` with
   `requires_human: true`, the command, folder and reason, and emits a
   transcript input card. The card is not an approval, cannot be answered by
   `RespondInput`, and carries no secret.
3. In the app the pending card appears in the composer as a masked password
   field (never the chat draft) with the command, folder and reason. Cancel
   closes the request without running anything.
4. On submit, the app calls the local-only RPC `RespondPrivilegedCommand`
   with `{requestId, secret}`. The engine's agent gate and session layer refuse
   any non-person or non-local caller, and `RespondInput` refuses this kind.
5. In host memory the engine zeroes nothing until the run ends: it opens a
   private Unix socket (`0600`), generates a one-shot token, and spawns
   `sudo -k -A -- <shell> -c <command>` in the user's folder. `SUDO_ASKPASS`
   is the engine executable itself, run in askpass mode (`ZERON_SUDO_ASKPASS=1`)
   before any other startup; the helper receives only the socket path and
   token in its environment, fetches the password from the engine socket after
   checking the token, prints it to sudo, and exits. Sudo closes inherited
   descriptors above 2, so the password never rides on a pipe fd, argv, the
   environment, or a temp file.
6. The engine strips inherited `ZERON_*` variables from the sudo child, runs
   the command under the existing `commands` machinery (owned process group,
   bounded output, timeout, shutdown grace), redacts the password from output
   as a final defence, and runs `sudo -k` before returning so no timestamp is
   reusable. The password's buffers are overwritten (`write_volatile`) in the
   helper and in the engine's shared secret on drop.
7. The ledger row is updated with the outcome (exit code, bounded output,
   timeout, duration) and the agent's poll of `GetPrivilegedCommandRequest` —
   waiting up to `MAX_WAIT` when `wait_secs` was given — receives only that
   outcome, never the password.

## Surface

- `RequestPrivilegedCommand`, `GetPrivilegedCommandRequest`: local-only,
  peer-refused, and agent-allowed behind the agent gate (own chat only).
- `RespondPrivilegedCommand`: local-only and refused to agents at the RPC
  gate; also refused by the generic `RespondInput` path.
- MCP tool `run_privileged_command`: compact declaration, poll-based wait so a
  single RPC connection is not held open while sudo runs.
- ZGX: `ds/composer_ask.luau` `Privileged` card, `screens/chat/asks.luau`
  plumbing, `chat.respond` decision `"privileged"`, and
  `chat.cancel_privileged`.

## Limits

- macOS and Linux only; Windows UAC is out of scope and the command returns a
  clear error there.
- The user's own `sudo` policy decides whether the password works. The
  password is not validated before execution.
- One card authorises one command; no password or timestamp is kept for the
  next call.
