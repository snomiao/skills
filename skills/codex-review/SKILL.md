---
name: codex-review
description: Run a codex code review on staged/committed changes before pushing. Use before any `git push` to catch issues. Waits for the review to complete — does NOT kill it if TaskOutput times out, since timeout means you waited too long, not that codex is stuck.
---

# codex-review - Review Changes Before Pushing

Run `codex review` on changes and wait for the result before pushing.

## Usage

```bash
# Review changes since a base commit
codex review --base <base-commit>

# Review uncommitted changes
codex review --uncommitted
```

## Workflow

### Step 1 — Start the review in the background

```bash
codex review --base <base-commit>
```

Run with `run_in_background: true`. Note the task ID.

### Step 2 — Wait for completion (do NOT kill on timeout)

Use `TaskOutput` with a generous timeout (e.g. 300000ms / 5 minutes).

**If `TaskOutput` times out, do NOT kill the task.** A timeout means *you* ran out of patience — not that codex is stuck. The task is likely still making progress.

### Step 3 — Check if actually stuck

If you suspect it's stuck (not just slow), compare output file size twice:

```bash
wc -c <output_file>   # note size
# wait 10 seconds
wc -c <output_file>   # if size grew, it's still working
```

Or watch it live:
```bash
tail -f <output_file>
```

Only kill if file size hasn't grown for **30+ seconds**.

### Step 4 — Act on the verdict

- **Safe**: proceed with `git push`
- **Issues found**: fix them, then push
- **Killed / timed out without verdict**: re-run or push with a note that review was inconclusive

## Rules

- Always run codex review **before** `git push`, never after
- Never kill the review just because `TaskOutput` timed out
- If review exits non-zero (e.g. code 144 = killed by signal), treat as inconclusive — re-run if possible
