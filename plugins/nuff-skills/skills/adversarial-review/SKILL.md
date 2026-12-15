---
name: adversarial-review
description: Independent review of a plan or of finished code. Use `plan` mode as soon as a plan's open questions are settled, before presenting it for approval. Use `code` mode every time an implementation is finished, before reporting it as done or creating a PR.
---

# Adversarial review

Have the work checked by an independent Reviewer — from a different model provider when available — before the human sees it. The goal is to catch real gaps, not to polish: the result has to be good enough for the human to review with less effort — not perfect.

Mode comes from the arguments (`plan` or `code`). If none is given, infer it: a plan whose open questions are settled, not yet presented → `plan`; committed implementation about to be presented → `code`.

**Run it unprompted** at both trigger points; the user sees the plan or summary only after the review ends, with its outcome.

## Terms

- **Reviewer** — the independent, read-only model. It never changes the work.
- **Review brief** — the one document handed to the Reviewer.
- **Finding** — a gap, miss or risk that would change the outcome. Style, naming and taste never qualify.
- **Divergence** — a decision taken during implementation that departs from the plan.
- **Review round** — one Reviewer pass plus your response to its Findings. There is no round limit.

## 1. Pick the Reviewer model

| Your own model | Reviewer model |
| -------------- | -------------- |
| GPT (OpenAI) | `claude-opus-5.5` |
| Anything else (Claude, Gemini, …) | `gpt-6.2-sol` |

Reasoning effort is always `high`.

## 2. Pick the engine

The engine is what runs the Reviewer:

- **Copilot subagent** — when your host is GitHub Copilot (Copilot CLI, the GitHub Copilot app, or Copilot in VS Code). Run the Reviewer as one of your own subagents on the Reviewer model; see [Run the Reviewer as a subagent](#run-the-reviewer-as-a-subagent). Copilot CLI is not called as a shell command, so there is nothing to check here.
- **Copilot CLI** — on any other host (Claude Code, FreeHand, …). Run `copilot --version` to check it.

If the check fails, or any Reviewer run below fails (non-zero exit, auth error, unknown or refused model, empty output, or the host's permission system blocks it), **stop and ask the user** using the built-in tool for asking questions. Show the error and offer three choices:

- **Fix and retry** — the user fixes the problem, you retry.
- **Host subagent** — run the Reviewer as a subagent of your own host, on a model the host can run (see [Run the Reviewer as a subagent](#run-the-reviewer-as-a-subagent)).
- **Skip** — skip the adversarial review.

If you have no built-in tool for asking questions, end your turn with the error and the choices as one numbered question: a bold short header, lettered options with a short description each, the recommended option first marked "(Recommended)", a last option "Something else: write it", and a closing line `Answer like: 1a, or 1: <your own text>`. Then wait for the reply. Ending a turn to ask is expected and does not end the task.

Never switch engines and never skip without the user's choice. Once the user picks the host subagent, use it for every later review in this session without checking or asking again.

## 3. Write the Review brief

Create a file in the system temp directory — **never inside the repository**. It contains, in order:

1. The full content of the Reviewer instructions for the mode: [plan-reviewer.md](./references/plan-reviewer.md) or [code-reviewer.md](./references/code-reviewer.md).
2. **Requirements** — the original request, in the user's own words where possible.
3. Mode-specific content:
   - `plan`: the plan — every decision reached in the session, with the reason when one was given.
   - `code`: the implementation plan, every Divergence with its reason, the default branch name and the review range `<merge-base>..HEAD`.

Before a `code` review, commit all changes. Compute the base with `git merge-base HEAD <default-branch>`.

## 4. Run the Reviewer

The Reviewer ends its answer with `VERDICT: CLEAN` or `VERDICT: FINDINGS` followed by numbered Findings. A run can take several minutes — allow for a long timeout.

### Copilot CLI

Generate one new UUID per review (not per round) and reuse it in every round so the Reviewer keeps its memory. Run from the workspace root and pipe the brief as the prompt:

```bash
copilot --model <model> --reasoning-effort high \
  --experimental --assisted-approval --allow-all-tools \
  --no-ask-user --silent --session-id=<uuid> < <brief-file>
```

PowerShell: `Get-Content <brief-file> -Raw | copilot <same flags>`.

### Run the Reviewer as a subagent

Used for the Copilot subagent engine, and for the host subagent when the user chose it in step 2.

- **Model** — set it on the subagent call:
  - Copilot subagent: the Reviewer model from step 1. Copilot CLI's `task` tool takes the model ID as is; VS Code's `runSubagent` takes the model's display name with its vendor, as the model picker lists it, e.g. `Claude Opus 5.5 (copilot)`. Ask for **high** reasoning effort when the tool takes one. A model the host can't honour may be dropped silently, and the subagent then runs on your own model, so check it (see **Prompt**). If the tool refuses the model, or the subagent's model line is missing or names another model, that is a failed run (step 2).
  - Host subagent: the Reviewer model when your host can run it; otherwise a strong model at **high** effort, e.g. Claude Opus or GPT Sol. Never the top, most expensive tier (e.g. Claude Fable, GPT Astra).
- **Prompt** — tell the subagent to read the Review brief file and follow it, working in the workspace root and staying read-only. For the Copilot subagent, also tell it to start its answer with one line `MODEL: <the model it runs on>`.
- **Later rounds** — send the follow-up to the same subagent when your host can resume it (Claude Code: `SendMessage` to that agent). Otherwise start a fresh subagent per round, on the same model, with the full brief plus every earlier round's Findings and your responses.

## 5. Respond to Findings

`VERDICT: CLEAN` ends the review. Otherwise handle every Finding, then start the next round by writing a follow-up file with your response to each Finding (by number) and running it the same way: the same command with the same `--session-id`, or the subagent as above.

Keep going round by round until `VERDICT: CLEAN`. The only other way out is a deadlock: every remaining Finding is one the Reviewer maintained after your rejection, and neither side has a new argument. Mark those Findings **Open** and finish.

### `plan` mode

Triage each Finding before involving the user:

- **Already settled** in the session → drop it; tell the Reviewer where it was settled.
- **A fact** you can look up (code, files, tools) → find it yourself and pass the answer on.
- **A real decision** → take it back to the user as the next grilling round. When that round leaves no open questions, pass the user's decisions to the Reviewer as the next review round.

Tell the user briefly which Findings you dropped or answered yourself, and why.

### `code` mode

For each Finding either **fix it** (and commit) or **reject it** with a concrete reason. In the follow-up, list fixes with their commits and rejections with their reasons. The Reviewer re-checks and either accepts or maintains each one.

## 6. Finish

After `VERDICT: CLEAN` or a deadlock, report to the user in chat:

- Reviewer engine (Copilot subagent, Copilot CLI or host subagent), model and number of rounds. For the Copilot subagent, give the model from its `MODEL:` line.
- What was fixed or decided because of the review.
- Findings you rejected and the Reviewer accepted.
- **Open** — Findings left in deadlock, with both sides' positions, for the user to decide.

In `plan` mode, this report goes with the plan you present for approval. Do not act on the plan while open Findings remain unless the user says so.
