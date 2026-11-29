# Development workflow

A procedure for one task of code work: implement, review, fix, propose the merge.
The **engine keeps your position**; you keep the judgement. Never hold the stage,
the fix round or the acceptance criteria in your head over a restart — read them
back with `workflow_state` and record every move with `advance`. If a call is
refused, the refusal names the reason: read it and correct the call, do not work
around it.

Stages: `implement` → `review` → `fix` (loop) → `merge-proposal` → `done`.

The run belongs to the chat that does the work. If a bot handed you this task as
a thread, the thread is the task: start the run here, and every move below is
recorded here. A bot's own conversation walks a run only for the work it does
itself — not for a thread's task.

## 1. Start, and freeze what "done" means

1. `workflow_skill` (`development`) if you have not read this file in this task.
2. `workflow_state` with `action: "start"`, the task's acceptance criteria copied
   from the issue (one item per line, as the person stated them) and, optionally,
   a `task` name. The engine writes the run at `implement` and **freezes** the
   criteria.
3. If you started without them, `workflow_criteria` with `action: "set"` once.
   The engine accepts that write **once**: after it, the criteria are read-only,
   and a later `set` is refused on purpose. If the person changes the goal, that
   is a new task and a new run — not a rewrite of this one.
4. Read the frozen criteria before every judgement below. They are the only
   standard of done you have.

## 2. `implement`

Do the work in this thread, not in prose: the change, the tests, the
verification. Work against the criteria, not against a plan you made up.

When — and only when — every criterion is met and you have run the checks the
repository asks for, `advance` to `review` with `edge: "implement-review"` and a
`note` that says in one line what you did and what you ran. Do not advance on a
hope: a review that arrives with the work half done costs a whole round.

## 3. `review`

Review the change the way a careful reviewer would, in this thread:

- every frozen criterion, one at a time: met, or not, and where you can see it;
- what the change broke or left untested, including the paths nobody named;
- the diff itself read top to bottom, not the summary of it.

Then record the verdict. A pass is `advance` to `merge-proposal` with
`edge: "review-merge"` and a `note` naming what you checked. Anything else is a
`fix` round: `advance` to `fix` with `edge: "review-fix"` and a `note` that lists
the findings as concrete, checkable items.

**At most three fix rounds** (`review-fix` traversals). The engine counts them,
`workflow_state` reports the count and whether the limit is reached, and a fourth
`review-fix` is **refused** as an exhausted loop rather than counted: the cap this
file states is a guard the ledger keeps, not advice a restart can quietly forget.
Two rounds is already a sign the first implementation was thin: in the `note` of
the third, say plainly what keeps failing and stop guessing — that is a question
for the person, not a fourth round. Leave the loop by proposing the merge
(`review-merge`), or stop and ask.

## 4. `fix`

Change exactly what the findings name, and nothing that they do not. Re-run what
the repository asks for, then `advance` back to `review` with
`edge: "fix-review"` and a `note` that says what you changed for which finding.

## 5. `merge-proposal`

Write the proposal the person will actually decide on: what changed, why, what
was verified (commands and their result), what remains uncertain, and the links
(a pull request, a branch, a commit). Do not merge anything yourself, and do not
describe the proposal as already agreed.

## 6. `done`

`advance` to `done` with `edge: "merge-done"` once the person has merged, or told
you the work is finished. `done` is terminal: the engine refuses any further
advance, and the run stays as the record of how the task went.

## Rules the engine enforces (so you do not have to)

- The stage is one the workflow declares; a run in `done` does not move again.
- Loop counts only go up, and they survive a restart: a fix round is never
  silently reset. A capped edge (`review-fix`, at most three) is refused past its
  cap, so three rounds is the most a run records however long it takes.
- Frozen criteria are read-only; the refusal is the reminder that the goal was
  agreed before the work started, not after it.
- One run per task, and one run per chat. Another chat asking about it is
  refused; the app can read every task's stage.
- A thread gets a task's workflow, not the bot's authority: `create_thread` and
  `message_bot` belong to the bot's own conversation.
