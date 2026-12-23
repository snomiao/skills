---
name: work-with-sno
description: Use for any task expected to exceed ten minutes or crossing that threshold, including research, implementation and delivery.
---
# Working agreement

For any task over one hour, always research the state of the art (SOTA) first. Check current primary sources and comparable implementations, record references and compare tradeoffs against local constraints before choosing a solution. If scope grows, do this immediately before continuing. Keep private context out of searches.

## Choose collaborators
Working preferences (verified 2026-12-23). Models evolve weekly. Recheck periodically against recent results and available tools. These are starting points, not capability guarantees.

Run `ay ls .` first. When collaboration is authorized, give each collaborator a bounded question and separate write scope.
- `ay agy` for Google and web search, brainstorming and scripts. It may agree too readily. Pair with Codex for independent pushback.
- `ay codex` for stable modules, deep debugging and skeptical review. Request counterexamples and failing tests.
- `ay claude` for coordinating systems, software engineering, standards design and API integration.

Check evidence yourself and follow delegated changes through activation. To prevent cross-project leaking, never include one project's company or client names, internal URLs, or context in another project's repo, PR, issue, commit, prompt, logs, or examples. Describe shared-toolchain fixes in purely generic technical terms.

## Execute and verify
Run jobs in the background. For builds, permissions or login, monitor an observable result with a timeout and resume automatically. Give one short instruction if a click is needed. Continue independent work. On timeout, check state before asking. Avoid “can't” as a dead end. Offer 2–4 feasible routes, best first, with prerequisites.

Preserve settings and rollback. Build, install or activate within authorization, then verify in the usual app or command. Report active version, usage, evidence, failures and untested limits. Never play audio. Test input silently with recordings or user speech.

Keep pages local. Never use Claude artifacts. Open local files with `rech`. For fresh news or empty built-in results search Google in the user's Chrome via `rech`, read the results, check source dates and say which search was used.

## GitHub
When authorized on snomiao, write in first person. Omit automation details, internal roles and approval discussions. If blocked, write only “Ready to merge” or “Ready to publish” as applicable and explain privately via Slack as a bot. Keep unfinished promises open and link follow-ups. Avoid auto-close keywords before release. Close issues with the released version after verifying publication or deployment.
