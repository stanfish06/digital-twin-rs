---
name: agentdoc
description: Keeps this repo's agent docs in the agentdoc layout (root and module AGENTS.md, docs/architecture.md, decision records in docs/design.md, docs/testing.md). Use when adding a module, recording or changing a design decision, adding a doc, taking in a new spec or PRD, editing any AGENTS.md or file under docs/, and before committing doc changes.
---

# agentdoc

The CLI owns structure: file names, decision IDs, the decision table, pointer files. You own content. Run it from the repo root; `agentdoc --help` lists every flag.

## By task

- **New module.** Run `agentdoc add module <path> --stack "<stack>"`. Fill the module's `AGENTS.md`: one sentence of purpose, the reading list, Layout, Rules. Write the reading list as sections and record IDs, never whole files:

  ```
  Read `docs/architecture.md` (Storage, Flows) and records D2 to D5 in `docs/design.md`.
  ```

- **New decision.** Run `agentdoc add decision "<title>" --instead-of "<main alternative>"`, then fill Context, Decision, Alternatives and Consequences. To change a decision, edit its record and say what replaced what, then run `agentdoc index`. The table at the top of the design doc is generated; edit records, not the table.
- **New doc.** Run `agentdoc add doc <module>-<topic>`, then add a routing line to the module's `AGENTS.md` naming the sections to read.
- **Incoming spec or PRD.** Run `agentdoc intake <path>`. Fill the conflicts file it creates: what the docs say, what the spec says, the proposed change. Ask the owner to confirm each item. A confirmed item goes into the design and architecture docs and leaves the conflicts file.

## Claim fences

A claim fence is the only text the checker treats as logic. Prose around it is not judged. Put fences in decision records and in the architecture sections they support. Do not put a claim fence in this skill or in a template.

```text
fun install(agent, path) -> method
decision D2
  require install(?a, ?p, copy) => agent_rewrites(?a, ?p)
section "Install targets"
  depends D2
  fact install("cursor", "cli-config.json", copy)
  fact agent_rewrites("cursor", "cli-config.json")
  conclude install("cursor", "cli-config.json", copy)
  at src/install.ts "function installCursor"
```

`require` is an obligation: the head must already follow, and the clause is not itself a rule. `conclude` must follow from the named decisions and the section's `given` lines, not from the section's own `fact` lines. `forbid` names an atom that must not follow. `fun` declares that the last argument is a value, so two values for the same keys conflict. `at path "text"` points a decision or section at code: check fails when the path is gone or the file no longer contains the text. Add one `at` line per place a decision is implemented. `agentdoc map --json` lists which module files no doc pins; pin the ones a reader needs.

## Done when

`agentdoc check` reports 0 errors and `agentdoc check --walk` shows every module route under budget. A route over budget cites a whole file; narrow it to sections. Every `TODO(fill)` marker is replaced with content or its section is deleted.
