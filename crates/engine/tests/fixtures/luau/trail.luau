-- Test fixture for issue #653 / ADR 0089 step 1: a small guard-routed graph
-- that exercises deliverables -> verdict -> loop.
return {
  id = "trail",
  title = "Trail",
  entry = "implement",
  terminal = "done",
  mergeMode = "auto",
  stages = { "implement", "review", "fix", "done" },
  paths = {
    { name = "feature", entry = "implement", stages = { "implement", "review", "fix", "done" } },
  },
  guards = {
    always = function(f) return true end,
    onAdvance = function(f)
      return f.verdict ~= nil and f.verdict.verdict == "advance"
    end,
    onLoopBack = function(f)
      return f.verdict ~= nil and f.verdict.verdict == "loopBack"
    end,
  },
  edges = {
    { id = "implement-review", from = "implement", to = "review",
      guard = "always", label = "handover to review" },
    { id = "review-fix", from = "review", to = "fix",
      guard = "onLoopBack", loop = "review-fix", label = "review sent it back" },
    { id = "review-done", from = "review", to = "done",
      guard = "onAdvance", label = "review passed" },
    { id = "fix-review", from = "fix", to = "review",
      guard = "always", label = "fix back to review" },
  },
  loops = {
    { name = "review-fix", limit = 2, onExhaust = { edge = "review-done" } },
  },
  contracts = {
    { stage = "implement", role = "implementer", judged = false,
      produces = { "implementation-report" } },
    { stage = "review", role = "reviewer", judged = true },
    { stage = "fix", role = "implementer", judged = false,
      produces = { "fix-report" } },
    { stage = "done", judged = false },
  },
}
