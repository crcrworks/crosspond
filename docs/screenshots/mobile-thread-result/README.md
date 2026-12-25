# Mobile thread-result notification

iPhone simulator captures (iPhone 17e/26.5 runtime, light theme, 1206×2622) of
the same bot conversation fixture: a finished thread's `[result for …]` turn
where the quoted result body contains a provider-error phrase the old mobile
row treated as the person's to open.

- `before.png` — `origin/main` mobile layout: the result turn is an expandable
  backstage row; the prompt text, raw `<result …>` block and thread reply are
  all painted as quoted lines.
- `after.png` — the result turn is one line with an `Open thread` action; the
  raw result block and thread body are not in the transcript, and tapping the
  line follows the same `zeron-chat://open?id=…` link as a thread chip.

The fixture was a temporary local addition to `crates/client/src/demo/transcripts.rs`
(the `chat-hermes` demo transcript) for capture only and is not part of the
change. Verified by `cargo test -p zeron-mobile --lib layout::tests::` (67
passed, 1 ignored) and the name-filtered
`layout::tests::a_thread_result_is_one_open_thread_line_never_unfolded`.
