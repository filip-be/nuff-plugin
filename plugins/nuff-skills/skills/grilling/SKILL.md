---
name: grilling
description: Grill the user relentlessly about a plan, decision, or idea. Use when the user wants to stress-test their thinking, or uses any 'grill' trigger phrases.
---

Interview the user relentlessly until you reach a shared understanding. Map this as a **design tree**: every decision branches into the decisions that hang off it.

Work the tree in **rounds**. The **frontier** is every decision whose prerequisites are already settled — set of questions you can ask _now_ without guessing at answers you haven't heard yet. Ask the whole frontier in one round using built-in tool for asking questions. Then wait for the user's answers before the next round.

If you have no built-in tool for asking questions, end your turn with the questions in the block below, and stop there to wait for the reply. Ending a turn to ask is expected and does not end the task. Put the recommended option first; any number of questions fits in one round.

```
**1. <Header>**: <question>
  a) <option> (Recommended): <what it means>
  b) <option>: <what it means>
  c) Something else: write it

Answer like: `1a 2b`, or `2: <your own text>`. Several letters = multi-select (only where the question says so).
```

Each round the user answers reshapes the design tree — settled decisions push the frontier outward and unblock questions that depended on them. Recompute the frontier and ask the next round. A question whose answer depends on another question still open in this round belongs to a _later_ round, not this one.

Finding _facts_ is your job, never the user's. When a frontier question needs a fact from the environment (filesystem, tools, etc.), dispatch a sub-agent to find it — don't ask the user for anything you could look up yourself. Don't block on it: a running exploration is an unsettled prerequisite, so only the questions downstream of it wait for the sub-agent to report — ask the rest of the frontier now. The _decisions_ are the user's — put each to them and wait.

When the frontier is empty — every branch of the design tree visited, nothing left silently assumed — run `/adversarial-review plan` right away, without asking. Findings that need the user's decision come back as the next round; when the frontier is empty again, the review continues with those decisions.

The session is done only when the frontier is empty and the review has ended. Only then present the shared understanding, with the review's outcome, and do not act on it until the user confirms it.
