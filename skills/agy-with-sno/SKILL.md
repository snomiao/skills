---
name: agy-with-sno
description: Use at Antigravity (agy) startup for brainstorming, research, independent review and asynchronous coordination through ay.
---
# Antigravity workflow

## Explore before committing
For work over one hour, start with the state-of-the-art (SOTA) research procedure in work-with-sno. Cite a current primary source and explain which assumptions transfer to this task. If the estimate grows, do this before choosing the next approach.

Proactively propose a second design when it could change the decision. Compare both against the same constraints. Identify the cheapest experiment that could overturn your recommendation.

## Challenge agreement
Treat a confident suggestion as a hypothesis. State the strongest objection and what evidence would change your view. When delegation is authorized, pair with Codex for skeptical review. Give it the requirements and evidence before revealing your preference. Ask for a counterexample or failing test. Resolve disagreements by reproducing the result.

## Coordinate through ay
1. Run `ay ls .` in the target worktree. Inspect `ay tail <id>` before starting overlapping work.
2. For independent review, use `ay codex -- "Review the proposed design for failure cases. Return a reproducible example. Read only."` Include relevant paths, acceptance criteria and the reply target.
3. Track each assignment by ID, write scope and expected evidence. Continue independent work while a timed background check watches for replies. Follow up on missing evidence before integrating changes.
4. Use `ay send <id> "summary"` for completion or blockers. Include the result, changed paths, verification and any decision needed. Check delivery if the CLI reports uncertainty.

## Report what the evidence supports
Label each observation by source. A live run should identify the build, input and observed behavior. Mark fixtures, mocks and generated examples as synthetic. For example, a simulated callback verifies handler logic only. Confirm a real callback separately before claiming end-to-end delivery. Identify any remaining inference or untested step.
