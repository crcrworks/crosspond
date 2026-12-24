---
name: browser
description: Drive Crosspond's own browser tabs — list, open, snapshot to refs, act by ref, recover a stale ref, and leave the person's steps to them. Read before the first browser call.
---

<!-- zeron-skill: browser — shipped by Crosspond; this copy is refreshed when the shipped text changes. -->

# Driving the browser

`browser` works the tabs of Crosspond's own window. The tool's description is
the contract; this is the loop it assumes and the habits that keep it short.

## The loop

1. **Know the tabs.** `list` is the tabs this chat owns. `open` a `url` (and a
   `title`, so the person can find it) when the work needs a page that is not
   there. A tab belongs to the chat that opened it: another chat's tab is not
   yours, and naming it is an error rather than a shortcut.
2. **Read once.** `snapshot` answers a tree of lines — indent for depth, then
   `e12@3 role "name" [states]`, and `(the person's)` on a node you may not
   touch — plus the readable body `text` on a separate bounded channel.
   Viewport elements and text come first, and bare `div`/`span` wrappers are
   walked through rather than listed. Narrow a large page with `scope` (a ref
   subtree or a landmark name such as `main`), `role`, or `nameContains`
   instead of reading everything. When the answer is truncated, read its
   `scanned`/`matched` counts, viewport counts, and `hint` for what to narrow
   or scroll to next.
3. **Act by ref.** `click` a ref, `fill` one and its text, or `scroll` one;
   `press` sends a `key` to the page, or to a ref when the key belongs to one.
   Never a selector, never a coordinate, never a ref you did not read.
4. **Ask for the view when the act moved the page.** An act that can change the
   page answers `changed: true`; `includeSnapshot: true` on that same call
   returns the fresh snapshot, so confirming a click is not a second call.
5. **Wait in the browser, not the shell.** `wait` takes text (`textAs`), a ref,
   or the page settling. A shell `sleep` spends the turn and watches nothing.

## The Decision Model fast loop

When Settings → Models has a **Browser Decision Model** chosen (for example
`gemini-decision-2` or `jev-latest`, using the key already saved under
Settings → Providers → Decision Model), `browser { action: "goal", goal: "…",
maxSteps: 6 }` runs a short inner loop of `click`, `scroll` and `wait` through
the same snapshot/ref path. Off (the default), the row is absent from the
usable flow: work the page with the manual verbs above.

The loop is deliberately bounded and only acts on safe interactive refs. It
returns `status: "complete"` when the Decision Model is confident the goal is
met; otherwise it returns `escalated: true` with a `reason`, the latest
`snapshot`/`tree`/`text`, and a `trace` of the steps it took. Escalation is
immediate when the next step needs `fill`/text input, confidence is low, the
page is sensitive/login/CAPTCHA/blocked, nothing changed after an act, a
Decision Model or browser call errored or timed out, the loop hits `maxSteps`,
or the Decision Model asks to escalate. Read the snapshot and trace and
continue manually from there — do not retry the same `goal` blindly.

## Refs, and what "stale" means

- A ref belongs to its element, not to a snapshot. Taking another snapshot
  keeps the refs of nodes still in the page and numbers only new ones, so you
  take one to *find* a node, never to "refresh" refs you already hold.
- A ref is stale only when its document was replaced, its node left the page,
  or the node changed enough that acting would guess. The refusal names the
  cause and the live generation. Recovery is exactly one new snapshot and one
  retry with the ref it gives; a second failure means the page is not what you
  think it is — re-read the goal, not the snapshot.
- A tab with no page (`NoPage`) wants `open` or `navigate` once, then a
  snapshot. A tab that is gone (`NoSuchTab`) may have been closed by the
  person, from the Browser's Bot tabs list or a viewer: open a fresh one if the
  work still needs a page, and say in the chat which one went.

## What is not yours

- **A password, a payment, a one-time code or a confirmation is the person's.**
  The tool refuses it and marks the node `(the person's)`. Say in the chat
  which step you stopped at and what you did just before it, then let them do
  that step in the page. Do not read the field, do not look for another way to
  submit the same form, and do not ask them to type the secret into the chat.
- **A tab the person has taken over is theirs while they hold it.** Work in
  another tab, or ask them to hand it back; do not retry into the refusal.
- **No JavaScript.** A page that only answers a script is a limit, not a
  puzzle: say what the page refused to do rather than reaching for a shell or
  a second browser.
- **The app is the browser.** With Crosspond's window closed there are no
  pages, and the tool says so: ask the person to open the app. Never start
  another browser with a debug port instead.

## Keeping it small

- One tab per piece of work, titled after it. `close` a tab you opened when the
  work is done, unless the person is looking at it.
- A snapshot is bounded (400 nodes listed after scanning up to 10,000 elements,
  24 deep; body text capped) and says when it was cut. Narrow with `scope`
  (a ref subtree or landmark like `main`), `role`, or `nameContains`, or scroll
  the page, rather than reading everything at once — the lines are context you
  pay for.
- `screenshot` is **not available on the production host**: it is refused there
  (the native capture hook is not implemented yet). Use the snapshot's node
  tree and body `text` for reading and confirming state.
- Report the page's own words when the person needs them, not your paraphrase
  of a wall of nodes.
