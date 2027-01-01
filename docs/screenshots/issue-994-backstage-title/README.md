# Backstage header with a long thread title (issue #994)

Offscreen `audit_shots` captures of `ui/chat_fixture.luau` with the synthetic
long-title finished-thread notice (`notice_ran_long`), at the same viewport
(1000x900 logical, 2x scale), dark theme, on the full chat screen.

- `before.png`: `apps/zgx/ui/ds/backstage.luau` without `truncate = true` on the
  header summary text. The title runs to `finished`, the timestamp sits past
  the transcript column, and `Open thread` reaches the window's right edge.
- `after.png`: the fix (`truncate = true` on the header summary text). The title
  ends with an ellipsis, and the timestamp and `Open thread` button stay inside
  the transcript's measure (the button's right edge is the container's edge).

Captured with:

```sh
AUDIT_OUT=/tmp/audit-before AUDIT_SHOTS='chat@1000x900|!go_s2|!notice_ran_long|~long-title' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

(the same command after restoring `truncate = true`, with `AUDIT_OUT` pointing
at the after directory). Both PNGs are 2000x1800 pixels (2x the 1000x900
logical viewport).

SHA256:
- `before.png`: `ad2aeeae2b910e3cc446cec5d68786151139932ad1c3a2605f4060c85c3efe75`
- `after.png`: `c6caeffa45a9549ee82b0a5147abe580ddc34da868b1a51657362945949ae6f7`
