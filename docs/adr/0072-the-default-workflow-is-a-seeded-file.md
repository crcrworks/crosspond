# 0072 — The default workflow is a seeded file, not engine data

- Status: Accepted (implemented: `crates/engine/workflows/development.yaml` and
  `development.md`, `workflows::seed_development` and
  `workflows::seed_development_for_bots`, `TemplateLibrary::bundled` and
  `for_bot_home`, `BotStore::ensure_memory`, and — for a home that already
  exists — the boot walk and `Sessions::seed_development`)
- Date: 2026-12-07
- Issue: [#420](https://github.com/crcrworks/crosspond/issues/420), amended by
  [#444](https://github.com/crcrworks/crosspond/issues/444) (homes made before
  this change reach the seed)
- Amends: [0021](0021-lightweight-workflows.md) §2 ("the procedure is bundled
  data, not code") — the procedure *and* the template are now shipped files the
  engine seeds into the bot's home, and the engine keeps no second copy of the
  stage list
- Builds on: [0030](0030-a-workflow-is-a-file-in-the-bot-home.md) (a template is
  a file in the bot's home), [#80](https://github.com/crcrworks/crosspond/issues/80)
  (a sync must not reseed a deleted file),
  [#145](https://github.com/crcrworks/crosspond/issues/145) (templates as data)

## Context

ADR 0030 made a template a file in the bot's home, and ADR 0021 had already
made the *procedure* markdown that ships with the engine. Both stopped one
template short of the rule they set: `development` — the one workflow a bot
uses unless it is told otherwise — was a Rust literal
(`development_template()` in `crates/engine/src/workflows.rs`) with its
procedure compiled in by `include_str!`. So the default was the only method a
person could not read, diff, copy or edit: a change to a stage, a `publishes`,
a cap or a transition needed an engine release and a swapped binary, and the
one procedure a bot needs most was invisible in its own home.

There was also a second copy of one fact. The stage list lived in Rust, the
procedure lived in markdown, and a unit test walked the markdown to keep the
two in step — a test that exists only because the halves cannot be edited
together.

The issue's hard part was not moving the file. It was deciding what a home
with **no** `development.yaml`, or one that does not parse, is answered with,
and what a seeded file does when a later release changes the engine's copy.

## Decision

1. **The engine ships the pair, not a literal.**
   `crates/engine/workflows/development.yaml` is the only copy of the default
   method's stages, entry, terminal stage, counted edges, contracts and
   declared transitions; `development.md` is its procedure, beside it. Both are
   `include_str!` assets parsed by the same `parse_template` a bot's file goes
   through, and `development_template()` is that parse cached in a `OnceLock`.
   No Rust code names a stage: the engine reads the shipped file exactly as it
   would read the bot's copy.

2. **The pair is seeded into the bot's home, once, under `workflows/`.**
   `BotStore::ensure_memory` and `ensure_home_without_memory` call
   `workflows::seed_development`, which follows `bot_skills::sync`'s contract:

   - **create only what is absent** — a file that is already there is the
     person's (an edit, a rewrite, a copy from another engine) and is never
     overwritten;
   - **run once per home** — a `.seeded` record in `workflows/` means a file
     the person deleted stays deleted (issue #80: a deleted `BOTS.md` means
     "no extra instructions", not "make one again"). A seeded file is a
     starting point, not a sync;
   - **never fail a caller** — a seed that cannot be written is a warning, and
     the home is still a home.

   Those two paths are reached mainly when a home is *made* — a bot create, a
   subbot create, the settings-bot seed — which is why a pre-#421 home, whose
   make happened under an engine that did not seed, could go without the pair
   (amendment: #444). They are not only creation paths, though: `write_file` and
   `write_file_if_empty` (`SetBotInstructions`, `SetBotMemory`) call
   `ensure_home` for an existing bot too, so a settings write seeds that home as
   well. What was missing was a caller that runs with no write at all, and that
   is what the two below are:

   - **at boot**, `workflows::seed_development_for_bots` walks the bot rows and
     subbot rows the profile holds (`read_bots`, `read_subbots`) and seeds each
     home, beside the settings-bot seed. A home from before this change gains
     the pair on the next launch without anything else happening;
   - **before every bot turn**, `Sessions::seed_development` (called from
     `Sessions::sync_bot_skills`, the path run assembly already takes) seeds the
     one home the run's effective identity names — the subbot's own for a
     subbot, the bot's for the worker — by calling `workflows::seed_development`
     on it directly. A run's identity is a single folder, not a row list, so it
     does not go through the walk. Neither path calls `ensure_home`: that would
     write a deleted `BOTS.md` back (issue #80), which is exactly what
     `bot_skills::sync` refuses to do.

   The `.seeded` record is what makes every route cheap and safe — the creation
   paths, the boot walk and the turn: a home that was seeded, or whose pair was
   deleted after seeding, is a no-op. A bare
   `workflows/` folder is not evidence of a seed, so a home whose folder exists
   without the record (the shape a pre-#421 home has) is seeded like a new one.

   Every subbot home goes through `CreateSubbot`'s `ensure_home` /
   `ensure_home_without_memory` when the row is made; there is no
   `subbots::ensure_home` — it had no caller and was removed (#444).

   The seed writes the YAML behind a `# zeron-seed: <sha256>` comment and a
   short note saying the file is the bot's to edit. The marker is a YAML
   comment, so the file is still a plain template. The procedure markdown
   carries the same kind of marker, hashed over the markdown itself, and the
   marker is stripped before `workflow_skill` lends the text (issue #578): a
   prose correction is as visible as a stage-list correction.

3. **The fallback is (a): the seeded file first, the engine's own copy as the
   last resort, and the reply says which.** This is deliberately the reading
   issue #80 does not forbid. There, a missing `BOTS.md` meant *extra
   instructions nobody wrote*; here, the default is what makes `start_task`
   with no `workflow` work at all. A bot whose file is broken, or a home that
   never got the seed, must still have a default. So:

   - `TemplateLibrary::bundled()` is the engine's copy, `bundled: true`;
   - `for_bot_home()` starts from it and lets a **loadable** home file with the
     same id replace it — the existing ADR 0030 rule, unchanged;
   - a home file that is missing leaves the engine's copy in place, and one
     that does not parse leaves it in place *and* is reported by name with its
     reason under `rejected`;
   - `workflow_templates` says which copy answered (`bundled`), so the fallback
     is never silent, and `workflow_skill` returns whichever markdown belongs
     to the entry that answered.

   Deleting the seeded file is therefore "use the engine's copy", which is a
   coherent answer for the one method a bot cannot be left without — while the
   seed never puts the file back.

4. **Drift in the engine's copy is reported, never overwritten.** A seeded
   file records the checksum of the engine copy it came from. `workflow_templates`
   adds `seededFrom`, `skillSeededFrom` and `staleSeeded` to every entry:
   `seededFrom` and `skillSeededFrom` are the recorded template and procedure
   checksums, and `staleSeeded: true` says **either engine copy has moved**
   since this home was seeded. The two markers are separate because the YAML
   and the prose can move independently (issue #578); a home seeded before the
   procedure was marked reports no `skillSeededFrom`, and its stale template
   marker is still the visible drift.

   An edit by the person or the bot is deliberately *not* reported as stale. It
   is the file they meant, the engine never overwrites it, and its content is in
   front of whoever opens the home — there is nothing a flag could add. What
   `staleSeeded` reports is the one difference a reader cannot see by reading
   the home: that the default this engine would seed today is not the default
   this home was seeded from. A bot editing its file and a later release moving
   the asset are therefore told apart: the first is invisible to the flag and
   the second is named.

   The divergence is *accepted* either way — the copy at home is the truth — and
   taking the new one is the ordinary `workflow_templates` read plus a file
   edit. The engine never rewrites the file and never declares a version to
   reject.

5. **The shipped pair's consistency is a test where the seed is written.** The
   drift test survives, aimed at the assets: `the_shipped_development_skill_names_every_stage_it_has`
   parses the shipped YAML, asserts the stages, the edge set with its one cap,
   the transition count and the contracts, and walks the shipped markdown for
   every stage and deliverable. A second test (`the_shipped_development_is_a_build_asset_the_engine_reads`)
   asserts the seeded text is the asset behind the marker and parses back to
   `development_template()`. There is no runtime warning in `workflow_skill`:
   the markdown is the bot's file, and the engine has never parsed it (ADR
   0021 §2) — policing a person's prose is not the guard's job.

## Consequences

- A bot's home shows the method it uses: `workflows/development.yaml` and
  `workflows/development.md` are readable, diffable and editable, and the
  default is no longer a special case in `workflow_templates`.
- A change to the default method is a file edit in the shipped assets, not a
  Rust literal — the engine still has to ship the file for other bots, but it
  no longer *knows* the stages.
- Every existing home gets the pair on its next `ensure_home` — a bot create, a
  subbot create, the settings-bot seed, or any home-file write
  (`SetBotInstructions`, `SetBotMemory`) — and, for a home that gets none of
  those, on its next boot (the walk over the profile) or its next bot turn
  (`Sessions::seed_development`; neither calls `ensure_home`, per §2). It keeps
  whatever it had. Nothing migrates; there is nothing to migrate.
- Two copies of "the default" now exist on a seeded device: the engine's asset
  and the home file. They are reported apart (`bundled`, `staleSeeded`) rather
  than kept identical by overwriting. A person who wants the engine's copy back
  deletes the file and keeps it deleted; a person who wants the newer default
  reads the report and copies the asset.
- A run in flight is unaffected: it froze its template at birth (ADR 0030), so
  editing the seeded file changes the next run and never the one walking.
- The engine's fallback is a copy, so "there is only one copy" is true of the
  *definition* (`development.yaml`) and not of its distribution. That is the
  price of (a); it is paid knowingly, and it is why the seed is marked.
