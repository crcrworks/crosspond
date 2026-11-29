# ADR 0017: Settings makes a first version instead of interviewing

- Status: Accepted
- Date: 2026-12-01
- Refines [ADR 0015](0015-the-settings-bot-is-built-in.md), which made the
  settings bot the one way to make a bot

## Context

ADR 0015 made bot creation a conversation with Settings rather than a form,
and its shipped guidance went one step further than the mechanism needed:
`settings_bot::INSTRUCTIONS` said *"Ask first, then make it — never invent a
name or a model the person did not choose"*, and the bundled `create-bot` skill
said to gather four details and *"If a detail is missing, ask."*

In practice that turns an ordinary request into an intake form. Asked to
"make a bot for testing crosspond", Settings asked for a name, what kind of
testing was meant, and which model — three questions before anything existed.
None of those answers is worth a turn: a name can be derived from the purpose,
the request is already the `BOTS.md` text, and a harness's own default model is
the right first answer. The person wanted a bot to use and refine, and a
settings screen that interviews is worse friction than one that assumes.

The safety that mattered in the first policy — no invented model ids, no
destructive or expensive choices without a word, no duplicate bots — does not
depend on asking about ordinary preferences. It can be kept while the ordinary
details are defaulted.

## Decision

1. **Default to the smallest useful bot now.** `INSTRUCTIONS` and
   `CREATE_BOT_SKILL` tell Settings to make a bot straight away with
   conservative defaults, and to state those assumptions in one or two lines
   after it exists:
   - a short plain **name** derived from the requested purpose;
   - **purpose**: the person's request, written as instructions to the bot, and
     minimal — it becomes the new bot's `BOTS.md`, which they can edit;
   - **harness**: one this installation already has working when there is no
     reason to pick another (`list_models` says what the device offers);
   - **model**: unpinned, so the harness's own default decides, unless the
     person named one or the work clearly calls for it;
   - **projects**: none unless the work clearly belongs in a repository.

2. **Ask only when it matters.** A missing ordinary detail is not a reason to
   stop. Settings asks when a choice is blocking, destructive or expensive, or
   when a guess would make the bot wrong in a way the person has to undo —
   which of two repositories, a delete, an expensive model nobody asked for.
   What the unchanged safety boundaries still are: never guess a model id that
   a harness does not declare, never delete without the person's word in the
   conversation, and never create a second bot to fix the first.

3. **The unit tests pin the policy.** `settings_bot`'s tests assert that the
   first policy's wording (`Ask first`, `If a detail is missing, ask`,
   `never invent a name`) is gone from both constants, that the default-first
   guidance and each default are present, that asking survives only in its
   bounded form, and that the do-not-duplicate rule is stated in both.

4. **No engine mechanism changes.** This is prompt and skill text, compiled in
   and seeded exactly as ADR 0015 describes. The tools, their gating and the
   engine's own refusal of the settings bot's deletion are untouched.

## Consequences

- A request like "make a bot for testing crosspond" produces a usable bot in
  one step, named and instructed from the request, on a harness that works,
  with the assumptions reported — and the person refines it by talking, which
  was the point of making creation a conversation.
- Settings can be wrong in a cheap way: a name or a harness it inferred. The
  correction is an ordinary edit of `BOTS.md` or `configure-model`, not a
  second bot, and the guidance says so.
- Expensive and destructive choices still stop for a word, so defaulting does
  not become spending someone's money or deleting their bot silently.
- The guidance is seeded text: an installed profile's hand-edited `BOTS.md` is
  still the person's, while the bundled `create-bot` skill is refreshed by the
  engine on restart, so this policy reaches existing installations.
