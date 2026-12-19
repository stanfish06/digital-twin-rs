# Documentation standard

Rules for document naming, structure and style in this repo.

Write the canonical documentation in English and maintain a Simplified Chinese mirror beside each document as `<name>.zh.md`. Keep heading levels, decision IDs, diagrams, commands and code examples aligned across languages. Name documents in kebab-case. A document about one module starts with the module name, such as bench-g1.md for the `bench` module; documents about the whole system (`architecture`, `design`, `testing`, `plan`) have no prefix. Research notes with their sources live in `docs/research/`, named by the part of the system they inform, such as `renderer-core.md`. `AGENTS.md` files and skills are written for agents and are English only.

Every module has an `AGENTS.md` with only what an agent needs before editing that module: purpose, the decision records and architecture sections to read, layout and rules. Longer material goes in `docs/`, routed by section: "Read docs/architecture.md (Renderer, Assets)" loads two sections, not the whole file.

Decisions live in `docs/design.md`, one record per decision, cited by ID (`D` and a number). To change a decision, edit its record and say what replaced what. `agentdoc add decision` adds a record; `agentdoc index` rebuilds the table from the records.

Formal claim fences live in the canonical English design records and architecture sections. Use decision dependencies for conclusions, requirements for obligations, and `at` pointers to the relevant implementation. Chinese mirrors link to the canonical claims. Agentdoc checks their logical consistency and literal code pointers; executable tests check behavior.

Be concise and explicit: say what it does, not how it feels. Use `mermaid` diagrams alongside words for architecture, lifecycles, state and workflows.

Do not add status or date lines such as "Draft, 2026-11-29" or "Last updated"; git history records when a document changed.

`make docs` runs `agentdoc check --walk` using the languages in `agentdoc.json`. Use `agentdoc map` to inspect code coverage by document pointers.
