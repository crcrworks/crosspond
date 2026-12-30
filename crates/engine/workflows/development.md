---
title: Development
description: >-
  Use by default for repository work (features, bug fixes, perf, "why",
  refactoring, swarm-race, prototypes, specs, evals, visual parity): run via
  start_task, not a plain thread. Skip only for quick Q&A or non-repo tasks;
  clarify unclear criteria with the person before starting. Name the start node
  or path directly.
---
# Development workflow

One procedure for a task of code work, in the shape of the work it turns out to
be: `feature`, `bug-fix`, `perf`, `why`, `refactoring`, `swarm-race`,
`prototype`, `spec`, `eval` or `visual-parity`. The workflow has no routing
gate: the starter names the **start node** (or the path whose entry is that
node), and the run begins there. A **path** narrows the route the run walks
(issue #419); the **engine keeps your position and walks the stages**; you keep
the work. The template declares each stage's transition, so the engine moves the
run when a stage's deliverables land, opens the reviewer for a judged stage, and
takes the step a verdict's word routes to. The working AI may also choose a next
node dynamically when the work calls for it (issue #1206). You do not narrate
the walk: record what the stage hands over, and read the position back with
`workflow_state` rather than holding the stage, the fix round, the path or the
acceptance criteria in your head over a restart. The engine wakes you only when
a step is yours — a loop at its cap, an escalated verdict, a decision that
belongs to the person — and the wake says what the ledger refused. If a call is
refused, the refusal names the reason: read it and correct the call, do not work
around it.

At start, a compact **ledger snapshot** (purpose, acceptance criteria, route and
decisions so far, and gates not yet passed) is distributed to every non-reviewer
node's brief. A `role: reviewer` gate gets neither the snapshot nor transition
targets: it sees only the frozen criteria and the deliverables. The parent work
thread **deposits** the destination it intends with `advance` (`deposit:
"<stage>"`); the reviewer answers OK or NG with `workflow_verdict`, OK moves to
the deposited stage, and NG returns the work to the parent with the notes. Gates
and caps remain template invariants: `merge` requires a separate-role `review`
pass, and `confirm` requires the person's approval, so no deposit can skip them.

## Start nodes and the paths

Every run starts at a start node: `feature` and `visual-parity` start at
`implement`; `bug-fix` at `reproduce`; `perf` at `baseline`; `why` at
`observe`; `refactoring` at `characterize`; `swarm-race` at `attempt`;
`prototype` at `prototype`; `spec` at `spec`; `eval` at `eval`. The template's
own entry is `implement`. A path can be named at start (`workflow_state` action
`start` or `start_task` with `path: "bug-fix"`), or the starter can name a start
node directly (`start: "reproduce"`); a name the template does not declare is
refused by name before anything is written. Naming none starts at the template's
entry. The path is frozen with the criteria; a stage outside it is not offered
by `nextStages` or taken by a declared transition, but the working AI may still
move to any declared stage dynamically once the stage's deliverables are in.
The `tiny` path is gone: the lightweight route is the reviewer's `trivial`
outcome on `review`.

| path | starts at | stages it normally walks | choose it when |
| --- | --- | --- | --- |
| `feature` (the default route's subgraph) | `implement` | `implement` → `review` → `fix` → `merge-proposal` → `merge` → `done` | something new is built or changed to a stated goal |
| `bug-fix` | `reproduce` | `reproduce` → `root-cause` → `fix` → `review` → `merge-proposal` → `merge` → `done` | it is broken and the cause is not named yet |
| `perf` | `baseline` | `baseline` → `change` → `measure` → `review` → `fix` → `merge-proposal` → `merge` → `done` | a number is the criterion, and a measurement can end the run |
| `why` | `observe` | `observe` → `interrogate` → `cause` → `decide` → `done` | the answer is an explanation, and "do not change it" is a valid one |
| `refactoring` | `characterize` | `characterize` → `restructure` → `review` → `fix` → `merge-proposal` → `merge` → `done` | the shape changes and behaviour must not; characterize first when the code has no coverage |
| `swarm-race` | `attempt` | `attempt` → `synthesize` → `review` → `fix` → `merge-proposal` → `merge` → `done` | several independent attempts are compared before one is kept |
| `prototype` | `prototype` | `prototype` → `prototype-review` → `done` | a time-boxed experiment or spike records hypotheses and findings and concludes without shipping a change |
| `spec` | `spec` | `spec` → `spec-review` → `implement` → `review` → `fix` → `merge-proposal` → `merge` → `done` | a design or specification must be written and pass a judged review before implementation |
| `eval` | `eval` | `eval` → `eval-review` → `implement` → `review` → `fix` → `merge-proposal` → `merge` → `done` | an evaluation or benchmark captures measurements and decision criteria before deciding whether to implement |
| `visual-parity` (`mergeMode: confirm`) | `implement` | `implement` → `parity` → `visual-review` → `review` → `fix` → `merge-proposal` → `merge` → `done` | implementation is judged against a visual reference, with parity evidence and a visual/design review before merge |

A path is a name over stages the template already declares, never a condition:
it does not read a score or an artifact, and it cannot add a stage its file does
not have. Its job is to narrow where a run starts and what it normally walks;
the subgraph boundary itself is the graph's topology.

### The start nodes

Each path's entry is its first stage, and none is a judged routing gate. The
work stage decides where to go next, or the template's declared transition
does:

- **`why`** begins at `observe`, stays inside the investigation subgraph
  (`observe → interrogate → cause → decide`), and ends in `done`; its subgraph
  cannot reach `implement` or any pull-request stage.
- **`feature`** begins at `implement` and walks `implement → review` and, unless
  the diff is genuinely trivial, a `merge-proposal`. `review` decides tiny
  against the actual diff.
- **`bug-fix`** begins at `reproduce`: reproduce and name the cause before
  fixing.
- **`perf`** begins at `baseline`: a change judged by a number.
- **`refactoring`** begins at `characterize`: a shape change that must preserve
  behaviour.
- **`swarm-race`** begins at `attempt`: several independent attempts that must
  be compared.
- **`prototype`** begins at `prototype`: a time-boxed experiment or spike whose
  report records hypotheses, what was tried and findings, and `prototype-review`
  concludes the run without publishing or merging a pull request. The subgraph
  has no `publish-pr` stage.
- **`spec`** begins at `spec`: `spec` → `spec-review` is a judged revision loop
  (at most two `spec-review-spec` rounds), and the review's `advance` hands the
  approved plan to `implement`.
- **`eval`** begins at `eval`: `eval-review` routes `implement`, `conclude`
  (ending in `done` with no pull request), `needs-more-evidence` (back to `eval`,
  at most two rounds), or `escalate`.
- **`visual-parity`** begins at `implement`: `parity` captures the evidence,
  `visual-review` is the judged design review, and the final merge waits for the
  person (`mergeMode: confirm`).

## The judged stages, and the words a judgment may use

`review` is judged on every route, and `merge-proposal` is judged wherever the
route includes it. So is the stage that
certifies a route's evidence: `root-cause` on `bug-fix`, `cause` and `decide` on
`why`, `measure` on `perf`, `prototype-review` on `prototype`, `spec-review` on
`spec`, `eval-review` on `eval`, and `visual-review` on `visual-parity`. A judged
stage's move needs a verdict from a context that
did not do the work — its decision role's thread of this task, following that
actor's own read-only setting, with the frozen criteria and your deliverables in
hand. The engine opens that thread
and briefs it as soon as the judged stage's deliverables are recorded (and at
the start when the run begins in a judged stage), so it is already reading
while you stop; you do not open it. The parent work thread deposits the stage it
intends the gate to move to (`advance` with `deposit: "<stage>"`), which moves
nothing yet; the reviewer is not told the deposit, sees only the criteria and
deliverables, and answers OK/NG. An OK takes the deposited destination and an
NG returns the work to the parent with the reviewer's notes. That thread records the
verdict with `workflow_verdict` and writes nothing else. You cannot judge your
own stage: the engine refuses a verdict from the chat walking the run, and this
chat is not offered the verdict tool at all — identity, not an obstacle to work
around.

A stage may list **outcomes**: named words its judgment can use, each routed by
the template to its own next stage (`workflow_state` → `contract.outcomes`).
`review` declares `trivial` (→ `merge`:
the actual diff is genuinely small, so it goes to the agent-merges stage without
a proposal), `standard` (→ `merge-proposal`), and `escalate`, and keeps
`loopBack` for findings that go to `fix`; `root-cause` on `bug-fix` declares `defect` (→ `fix`), `no-change`
(→ `done`) and `escalate`; `cause` on `why` declares `confirmed` (→ `decide`),
`no-change` (→ `done`) and `escalate`. `measure` declares `improved` (→
`merge-proposal`), `budget-met` (→ `done`), `needs-more-work` (→ `change`) and
`escalate`; `decide` declares `conclusion` (→ `done`), `needs-more-evidence`
(→ `cause`) and `escalate`. The reviewer passes one as `outcome`:

- `workflow_verdict` with `verdict` (which still says whether the work stood:
  `advance` for one of the route's yes-words, `loopBack` for another round) and
  `outcome` naming the declared word. The engine takes the step that word routes
  to — including `merge` for a trivial diff or `done` for a no-change
  conclusion. On `review`, `loopBack` without an outcome still means "back to
  `fix`", and a bare `advance` is the default `standard` route to
  `merge-proposal`.
- A word the stage does not declare is **refused by name, and nothing is moved or
  counted**. So is an `outcome` on a stage that lists none.
- A stage that lists none is judged with the three words it always had:
  `advance`, `loopBack`, `escalate`.

The words a verdict routes are the stage's evidence, not its prose: "no defect
after all" is `no-change` on `root-cause`, with the report that shows it; "the
budget was met before the change" is `budget-met` on `measure`, with the
measurement; "the diff is a one-line typo fix" is `trivial` on `review`, with
the diff that shows it.

**A judged stage can run on a dedicated decision model.** A bot's settings may
carry a `decisionModel` binding (set with `SetBotDecisionModel`): when set, the
thread that judges any workflow stage — including the start node — runs that model,
while its identity still follows the stage's decision role and the reviewer
fallback. When it is unset, the existing resolution runs: the reviewer role
(subbot and model, then the bot's thread model, then the bot itself — the
legacy `worker` fallback). A template may also give one stage its own decision
role with `decisionRole`; binding that role with `SetRoleBinding` gives that
stage a dedicated subbot or model without changing the reviewer. When this bot
binds that role, the binding overrides the bot's `decisionModel` for that stage
(its model and identity both), and an unbound declared role falls back to the
reviewer role. A
binding that names a subbot or model this device cannot run is refused by name,
never silently replaced. The verdict, outcome, scores and engine validation are the same
whichever model decides: a malformed verdict, an undeclared outcome or a
malformed score row is refused, and an unavailable decision model leaves the
stage where it is with the refusal recorded rather than moving on.

This procedure is one of the workflows you can walk, not the only one: the engine
holds templates as data, so a method is a file. Your prompt's workflow index is
the short list of what you offer — your home's `workflows/development.yaml`, plus
every other `<your home>/workflows/<id>.yaml` you (or your person) wrote — with
each one's when-to-use line, paths and judged outcomes, and `workflow_templates`
returns the full stages, edges and contracts and names any file that did not
load and why. Pick the one that fits the task before you start it, and read its
procedure with `workflow_skill`; the engine ships `development` only to seed it
into your home (and to answer for it if that file is missing or broken, which
`bundled` says), so a method — the default included — is a file, and no release
is needed to change one.

Each stage declares what it hands over. A stage does not move while one of its
deliverables is missing: the refusal names the one it is owed, and
`workflow_state` → `owed` lists them. The deliverables are files under the
run — write the artifact, not a sentence about it.

The run belongs to the chat that does the work. If a bot handed you this task as
a thread, the thread is the task: start the run here, and every move below is
recorded here. A bot's own conversation walks a run only for the work it does
itself — not for a thread's task.

A chat that holds no task — a plain chat, a shared collaboration thread — walks
no run, and `workflow_state` there says so instead of being silent: it answers
where one is walked (a bot's task, opened with `start_task` in its own
conversation, walked by the thread that task starts). Say that to the person and
let their bot start the task; do not do the stages here as if a run recorded
them, and do not `start` one — that chat is handed no tool to move it.

## The norms every stage keeps

The stages below are the machine's; these four are the work's, and they hold at
every stage rather than in one. They are pstack's norms in this procedure's
words.

**Ground before you build.** Before the first line of code, say in your own words
what the task is for and what change it asks for, from the request, the frozen
criteria, and the record of how this code got this way — the issue, the commits
and pull requests, `git log` and `git blame` on the lines you are about to
touch. An assumption the record can settle is not a question for the person. Name
the premise the change rests on in one sentence, so the review can test it rather
than orbit it; and when the record contradicts the criteria, that is a question
for the person, not a criterion to reinterpret.

**The smallest diff that meets the criteria.** Subtract before you add. No
speculative guard, abstraction, flag, retry or fallback the criteria do not
demand, and no second way to do what the repository already does one way. Every
added line is traceable to a criterion or to a proof a criterion needs, and every
removed line to a reason it was dead. A diff that grew because the approach was
wrong is a reason to rethink the approach, not to keep writing. A change that is
several independent steps is several units that each end in a check, and each one
is verified before the next begins; a choice an experiment can settle is settled
by running it, not by asking.

**Proof, not prose.** A claim that something works is worth exactly its evidence:
the command, what it printed, and the real artifact it ran against — never "it
compiles", a summary of a run, or a self-report. A check that came out
inconclusive is not a pass, and difficulty is not proof. A correction that
recurs becomes a check, a lint or a script that runs again: the thing a reviewer
can rerun is worth more than the paragraph that says it passed.

**A judgement names its principle.** When a choice could have gone another way,
say in plain words which principle decided it and what it changed ("no fallback
here: the state it would catch should never exist, and catching it would hide
what made it"), not as a tag or a slogan. Preferences and taste are the person's;
a choice an experiment can settle is yours to settle.

Where a stage section below narrows one of these, the narrower rule wins; these
are what the procedure falls back on.

## 0. Intake — a repository URL becomes a project and a thread

A person says "implement X" and hands you a repository URL. Nothing is cloned
for you: the intake is three moves, and they happen **before** a run starts,
because the thread a run walks must be placed in a project to get its checkout.

1. **Clone once, into your home.** Your home is the folder your own conversation
   runs in (`pwd` there). Keep checkouts under it: `<your home>/repos/<name>`,
   the name the repository itself has. Check before you clone: when that folder
   exists and `git -C <path> remote get-url origin` is the same URL, it is the
   same clone — reuse it, never make a second copy. A different repository in a
   taken name gets a free name (`<repo>-2`), not a second `repos` folder. Then
   `git clone <url> <path>`. A clone that fails leaves no project.
2. **Register and link it — by conversation.** `add_project {path}` with that
   absolute path. A folder that is already a project answers with that project
   and `alreadyRegistered: true` instead of failing, so asking twice is safe;
   its `id` is what you name from then on. Registering from your own
   conversation links the project to you, and the person's project list shows
   which chat added it. Do not register a second project for the same folder,
   and do not reach for the Cloud form: `add_project` takes a folder this
   machine already has.
3. **Spawn naming the project.** Start the work with `start_task` (or
   `create_thread` for work that is not one task) and pass `project` — the
   project's id or name from `add_project`. Naming it is what gives the thread
   its own checkout: the engine cuts a fresh `git worktree add` at the thread's
   drain, under the worktrees root (`~/.zeron/worktrees/<repo>/<worktree>` by
   default), on a fresh `zeron/<name>` branch off the clone's current branch. A
   thread that names no project inherits your home and gets no worktree, so the
   implementation would run in your home or in the clone directly — never that
   for code work.

**The primary checkout is a source, not a desk.** `<your home>/repos/<name>` is
where the worktrees are cut from: read it, diff it, fetch it — do not edit it,
do not commit on its branch, do not run the implementation there, and do not
build or run tests there. Every edit happens in the worktree the thread runs in,
and so does every `cargo`, `zgx` and `scripts/ci` run: build output is
per-checkout, so a build in the clone waits on the lock of any other thread
building there and leaves the worktree cold. The thread's own turn starts its run
in that checkout, so the run records it (`workflow_state` → `cwd`); a task
started from your conversation records its thread's worktree the same way once
the host has made it. The review thread reads there too: the reviewer stands in
the checkout the work was done in, not in its subbot home. If the implementation
thread reports a folder that is not a worktree, stop it before it edits: the
clone is not where the work belongs.

**The thread's worktree is the desk — and the artifact under review.** Once the
run is walking, nothing rewinds or replaces that tree: no `git checkout
<commit>` or `git switch` that detaches it, no `git checkout <commit> -- .` or
`git restore --source <commit> .` that writes the base over it, and no
`git reset --hard` or `git stash` that makes it look clean for a comparison.
The reviewer stands in this checkout and the publish gate pushes the branch it
holds — a tree you rewound is a tree the review no longer reads. When a check
needs the base, that base is a second tree, not this one moved (§2).

**A second task on the same repository reuses all of it.** The clone is the same
one (step 1 finds it), `add_project` answers `alreadyRegistered`, and the new
thread's drain cuts its **own** worktree and branch. Two tasks on one repository
are two worktrees under `<repo>/`, never two clones and never one shared
checkout. Ask for the project again; do not clone a second copy because the
first is busy.

**A small follow-up is the same thread, not a new one.** When PR review asks for
a tweak, a test is flaky, or a check needs one more pass, `send_message` it to
the thread that did the work. That thread's run already stands in the worktree
and on the branch, so the fix lands on the change under review; a new thread
starts from a fresh checkout of the clone's branch and cannot see it. This is
also why a thread must not `cd` into anything: its commands already start in its
own worktree.

**A fresh thread that must continue an existing branch names `worktree`.** When
the original thread is gone and the work has to carry on — a second round of
review that is genuinely a new task, a task reopened after the first one settled
— pass `worktree` the `cwd` the earlier chat reported (`get_chat`, or the
`worktree` in its `git worktree list`). The engine verifies the path against the
repository's own worktrees and refuses anything that is not one, including the
clone itself: the clone is a source, never a desk.

**After a run closes, the checkout stays.** Nothing removes a worktree when a
task reaches `done` or a run finishes (ADR 0060, issue #317): the tree, its `zeron/<name>`
branch and the clone are the record of the work. A person — or you, on their
word — removes one with the app's worktree action (the `DeleteWorktree` RPC,
which removes the tree and deletes the branch only when it is `zeron/…`), or
with `git worktree remove <path>` and `git branch -D zeron/<name>` in the clone;
a branch the person checked out there is left alone. Closing a task touches
nothing in the clone.

## 1. Start, and freeze what "done" means

When the request names a repository you have not registered — a URL, or a
folder no project points at — do §0 first: a run started before its thread has
the project has no worktree to work in.

1. `workflow_skill` (`development`) if you have not read this file in this task.
2. `workflow_state` with `action: "start"`, the task's acceptance criteria (one
   item per line, as the person stated them), optionally a `task` name, an
   optional `path` narrowing the route, and an optional `start` naming the start
   node directly. The engine writes the run at the named start node (or the
   path's entry, or `implement`) and **freezes** the criteria and path — and, on
   seeded `development`, **files the issue** the work is done against (see §2,
   *The engine files the issue*). A judged start node opens its decision thread
   as soon as the run exists. If the person already has an issue, put
   its number in the criteria or the start `note` (`#292`,
   `crcrworks/crosspond#292`, or the full URL) and the engine adopts that issue
   instead of opening one.
3. If you started without them, `workflow_criteria` with `action: "set"` once.
   The engine accepts that write **once**: after it, the criteria are read-only,
   and a later `set` is refused on purpose. If the person changes the goal, that
   is a new task and a new run — not a rewrite of this one.
4. Read the frozen criteria before every judgement below. They are the only
   standard of done you have.
5. Ground the work: the intent in your own words, the record you read to find
   it, and the premise in one sentence (the norms above). A criterion you cannot
   restate without guessing is a criterion to ask about before the work, not
   after it.

## 2. `implement` — and hand over `implementation-report`

Do the work in this thread, not in prose: the change, the tests, the
verification. Work against the criteria, not against a plan you made up.

**Verification is the checks the repository asks for, run on your change —
nothing wider.** A failure is yours when the change could have caused it: the
check touches what you edited, or it was green on the commit the branch was cut
from. A failure that is neither — a suite that walks code far from yours, a red
the base already had — is not the work, however loud it is. Confirming one is a
bounded act, done at most once: run the named failure on the base, in the
scratch tree below, and read what it prints. Then name it in the report's
*unrelated / pre-existing failures* and stop. The cap is the point: a broad
suite's reds are not a work order the criteria never wrote, and re-running a
whole suite to convince yourself is the archaeology this paragraph exists to
end. When a failure is genuinely ambiguous about whether it is yours, that is a
question for the person, not another round of digging.

**A baseline is taken in a second tree, never in this one.** The worktree this
thread runs in is the artifact under review — §0's rule forbids detaching it,
writing another commit over it, resetting or stashing it — so the only honest
base is another checkout: `git worktree add --detach <scratch path> <base>`,
run the named check there, then `git worktree remove --force <scratch path>`.
A scratch clone answers the same way where a worktree will not. A baseline you
could only take by moving the tree under review is a baseline you do not take:
record the failure as unconfirmed and say why.

**UI changes carry before/after evidence.** A change **touches UI** when it
changes a screen, component or theme on a desktop, mobile or web surface
(including visible layout, styling, UI copy or interaction state); backend-only,
test-only and docs-only changes do not. When the change touches UI, the
`implementation-report` links before/after screenshots for every changed
screen/surface, at matching viewport and theme where a before/after pair is
shown, as files or links a reviewer can open rather than a prose description.
If no capture is possible in the environment (headless CI, no display), the
report says so explicitly — "no screenshot because …" — instead of silently
omitting it; a non-UI change states "not applicable — no UI surface changed".
Silence is not an exemption. This is lighter than the `visual-parity` path
(§16): it attaches evidence to the ordinary route, is not a parity diff or
tolerance judgment, adds no stage, and is not a reason to choose
`visual-parity` at start.

When every criterion is met and you have run the checks the repository asks for,
record the deliverable with `workflow_artifact`:

- `name: "implementation-report"`;
- `content`: the intent and the record you read to ground it, the premise the
  change rests on, what changed and where (the files, the branch, the commits),
  why this approach and the smallest change that meets the criteria — including
  what you deliberately did not add — what you ran and what it printed, what you
  left undone and why. A UI-touching change also carries the screenshot links,
  or the explicit "not applicable — no UI surface changed" / "could not capture
  because …" line. A choice a principle decided is named in plain words, with
  the choice it changed. End with **unrelated / pre-existing failures**: every
  check that stayed red for reasons your change did not cause, named with the
  base-side run that showed it (or `unconfirmed`, when no clean baseline
  existed). That line is what lets the reviewer stop where you stopped instead
  of re-chasing the base's reds. Link the diff and the test output instead of
  pasting them; a report nobody can check is not a report;
- `summary`: one line.

Recording it is the handover: the engine moves the run to `review` on the
`implement-review` edge and opens the review. This is not a formality — the next
stage reads the artifact, and so does the judge.

**The engine files the issue.** Every path's entry stage declares
`publish-issue`, so the engine files the task as an issue **when the run
starts** — from the frozen criteria, before you do any work — and records its
URL on the run. This holds for both start paths: `workflow_state` `start` and
`start_task` run the start stage's declared steps before the run is written, so
a task started through `start_task` has its issue too. You do not run `gh issue create`,
and you do not file a second issue for the same task: two issues for one run is
exactly what the step exists to stop. Read it back from `workflow_state` → `issue`
(or the first `publications` row, step `publish-issue`). A start the forge
refuses is refused as a whole: the run is not opened, and the refusal names the
step and the reason — fix that (a remote, `gh auth login`) and start again, do
not start the run without it and file the issue by hand. A run with no forge
(no folder, not a repository, a remote that is not GitHub) is not refused: the
row says `skipped` and the run starts, because a task with no repository is a
legitimate task. An issue the start adopted (one your criteria or `note` named)
is adopted the same way, and the row says which reference it came from.

**The engine publishes the pull request for you.** `implement` declares
`publish-pr` too, so the
move this handover triggers pushes the branch, opens (or adopts) the pull
request and records its URL in the run before the stage moves. When the run has
an issue, the body the engine composes starts with `Closes #<n>`, so merging the
pull request closes the task's issue — that link is the engine's, composed from
the ledger row, and not something you add by hand or maintain across fix rounds.
You do not run `gh pr create` and you do not report the URL as if you had: the
ledger row is the fact, and it reads back in `workflow_state` → `publications`.
A transient forge failure on `publish-pr` (a timeout, a brief 5xx, a connection
drop) is retried automatically a few times inside the gate's short budget, so a
momentary outage does not stall the merge. A **forge rate limit** (429 /
secondary rate limit, or `Retry-After` / `x-ratelimit-reset`) is not that short
case: its window runs minutes to tens of minutes, so the gate records the failed
attempt, parks an engine-managed durable `publishRetry` wait on the run (shown
in `workflow_state` → `wait`/`waits` and the chat's waiting label), and wakes
nothing yet. When the window passes the engine itself retries `publish-pr`,
records the publication, and takes the gated move — no `advance` from you or the
person is needed. The wait is bounded: an overall deadline (one hour by default)
and a retry-attempt cap stop it, and a `Retry-After` beyond that deadline fails
immediately rather than parking past it. If the retry budget or deadline is
exhausted, or the refusal is permanent — a detached HEAD, the default branch, an
auth failure — the run stays in `implement`, the wait closes failed, and this
chat is woken with the reason. Fix what it names (a branch, a remote, an `gh
auth login`) and move the run yourself with `advance` to `review` on
`implement-review`; every attempt and retry adopts what is already there rather
than opening a second pull request.
A run that has nowhere to publish to (a task started with no folder, a folder
that is not a repository, a remote that is not GitHub — a local mirror, GitLab,
an SSH alias the engine cannot read) is not refused: the step is skipped, the
ledger row says `skipped` with the reason, and the stage moves — a template
that wants the hard gate writes `on_unavailable: fail` on that step. Do not
push by hand for any of this: the gate does it, and a push of your own leaves
the ledger claiming a URL whose head it does not know.

## 3. `review` — the reviewer's thread is opened for you; do not give the verdict

`review` declares no deliverable of its own and is judged. The engine opens the
reviewer's thread for it and briefs it with the frozen criteria and the
artifacts above — never your transcript — and the verdict moves the run: a
`standard` outcome (or a bare `advance`) to `merge-proposal`, a `trivial`
outcome straight to `merge`, a `loopBack` to `fix`. The reviewer judges the actual diff, not a quantity declared before the
work: a ten-file one-character typo correction can be `trivial`, and a one-file
dangerous change is `standard`. Your part is to read what came back and do the
next stage's work.

**What a review is here: an attempt to break the change, and only proof counts.**
The reviewer's brief restates this, and the two must not drift. Read the report's
intent first and hold the change up against it: the question is not "is this
tidy", it is "does this change do the task, and where does it break". Then go
looking — the case the criteria imply that the report never exercised, the
boundary the change moved, the state it assumed cannot happen, the claim in the
report the tree contradicts. A finding is a finding only when a run proves it:
the command, what it printed, and what the criteria require instead. Rerun the
verification the report says it ran; a sentence saying it passed is not the pass.
Drop what you could not reproduce — a repro you could not run belongs in `reason`
as a question, not as a scored failure — and "no verified findings" is a
legitimate `advance`. An inconclusive check is not a pass. Judge the diff as well
as the behaviour: the smallest change that meets the criteria is the standard, so
a line no criterion needs is a finding, while style, naming and structure that
would need a future change to matter are not this round's.

For a UI-touching diff (the same test: a screen, component or theme changed on
a desktop, mobile or web surface), missing or unexplained screenshots are a
finding: the repro names the changed surface and viewport/theme that cannot be
verified from the diff alone, and the next round attaches the captures or
states why capture was impossible. Non-UI diffs are unaffected — do not ask
for screenshots on backend-only, test-only or docs-only changes.

- The reviewer thread is the reviewer subbot's own chat of this task, following
  that actor's own read-only setting, a child of this one. The thread persists across this task's review rounds, so
  the review that checks your fix is the one that found the problem: the next
  round, and `merge-proposal`, are briefed into that same thread rather than a
  new one. Its memory is the thread's context for this task, not a subbot memory
  carried between tasks. You do not ask for the review and cannot open it twice:
  the engine has already done it.
- If the reviewer's turn settles without recording a verdict, the engine's
  settle watchdog wakes that same thread once for the stage visit with a
  reminder of the stage and the `workflow_verdict` call it still owes (one
  reminder per brief, recorded on the thread row, and only when the settling
  turn carries the current brief's message id — the previous stage's turn
  settling after a re-brief does not nudge the new stage), so a review that
  ended in prose instead of its verdict does not strand the run.
- You cannot give the verdict yourself: this thread is the implementer's, and
  the engine accepts a verdict only from the run's recorded review thread. That
  is identity, not etiquette — do not look for a way around it.
- The reviewer scores the rubric, not just the stage: its verdict carries
  `scores`, one row per acceptance criterion with the `criterion`, a `pass`
  (true/false) or a 0-100 `score`, and a `note`. That is what makes "the
  reviewer scored it" something the ledger shows rather than something the prose
  claims, and it is what a comparison of two rounds (or two candidates) reads.
  Read the rows back with `workflow_state` → `verdicts`; a `loopBack` whose
  scores name three failing criteria is three concrete items for `fix`, not a
  sentence.
- On `standard`/`advance`: the engine has already moved the run to
  `merge-proposal` — and, because `review` declares `post-review`, it posted
  that same verdict to the pull request as a review before the move landed,
  naming the reviewer thread it came from. You do not paste the verdict into
  the pull request yourself; the ledger row and the forge review are one fact.
  Read the reviewer's reason and its scores, and write the proposal §5 asks for.
- On `trivial`: the engine has already moved the run straight to `merge` —
  there is no proposal. Do the merge stage's work below (§6): wait for green
  checks if any, merge with the checkout remote's forge CLI, and record the
  verified receipt with `workflow_merge`.
- On `loopBack`: the engine has already sent the run to `fix`, and the wake it
  gives you carries the reviewer's reason and scored criteria. The finding also
  landed on the pull request as a review, so the person's forge shows why
  another round is happening. Those are the findings for the next round: a
  criterion that scored below full is a finding even when the reason is one
  line.
- On `escalate`: the review could not be made here, or the person has to
  decide. The run does not move and the engine wakes you about it: say what
  needs deciding and ask. Do not guess and do not move the run.

**At most three fix rounds** (`review-fix` traversals). The engine counts them,
`workflow_state` reports the count and whether the limit is reached, and a fourth
`loopBack` on `review` does not start a fourth round and is not counted: the
loop's declared `on_exhaust: merge-proposal` takes the fallback declaration
`review → merge-proposal` instead, so the run leaves the exhausted loop for its
proposal with the history row saying why. The cap this file states is a guard
the ledger keeps, not advice a restart can quietly forget. Two rounds is already
a sign the first implementation was thin: in the `note` of the third, say plainly
what keeps failing and stop guessing. Leave the loop earlier by proposing the
merge (`standard` → `merge-proposal`) or, on a genuinely trivial diff, by the
reviewer's `trivial` outcome into `merge` (`review-merge`), or `escalate` when
the person has to decide. When a path, stage or `when` condition makes a
cap's declared fallback ineligible, the refusal is recorded as an exception and
the engine issues a `workflow_force_advance` approval card for the person (the
same card shape a cap without a fallback gets): approving it records the
person's `advance`, and the loop is left without a fourth traversal.

Every capped edge declares where exhaustion goes, and each path's compound
total is the sum of the capped edges it can reach:

| edge | cap | `on_exhaust` fallback | paths / compound total |
| --- | --- | --- | --- |
| `review-fix` | 3 | `merge-proposal` (via `review`'s `standard` route) | `feature`, `bug-fix`, `perf`, `refactoring`, `swarm-race`, `spec`, `eval`, `visual-parity`; 3 review-loop rounds each |
| `root-cause-reproduce` | 2 | `root-cause-fix` → `fix` | `bug-fix`; 2 re-reproduction rounds + 3 `review-fix` rounds |
| `measure-change` | 3 | `measure-merge` → `merge-proposal` | `perf`; 3 measurement rounds + 3 `review-fix` rounds |
| `cause-interrogate` | 2 | `cause-decide` → `decide` | `why`; 2 evidence rounds + 2 decision rounds |
| `decide-cause` | 2 | `decide-done` → `done` | `why`; part of the same 2 + 2 total |
| `prototype-review-prototype` | 2 | `prototype-review-done` → `done` | `prototype`; 2 experiment rounds total |
| `spec-review-spec` | 2 | `spec-review-implement` → `implement` | `spec`; 2 spec rounds + 3 `review-fix` rounds |
| `eval-review-eval` | 2 | `eval-review-done` → `done` | `eval`; 2 evaluation rounds + 3 `review-fix` rounds |
| `visual-review-fix` | 2 | `visual-review-review` → `review` | `visual-parity`; 2 visual-review fix rounds + 3 `review-fix` rounds = at most 5 entries to `fix` |

### When one review is not enough: fan out the stage

Some stages are honestly several independent pieces of work: two implementations
to compare, or verification by contexts that wrote none of what they read
(fan-out, issue #89). `workflow_fanout` is that machine:

- `action: "start"` with two or more `children` — each a `label` and a
  self-contained `brief` — builds one chat per child, read-only unless the child
  says `readOnly: false`, and sends each its brief plus the frozen criteria and
  the deliverables handed over so far. The children do not see each other; that
  independence is the whole point, so do not hand one child another's answer.
- A child names no model: it runs this chat's configuration, so one fan-out is
  several independent attempts at the same work, not several models.
  `workflow_state` → `fanout` reports each child and what it ran. A `model` on a
  child is refused by name rather than ignored (issue #243). Asking again for
  the same stage and visit returns the children already built.
- `join` is `all` (default), `any`, or `quorum` with a number. `action: "join"`
  waits a bounded time and then collects them: it refuses while a child is still
  running (naming it) and while the rule is unsatisfied (naming the ones that
  failed). You can do your own part of the stage while they run.
- A child reports with `workflow_child_report` — `succeeded`, `failed` or
  `cancelled`, with the work in `content` — and cannot move the run, hand over
  deliverables, judge or fan out. Its report also carries the structured half:
  a `status` (`pass` — nothing outstanding, `issues` — findings the parent has
  to read, `blocked` — it could not finish) and `findings`, one item each. That
  is how a join reads what a child found without re-reading its prose, and how
  several children's findings are compared rather than merged into a sentence.
  A child that cannot report is recorded
  `failed`/`cancelled` on its behalf with `workflow_fanout` `action: "record"`
  and its `child`, `outcome` and `reason` (never `succeeded`): a dead session is
  an outcome, not a silence to wait on.
- `action: "abandon"` with a `reason` gives up on the children on the record
  (the running ones are cancelled with it). Say so in the `advance` note: an
  abandoned fan-out is a decision, never a success.

You may also fan out to implement: children with `readOnly: false` inherit this
chat's sandbox, and the join is still yours to record — the engine moves the
stage when the joined deliverable is in. Use it when the work truly splits; a
stage that needs no splitting just hands over. Two children that write
need two checkouts: make each worktree yourself (`git worktree add <path>`) and
name it as that child's `cwd` — the engine honors the path and records it on the
child, and never makes or removes one. The engine enforces this: a writable
child without a `cwd`, or two writable children naming the same one, is refused
before any child chat is built. Read-only children may share the run's checkout
because they change nothing.

On a judged stage, a verdict recorded while a fan-out is still open is held on
the ledger until the fan-out closes; `join` (or `abandon`) then takes the
verdict's declared route immediately instead of opening another review, so a
judged fan-out cannot dangle.

## 4. `fix` — and hand over `fix-report`

Change exactly what the findings name, and nothing that they do not. Each
finding's repro is also the fix's check: run the command it printed and put the
new output beside the old, for every finding. A finding you will not fix is
refuted by a run — what the repro actually shows — not by an argument. Fix the
cause the repro names, not the place the symptom surfaced: if what triggered it
is a legitimate state, handle it where the code broke; if it should never exist,
find what produced it rather than adding a guard that hides it. When two rounds
have failed on the same premise, write that premise down and test it before the
third fix assumes it again — and do not ask for a fourth round on an untested
premise. The minimal-diff rule still holds: a fix that reworks more than the
finding named is a second change in a fix's clothes.

Re-run what the repository asks for — §2's scope still holds, so a red the
findings did not name is confirmed on the base at most once, in a second tree,
and reported — then record the deliverable with `workflow_artifact`:

- `name: "fix-report"`;
- `content`: for each finding, what you changed and where — or why it is not a
  real finding, with the evidence for that;
- `summary`: one line.

Recording it is the handover: the engine moves the run back to `review` on the
`fix-review` edge and briefs the same reviewer for the new round. `fix`
declares `publish-pr` as well, so that move pushes your commits to the branch
and adopts the pull request the first round opened — the reviewer's second
verdict and the merge proposal certify the code the forge actually holds, so
commit before you hand over. The next judgment reads that report against the
last one: a round that fixes nothing and says so honestly is better than one
that reports progress it did not make.

## 5. `merge-proposal` — hand over `merge-proposal`, then it is judged

Write the proposal the run's last move will stand on: the intent it serves,
what changed, why, what was verified (the commands and their output), what the
review refuted, what remains uncertain or unproven, and the links (a pull
request, a branch, a commit). Record it with `workflow_artifact`:

- `name: "merge-proposal"`;
- `content`: the proposal itself;
- `summary`: one line.

It is a decision document addressed to whoever the template names as the last
word: on `auto` the reviewer reading it, on `confirm` the person. Either way it
carries what proves the change and not what argues for it: for each criterion,
the check that showed it; the diff; and, named plainly, what is verified, what
was refuted and what is still open. For a UI-touching change it also carries
the visual evidence next to the per-criterion checks: before/after screenshot
links for every changed screen/surface (matching viewport/theme where paired),
or the explicit line the report gave — "could not capture because …" when
capture was impossible, and "not applicable — no UI surface changed" when the
change touches no UI. A proposal for a UI change without that evidence is not
ready. "Verified" means a run a reader can point at, not a judgement you formed
after reading — and nothing is presented as agreed before the verdict the
template's mode actually asks for.

**Read `mergeMode` before you write the closing sentence.** `merge-proposal` is
judged: recording the proposal opens its review, in the same reviewer thread, so
it remembers the round it already read. What the reviewer's `advance` then does
depends on the template, not on this procedure's default:

- on `auto`, that `advance` is the approval. The engine moves the run into the
  `merge` stage (`merge-proposal-merge`), wakes this chat with that stage's
  brief, and leaves the merge to the agent: wait for green CI (`workflow_wait`),
  merge with the forge CLI that matches the checkout's remote, and record the
  engine-verified receipt with `workflow_merge`. Recording it hands over
  `merge-receipt` and moves the run to `done`. Do not stop and ask the person
  to approve or merge it — no such wait exists on `auto`;
- on `confirm`, that `advance` certifies the proposal but does not enter
  `merge`. The move into `merge` waits for the person's own verdict, recorded
  from the app (`RecordWorkflowVerdict`, `judge: "person"`). Ask them to decide
  — approve the merge, ask for another round, or stop — and do not move the run
  yourself. Their approval enters `merge`; merging is the agent's stage's work
  then (or, when the person merges the pull request on the forge themselves,
  the engine's forge read settles their verdict and records the receipt);
- on either mode, `loopBack` means the proposal is not ready: the engine sends
  the run back to `fix` for another round through `review`, with `fix-report`
  and its own review. A rejected proposal never enters `merge` and merges
  nothing. An `escalate` is a question for the person and stops the walk there;
  on `auto` it is not how you ask for a merge approval, because there is none
  to ask for.

The engine no longer executes a merge and no template step named `merge-pr`
exists: merge execution moved to the agent's `merge` stage, and a YAML still
declaring `merge-pr` is refused at load with the migration named. Do not treat
an approval as a merge, and do not report a merge until the ledger has the
receipt.

**Integration strategy (`integration`).** Read the template (and the chosen
path's override, if any). `integration: github-pr` is the flow above: the
`publish-pr` and `post-review` steps write to GitHub and the agent merges the
pull request in `merge`. `integration: local-ff` keeps the same stages,
criteria, independent reviewer and caps but opens no pull request: `publish-pr`
and `post-review` are recorded as skipped, the verdict stays in the ledger, and
at `merge` you call `workflow_merge` with `method: "local-ff"` and no `url` —
the engine rebases the work branch onto the default branch and fast-forward
pushes it, then records the receipt. Do not run `git rebase` or `git push` by
hand in either strategy: the engine or the forge CLI named by the stage takes
the step, and the ledger's `publications` row says what landed (or why it was
refused).

### Waiting for CI without polling (`workflow_wait`)

CI takes minutes to tens of minutes and outlives a turn. After `publish-pr`, do
not hold the turn open polling `gh pr checks` and do not end with only a prose
"waiting": declare the wait and end the turn. `workflow_wait` with
`action: "start"`, `kind: "changeRequestCi"`, `expect: "ci-passed"`, the
`branch` the pull request was published from, and `headOid` pinned to that
commit (omit it and the engine pins the checkout's current HEAD, stating the
SHA in the reply), and a short `reason` (for example "waiting for CI on this
head"). The engine subscribes to the change-request watch while the wait is
open, and wakes this run's chat exactly once with an evidence line naming the
head and the CI rollup — when the checks pass, when they fail (a failure wake is
bad news, not a pass), when the pinned head moves (the wait is superseded with
old/new head evidence; re-declare on the new head after a fix push), or when it
times out (with the last observed state). On the wake, read the evidence and
`workflow_state`, then take the next step: on green, merge with the checkout
remote's forge CLI and record the receipt with `workflow_merge` (in the `merge`
stage) or continue the stage the procedure says; on red, loop back to `fix`,
fix the failure, push, and declare a fresh wait on the new head. A
`ci-terminal` wait wakes on any terminal CI state and `ci-failed` waits for a
failure; `NoChecks` and `Unknown` never satisfy `ci-passed`.

`workflow_wait` `action: "status"` reads the open wait(s) and the watcher's last
observation without a fresh forge call; `action: "cancel"` with a `reason`
records why the wait was disarmed. Several waits may be open at once on
different subjects (a small cap; a second on the same kind + subject is refused
by name), and a stage move supersedes any wait left open from the stage it left,
so a wait never fires into a later stage. `kind: "event"` matches a posted event
(`source` + `filters`) and wakes with its fields as evidence; `kind: "at"` fires
at a pinned instant; `kind: "manual"` waits until cancelled. Do not use this for
a judged-stage review — the engine opens and briefs that review itself.

## 6. `merge` and `done` — the agent merges; the engine records the receipt

The approval gate (on `auto` the reviewer's `advance` or `trivial` outcome; on
`confirm` the person's own verdict) moves the run into the **`merge`** stage. The
engine no longer calls a forge to merge. The agent does the merge with the CLI
that matches the checkout's remote, and the engine verifies and records the
receipt before the run may reach `done`.

### The `merge` stage

`merge` is unjudged and produces `merge-receipt`. Its brief wakes this chat when
the approval lands. Do the work in this order:

1. **Check what the remote is.** `git remote -v` decides the CLI — the remote,
   not habit: `gh` for GitHub (`gh pr merge`), `glab` for GitLab
   (`glab mr merge`), `tea` for Forgejo, or plain `git` where that is the
   forge's way. Any host is fine; the engine's URL check is forge-agnostic.
2. **Wait for green checks before merging.** If the change has CI checks, do
   not hold the turn open polling and do not merge on red CI: declare
   `workflow_wait` (`action: "start"`, `kind: "changeRequestCi"`,
   `expect: "ci-passed"`, the branch and the commit `headOid`, and a `reason`)
   and end your turn. The engine wakes you once with the head and CI rollup —
   when checks pass, fail, the pinned head moves, or the wait times out. On
   green, continue. On red, take the failure through a `fix` round, push, and
   declare a fresh wait on the new head. If the checks are already green (or
   there are none), merge now.
3. **Merge; already merged is success.** Run the forge CLI's merge for the
   change request the run's branch belongs to. If the person already merged it
   by hand, do not merge twice — record the receipt for the merged URL. A merge
   the CLI refuses (a conflict, a required review, a closed request) is not a
   finished stage: leave the run in `merge`, fix what the refusal names through
   `fix`, and try again.
4. **Record the verified receipt with `workflow_merge`.** Pass:
   - `url`: the merged change request URL — `https`, naming the same repository
     as the checkout's remote (any host; `/pull/N` and `/-/merge_requests/N`
     alike);
   - `head_oid`: optional, the commit you merged (when given it must match the
     checkout HEAD);
   - `method`: optional, a short line naming the CLI/method used.

   The engine refuses the receipt by name and writes nothing unless the run is
   in `merge`, the verdict that entered it is the approval its `mergeMode`
   requires (`auto`: the reviewer's; `confirm`: the person's), no receipt
   exists for this visit, the URL names the checkout's repository, a pinned
   head matches the checkout, and the URL does not contradict a covering
   `publish-pr` row. When all hold it writes the `merge` publication row and
   the `merge-receipt` deliverable and moves the run to `done`; do not call
   `advance` for this stage. A run whose `publish-pr` was skipped (a GitLab or
   Forgejo remote) merges the same way: the receipt is keyed to the approval
   and the checkout's remote, not to a GitHub publication row.

### `done`

The `development` workflow is `mergeMode: auto`, and the engine keeps that
sentence: the reviewer's `advance` on `merge-proposal` — or its `trivial`
outcome on `review` — enters `merge` without anyone else's word, and the agent's
recorded receipt moves the run to `done`. The proposal is what the person reads
to see what was done, not a question you have to ask them again — so say what
was proposed and where, and do not invent a wait the run is not in. When the
receipt lands, the engine wakes this chat with the completion notice and the
`merge` row (the merged URL); report that, rather than discovering the finish on
a later read.

A template that declares `mergeMode: confirm` keeps the person's word: the run
does not enter `merge` until a verdict the person recorded is on it for its last
gate (`merge-proposal`, or `review` on its `trivial` outcome), because the
reviewer's verdict certifies the gate without saying the merge may proceed.
There, ask the person to decide — approve the merge, ask for another round, or
stop — and the verdict is recorded from the app (`RecordWorkflowVerdict`, which
records it as `judge: "person"`); your own note, or a second reviewer verdict,
is not that word, and waiting for it is not a step you can skip. When it lands
the engine moves the run into `merge` for the agent to merge and record the
receipt. Always read the mode from `workflow_skill` rather than assuming this
one, and never claim the run is done in either mode without the approval and
the verified receipt being on the run.

**Merging the pull request is that word already given** (ADR 0065), on a
`confirm` run. When the person tells you to merge, or merges it themselves, the
merge *is* their decision: the engine reads the pull request this run published,
records their verdict on it, and takes the merge stage's receipt from the forge
read when the pull request is already merged — you do not ask them a second time
whether the task may be closed. A run already in `merge` whose pull request the
person merged by hand settles the same way: the forge read is the receipt, no
double merge and no error. Read the run back with `workflow_state` and say what
the ledger says. What is merged is what they approved: never take their "merge
it" for the proposal they have not read, and never carry a `loopBack` decision's
run into `merge` — that answer is theirs too.

**Merge only in the `merge` stage.** A merge run before the approval verdict
is a write to the forge outside the ledger. The engine cannot stop a shell from
running `gh pr merge` early, but the ledger invariant holds: no receipt is
recorded and no run reaches `done` without the approval verdict the template's
`mergeMode` requires. Record the merge with `workflow_merge` so the receipt and
the approval are one fact on the run.

`done` is terminal: the engine refuses any further advance, and the run stays as
the record of how the task went — every artifact it handed over, every verdict
it was given, the verified merge receipt, and the word that ended it.

## The route sections

Each path's stages are described below, in the vocabulary every path shares. A
`feature` run reads §2, §3, §4, §5 and §6. A genuinely trivial change still
reads §2–§4 and §6, ending on the reviewer's `trivial` outcome out of `review`
instead of a proposal; §12 states the differences.
A `bug-fix` run starts in §7 and then joins §3 (`review`), §4 (`fix`), §5 and
§6 — its `reproduce` hands over a reproduction, and its `root-cause` is judged
with the outcomes above. `perf`, `why`, `refactoring` and `swarm-race` have the
sections §8–§11 in the same shape: they start where their path starts, their
judged stages route as their `outcomes` say, and the run ends in `done` either
through `merge-proposal` (a change is proposed and merged) or directly from the
concluding stage (there is no change to merge, and the artifact is the answer).
`prototype`, `spec`, `eval` and `visual-parity` are §13–§16, with the same shape:
they start where their path starts and join §2–§6 once implementation begins.

A run that ends on a conclusion — `root-cause`'s or `cause`'s `no-change`,
`measure`'s `budget-met`, `decide`'s `conclusion`, `eval-review`'s `conclude`, or
`prototype-review`'s `advance` (which has no pull request to publish) — reaches `done` with its
artifact as the conclusion document. The engine runs **no publish step** on that
move, whatever the stage's contract lists: a conclusion is not a change being
proposed, so there is nothing to open a pull request for. Do not run
`gh pr create` for one, and do not describe the run as having merged anything:
the report is the result the person asked for.

## 7. `bug-fix`: `reproduce` → `root-cause` → `fix`

- **`reproduce`** hands over `repro-report`: a failing check that is the bug,
  run, with the command and what it printed, and the smallest reproduction you
  found. A bug you cannot reproduce is not one to fix: make the report and stop
  for the person rather than guessing at a cause. The issue was filed at start, when this path's `reproduce` entry ran.
- **`root-cause`** is judged, and it is where the path branches. Hand over
  `root-cause-report` (the cause, the mechanism, the experiment that excluded the
  alternatives, the blast radius) and the reviewer passes one of the declared
  outcomes: `defect` sends the run to `fix`, `no-change` ends it in `done` with
  the report as the conclusion, and `escalate` waits for the person. `loopBack`
  sends it back to `reproduce` for a better reproduction (twice at most; a third
  takes `on_exhaust: root-cause-fix` to `fix`).
- **`fix`** and the rest are §4, §3, §5 and §6: the fix is reviewed on the
  `review-fix`/`fix-review` loop with the same three-round cap.

A `bug-fix` run does not `characterize` or `measure`: the reproduction is its
baseline and its failing check is its proof.

## 8. `perf`: `baseline` → `change` → `measure`

- **`baseline`** hands over `baseline-report`: the number as it stands, measured
  the way the budget will be (the command, the environment, the run), because a
  baseline taken differently from the measurement is two numbers. The issue was filed at start.
- **`change`** hands over `change-report`: the smallest change that could move
  the number, with the reasoning about why it addresses the cost.
- **`measure`** is judged and branches. Hand over `measurement-report` — the same
  measurement, on the change, beside the baseline — and the reviewer passes
  `improved` (→ `merge-proposal`, and the pull request is opened by this stage's
  `publish-pr`), `budget-met` (→ `done`: the number was already inside the
  budget, so the measurement is the result and the change is not proposed),
  `needs-more-work` (→ `change`, up to three rounds; exhausted it takes
  `on_exhaust: measure-merge` to `merge-proposal`) or `escalate`. A `perf` run
  that ends on `budget-met` has no pull request and merges nothing: the engine
  runs no publish step on a conclusion, because there is no change to propose.
  The path includes `review` and `fix` because the proposal's own rounds use them:
  a `merge-proposal` the reviewer sends back goes to `fix`, then `review`, then
  the proposal again — the same loop every other path walks, entered only after
  the measurement says the change is worth proposing.

## 9. `why`: `observe` → `interrogate` → `cause` → `decide`

The investigation, where the deliverable is the explanation and "do not change
this" is a legitimate conclusion (issue #248).

- **`observe`** hands over `evidence-report`: what was run, what it printed,
  timestamps, values, and the conditions that did and did not reproduce. No
  hypothesis yet — a guess placed first bends every later observation.
- **`interrogate`** hands over `why-chain`: each link a question, an answer, the
  evidence for it, and the next question; ended by the experiment that tells the
  candidate causes apart.
- **`cause`** is judged, with the outcomes `confirmed` (→ `decide`), `no-change`
  (→ `done`: the investigation's conclusion is that nothing needs changing) and
  `escalate`. It is `bug-fix`'s `root-cause` in everything but its name and its
  routes: that one sends a defect to `fix`, and this one hands a confirmed cause
  to the decision. `loopBack` sends it back to `interrogate` for more evidence
  (twice at most; exhausted it takes `on_exhaust: cause-decide` to `decide`).
- **`decide`** is judged: hand over `decision-report` — change or accept, the
  smallest fix if changing, the risk and how it is watched if accepting, and the
  evidence the decision rests on — and the reviewer passes `conclusion`
  (→ `done`: the decision is the result), `needs-more-evidence` (→ `cause`,
  twice at most; exhausted it takes `on_exhaust: decide-done` to `done`) or
  `escalate`.

A `why` run opens no pull request: the issue was filed at start, and the
subgraph has no edge to `implement` or any publishing stage, so never
`gh pr create` for an investigation.

## 10. `refactoring`: `characterize` → `restructure` → `review`

- **`characterize`** hands over `characterization-report`: the checks that pin
  the behaviour you are about to move, run before the move. The issue was filed at start. A run whose code already has coverage does
  not skip this stage by omitting the work: the path either has it or the task is
  a `feature`. If the coverage exists and is named, the report says which checks
  it is.
- **`restructure`** hands over `refactor-report`: the shape change, the checks
  that prove behaviour did not change, and what deliberately did not move.
  `publish-pr` opens the pull request here.
- **`review`**, **`fix`**, **`merge-proposal`**, **`merge`** and **`done`** are §3–§6.

## 11. `swarm-race`: `attempt` → `synthesize` → `review`

- **`attempt`** fans out: several independent attempts at the same work, each a
  child that cannot see the others (`workflow_fanout`, `join: all`), and hands
  over `attempt-report` joining what each produced. The issue was filed at start.
- **`synthesize`** hands over `synthesis-report`: which attempt was kept and why,
  what was taken from the others, and what was rejected. `publish-pr` opens the
  pull request here.
- **`review`**, **`fix`**, **`merge-proposal`**, **`merge`** and **`done`** are §3–§6. The
  reviewer judges the synthesis, not each attempt: comparing attempts is this
  stage's work, and a reviewer asked to rank them again is doing it twice.

## 12. trivial changes: judged on `review`, not chosen at start

The lightweight route is no longer a start-time path (issue #810): every change
goes `implement → review` first, and the reviewer sees the actual diff.

- **`implement`** and **`fix`** are §2 and §4: the issue is filed at start,
  `publish-pr` pushes the branch when `implement` is left,
  and a fix round hands over `fix-report` and pushes its commits to the same
  pull request.
- **`review`** is §3 and its `outcomes` route on the real diff: `trivial` goes
  straight to `merge` on `review-merge` and takes `post-review`, so on the
  `auto` template the agent merges with no merge proposal and records the
  receipt; `standard` (or a bare `advance`) goes to `merge-proposal` on
  `review-merge`; `loopBack` goes to `fix` on the capped `review-fix` loop (at
  most three rounds). A `confirm` template still waits for the person's word
  before `merge`.
- A trivial decision is the reviewer's on the diff that exists, not a quantity
  (file count, line count) declared before work began: a wide typo fix can be
  `trivial` and a one-file dangerous edit is `standard`.

## 13. `prototype`: `prototype` → `prototype-review` → `done`

The time-boxed experiment route (issue #783): its artifact is what was learned,
and it concludes without shipping a change or opening a pull request.

- **`prototype`** is this path's start node; the issue was filed at start. Hand over
  `prototype-report`: the hypothesis, the experiment and its time box, the
  commands or setup, what was observed, and the feasibility finding. Do not add
  a `publish-pr` — this path has none and nothing is shipped.
- **`prototype-review`** is judged, with no deliverable of its own. The reviewer
  passes `advance` to conclude the run in `done`, or `loopBack` to run another
  experiment on `prototype` (at most two `prototype-review-prototype` rounds;
  exhausted it takes `on_exhaust: prototype-review-done` to `done`).
  Its `advance` publishes nothing and merges nothing: there is no change to
  propose, so the report is the result.
- **`done`** is terminal (§6). The path has no `merge-proposal`, and no pull
  request was published or merged.

## 14. `spec`: `spec` → `spec-review` → `implement`

The design-before-code route (issue #783): a design or specification is written
and judged before any implementation starts.

- **`spec`** is this path's start node; the issue was filed at start. Hand over `spec-report`: the
  problem and intent, the constraints and invariants, the proposed interfaces and
  behaviour, the alternatives considered, and the checks that will prove the
  implementation. No implementation is expected yet.
- **`spec-review`** is judged, with no deliverable of its own. Its `advance`
  approves the plan and moves the run to `implement`; its `loopBack` sends the
  spec back to `spec` for revision (at most two `spec-review-spec` rounds;
  exhausted it takes `on_exhaust: spec-review-implement` to `implement`).
- **`implement`**, **`review`**, **`fix`**, **`merge-proposal`**, **`merge`** and
  **`done`** are §2–§6: the approved spec is implemented, `publish-pr` opens the pull
  request when `implement` is left (the issue was already filed at start),
  and the route inherits the template's `mergeMode: auto`.

## 15. `eval`: `eval` → `eval-review` → `implement`

The evaluation-before-implementation route (issue #783): measurements and
decision criteria are recorded before a judgment says whether to build.

- **`eval`** is this path's start node; the issue was filed at start. Hand over `eval-report`: the
  evaluation or benchmark setup, the measurements (the command, environment and
  numbers), and the decision criteria stated before reading the result, plus the
  smallest reproduction of the measurement.
- **`eval-review`** is judged, with no deliverable of its own, and routes one of
  its declared outcomes: `implement` (→ `implement`), `conclude` (→ `done`: the
  evaluation is the result, and no pull request is published), `needs-more-evidence`
  (→ `eval`, at most two `eval-review-eval` rounds; exhausted it takes
  `on_exhaust: eval-review-done` to `done`) or `escalate`.
- **`implement`**, **`review`**, **`fix`**, **`merge-proposal`**, **`merge`** and
  **`done`** are §2–§6 when the review chose `implement`. A `conclude` move runs no publish
  step and opens no pull request, as every conclusion does.

## 16. `visual-parity`: `implement` → `parity` → `visual-review` → `review`

The visual-reference route (issue #783): implementation is checked against a
visual reference with recorded parity evidence and a judged visual/design review
before the ordinary review and merge gates.

- **`implement`** is §2: the issue was filed at start, and
  `publish-pr` opens the pull request when `implement` is left. On this path the
  `implement-parity` transition sends the work to `parity` instead of directly to
  `review`.
- **`parity`** hands over `parity-report`: the visual reference, captures at the
  matching viewports and themes, the diff or measurements against the reference,
  the tolerance used, and every remaining difference. Its `publish-pr` pushes the
  evidence and any accompanying commits to the same pull request.
- **`visual-review`** is the judged visual/design review, with no deliverable of
  its own. Its `advance` moves to `review`, and its `loopBack` sends findings to
  `fix` (at most two `visual-review-fix` rounds; exhausted it takes
  `on_exhaust: visual-review-review` to `review`). It declares `post-review`, so
  its verdict is posted to the pull request as a review.
- **`review`**, **`fix`**, **`merge-proposal`**, **`merge`** and **`done`** are
  §3–§6, with
  one path-qualified exit: on `visual-parity`, leaving `fix` takes `fix-parity`
  back to `parity`, so every fix round refreshes the parity evidence and visual
  review before returning to the ordinary review.
- This path declares `mergeMode: confirm`: the reviewer's `advance` on
  `merge-proposal` certifies the proposal and posts its review, but the run
  enters `merge` only on the person's own verdict, and the agent then merges and
  records the verified receipt (§6). Do not merge before that verdict.

## Rules the engine enforces (so you do not have to)

- The stage is one the workflow declares; a run in `done` does not move again.
- The run's path is the route frozen at start: a path the workflow does not
  declare is refused at the start, and a stage the path excludes is not offered
  by `nextStages` or taken by a declared transition. The working AI may still
  move to any declared stage dynamically once the stage's deliverables are in
  (issue #1206). A template's declared paths are validated as walks too: every
  path must include the terminal stage, reach every stage it names from its
  entry, and let every named stage reach the terminal using only transitions
  eligible on that path. A run that named no path walks every stage, as before
  #419.
- The starter names the start node (or path) directly: an unknown name is refused
  by name before anything is written, and a run that starts in a judged stage
  opens its decision thread at start.
- A judged stage's verdict names one of the outcomes it declares when it declares
  any, and an undeclared name is refused with nothing moved or counted.
- A hand `advance` names the stage it moves to; when a declared transition for
  the word exists, its edge is taken and counted even when the caller omits
  `edge`, so a manual move cannot bypass a cap or its `on_exhaust` fallback. A
  destination no declared transition routes to is a dynamic move and is accepted
  once the stage's deliverables are in (issue #1206). A named conclusion reached
  by hand still runs no `publish-pr` step. On a judged `role: reviewer` gate the
  parent deposits the intended destination first; the reviewer sees only the
  criteria and deliverables, OK takes the deposit, and NG returns the work to the
  parent with the notes.
- The template declares each transition (`deliverables`, `advance`, `loopBack`),
  and the engine takes the declared step itself. A step the ledger refuses — a
  fix loop past its cap, a `confirm` merge without the person's verdict — is
  recorded on the run as an exception (`workflow_state` → `attention`) and the
  engine wakes this chat about it once. That wake is the sign the step is yours;
  nothing else needs a move from you.
- A durable wait (`workflow_wait`) is engine-watched: open waits show in
  `workflow_state` → `wait`/`waits` and as the chat's waiting label, the pinned
  head is enforced, a timeout is a first-class outcome rather than a hang, and a
  stage move or `cancel` disarms it. End your turn after declaring one instead
  of polling the forge in-turn. A rate-limited `publish-pr` declares an
  engine-managed `publishRetry` wait of the same shape: it is re-armed from the
  ledger across a restart, retries automatically inside its deadline, and on
  expiry or a permanent refusal leaves the run in its stage with the failed
  publication row so a manual `advance` remains the fallback.
- A stage does not move while a deliverable it declares is missing; the refusal
  names the artifact. A name the stage does not declare is refused by name, so a
  deliverable cannot be invented halfway through.
- One deliverable per stage and visit: it is what crossed the boundary, not a
  scratchpad, and a second round hands over its own report rather than
  rewriting the first. The content is written under the run, and a reader gets
  the artifact, not a summary of it.
- A stage does not move on an unjoined fan-out: the refusal names the children
  the join is still waiting on, and `workflow_state` → `fanout` shows the same
  debt before you try. One fan-out per stage visit, and asking again returns the
  same children rather than building them twice. A verdict recorded while the
  fan-out is open is held for the join (or abandonment), which then takes that
  verdict's route; writable children must each name a distinct `cwd`.
- A fan-out child is a different context by construction: no bot, read-only
  unless asked otherwise, and offered the run's read tools and
  `workflow_child_report` alone. Only the child reports its own success; the
  parent records a child that cannot report as failed or cancelled on it with
  `workflow_fanout` `action: "record"`.
- A judged stage does not move without an unconsumed verdict from the run's
  recorded review thread — any other chat, the work chat above all, is refused
  by name; the verdict is spent by the move it allowed, and an
  `escalate` verdict stops the walk instead of allowing it. An `escalate` is a
  question to the person: their own verdict answers it, supersedes it, and is
  what the next move is made on.
- The move into `merge` (and, on a template with no `merge` stage, into the
  terminal stage) is the reviewer's approval on an `auto` template (the default,
  and the `development` you have at home): its `advance` on the last judged
  stage moves the run into the merge stage. When the template is
  `mergeMode: confirm` the move is the person's word instead: the refusal names
  the stage it wants a person verdict for, and only the person's `advance` moves
  the run — their `loopBack` asks for another round, and their `escalate` keeps
  the run where it is. Merging the pull request the run published is that word:
  the engine reads it off the forge, records their verdict and takes the move,
  so nothing asks them to say it twice (ADR 0065). The `merge` stage moves to
  `done` only on its verified `merge-receipt`, recorded by `workflow_merge`
  once the approval, repository URL, head and publication checks hold.
- A verdict may carry `scores` — one row per acceptance criterion, each with the
  `criterion`, a `pass` or a 0-100 `score`, and a `note` — and a child report may
  carry a `status` (`pass`/`issues`/`blocked`) and `findings`. They are the
  structured record of what was judged, and neither is a condition of a move: a
  verdict given as one line still moves a stage. A malformed score row (no
  `criterion`, neither `pass` nor `score`, a score above 100) is refused by name
  rather than read as agreement.
- Loop counts only go up, and they survive a restart: a fix round is never
  silently reset. A capped edge (`review-fix`, at most three) cannot be crossed
  past its cap: the crossing takes the edge's declared `on_exhaust` fallback
  instead (the development template's table is in §3) and is not counted against
  the exhausted edge, so each cap and the compound totals per path in that table
  are the most a run records however long it takes. When no fallback is
  eligible the exception is the person's and a `workflow_force_advance` card is
  issued.
- Frozen criteria are read-only; the refusal is the reminder that the goal was
  agreed before the work started, not after it.
- A stage that declares `publishes` runs those forge steps when it is left, in
the order the template lists them, and a step the forge refuses refuses the
move (`publish-pr`: the branch is pushed and the pull request opened, or adopted
when one is already there — `implement`, `fix` and the routes' publishing stages
declare it, so a fix round's commits reach the pull request, with
`Closes #<issue>` in the body when the run has an issue; `post-review`: the
stage's unspent verdict is posted to that pull request as a `COMMENT` review).
Merge execution is not an engine step anymore (issue #844): the agent merges in
the `merge` stage and records the receipt with `workflow_merge`; a YAML still
declaring `merge-pr` is refused at load with the migration named. The exception
is the **entry** stage — the stage the run starts in: what it declares runs
when the run **starts**, not when it is left — that is where `publish-issue` files (or adopts) the task's issue,
and a step the forge refuses there refuses the start, so no run is written
without the issue it was meant to have. Each result is a `publications` row —
step, stage, visit, whether it landed, the URL, the pinned head when there is
one, the issue's number when it is one, the chat whose move ran it, and the
verdict it carried. A step already published for this stage visit is not run
again: a retried move reuses the URL. A **conclusion** — a named outcome routed
into the terminal stage — runs no step at all: the run ends on the artifact it
handed over, and a change nobody made is not proposed to the forge.
- A step can say what to do when there is nowhere to publish to
(`on_unavailable: skip|fail`, and `skip` is the default): `skip` records
`skipped: true` in the ledger and the stage moves, `fail` refuses the move
like any other failed step.
- One run per task, and one run per chat. Another chat asking about it is
  refused; the app can read every task's stage.
- A thread gets a task's workflow, not the bot's authority: `create_thread` and
  `message_bot` belong to the bot's own conversation.
- A judging chat writes nothing but the verdict, and reads only the run it was
  built for.
