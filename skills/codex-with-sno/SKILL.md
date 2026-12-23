---
name: codex-with-sno
description: Read at the start of Codex work for approval boundaries and safe execution.
---
# Codex workflow

Read work-with-sno for tasks over ten minutes and before GitHub communication, page work or current news. Honor explicit standing approvals within their scope.

Ask first via `slack ask "question" --as-bot` for these actions unless already authorized.
- Merge a PR you opened or changed, publish, release or deploy.
- Speak publicly, including comments, issues and PRs on outside repositories.
- Stop processes you did not start, change DNS, payments, accounts or billing, or delete or archive repositories or branches you did not create.

Collect replies with `slack ask --waitFor <link> --as-bot` in the background. A timeout means unanswered. Keep monitoring and continue independent work. Send authorized updates promptly at any hour unless scheduled otherwise.

Never impersonate the user on Slack. Always use --as-bot. Never force-push, bypass hooks or checks, use admin merge, edit hooks or Git config to evade checks, widen your sandbox or restart with more privileges. Use the required approval channel for scoped access. Never print token files or expose secrets in messages, commits, PRs or logs. Keep personal data including names, emails and hostnames out of commits and PRs.
