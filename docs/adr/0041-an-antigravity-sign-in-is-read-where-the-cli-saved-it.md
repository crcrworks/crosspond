# 0041 — An Antigravity sign-in is read where the CLI saved it, not only where we asked

- Status: accepted
- Date: 2026-12-02
- Issue: #203
- Builds on: #197 (the paste-code sign-in that replaced the ACP `authenticate` flow)

## Context

Signing in to Antigravity on the MacBook ended with the card error *Antigravity
reported a successful sign-in, but saved no Google login.*: the CLI exited 0,
and the engine's post-sign-in capture found nothing.

The capture read two files under the throwaway `GEMINI_HOME` the sign-in ran
in — `antigravity-acp/antigravity-oauth-token` (unified CLI) and the legacy
`antigravity-acp/acp_token.json`. The paste login asked for exactly that by
setting `SSH_CONNECTION`, which older unified builds read as "keep the OAuth
token in a file". On the MacBook's build it no longer means that: the CLI kept
its login in the **login Keychain** (service `gemini`, account `antigravity`,
value `go-keyring-base64:<base64 JSON>`), which is its default storage on
macOS. The token was saved, the CLI said so, and Crosspond looked in a file
that was never written.

Two smaller holes sat next to it:

- `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` is the variable the CLI honours for
  file storage (verified against 1.5.18: with it the CLI reads the token file
  and ignores the Keychain; without it, the other way round). Crosspond never
  set it.
- `detect_antigravity_login` counted Keychain accounts `antigravity-acp` and
  `antigravity-acp-business` only. The CLI's item is `antigravity`, so a
  Keychain-only login was invisible in the list as well.

## Decision

**Ask for the file, and read the Keychain when the CLI used it anyway.**

- `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` is set beside `SSH_CONNECTION`
  everywhere Crosspond wants the token file: the paste login, the isolated
  refresh, runs whose home holds a file login, the sign-in home's discovery
  environment and the cloud hand-off. An older build ignores an unknown
  variable, so nothing regresses there.
- **`antigravity_capture` falls back to the CLI's own Keychain login** when no
  token file appeared (macOS only, and only when the config allows reading the
  Keychain — never in tests). This is the one place Crosspond reads an
  Antigravity Keychain *secret* rather than presence: it is saving the login
  the CLI just reported making, not looking at a login nobody offered.
- **Detection counts `antigravity` too**, so a login the CLI keeps only in the
  Keychain is listed as the live login instead of vanishing.
- **When neither place has it, the error says both and what to try** — the
  token path, the Keychain, and "check for an Antigravity CLI update, then sign
  in again" — and when the Keychain refused or timed out it says that instead
  (allow the prompt / unlock the Keychain). No path ends in a dead end.

## Consequences

- A sign-in that lands in the Keychain is saved, activated (its token file is
  written where runs read it) and named in the list, instead of failing after
  the person already approved the Google screen.
- Runs that have a file login now really use it: forcing file storage is what
  makes account switching on a device with both a file and a Keychain login
  mean what the list says.
- The Keychain read is bounded at 15s like every other `security` call, so an
  unanswered consent dialog delays one sign-in rather than hanging it.
- The `go-keyring-base64:` decoding is the CLI's encoding, not a stable API: a
  value that doesn't decode is reported as "the Keychain didn't answer", which
  is the honest answer.
