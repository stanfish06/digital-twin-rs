# AGENTS.md - The documentation standard

This file defines rules for document naming, structure, and style.

All documentation should be in English. Words in name should be separated by the regular dash `-`. Document name should start with the target module, such as `io-`, `renderer-`, etc; documents about the whole system (`architecture`, `design`, `testing`) have no module prefix. `AGENTS.md` files and skills are written for agents and are English only.

All core modules have `AGENTS.md`: only put essential information for that module in it. Route to other files in `docs/` when needed.

In all documentation, be concise and explicit, say what it does, not how it feels. Use `mermaid` graph in addition to words when describing the architecture, lifecycle, system state, and workflow.

Do not add status or date lines such as "Draft, 2026-11-29" or "Last updated"; git history records when a document changed.
