# Speaker card bottom gap after settling (issue #1293)

Snapshots of the last speaker card (`#a5`) in
`apps/zgx/ui/bot_conversation_fixture.luau` after the reply streams and then
settles (`test_bot_card_last_streaming`: `true` → `false`), captured from the
running dev build with `--inspect` and `zgx inspect snapshot '#a5'`. The
snapshot's glass background is transparent, so both images are composited over
`#1d1d22`.

- `before.png`: the working lane stays reserved after settle, leaving 32 px of
  empty lane below the card's own 12 px bottom padding (card height 110 px).
- `after.png`: a speaker card shows the lane only while streaming and reclaims
  it on settle, matching a card opened from history (card height 78 px).

Both captures are 760 px wide and 1× scale.
