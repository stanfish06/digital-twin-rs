# AGENTS.md

This is an UI framework designed to create high performance digital twin UIs easily. Read `docs/architecture.md` for system architecture, `docs/design.md` for design choices, `docs/AGENTS.md` for documentation standard, and `docs/testing.md` for testing standard.

Run tasks through the `Makefile` from the repo root.

When creating commits, use Git’s configured author and committer identities. Omit `Co-authored-by:` trailers for AI agents and models. When creating pr, no `Generated with ...` in the end for AI agents/models.

Project skills are in `./.agents/skills/`, prioritize them over global skills.

Agents should ask for approval before editing this file and the root README.md.

When creating pr body, have a `Why the change` section and a `Change outline` section with `diff` blocks to show the changes in project files and critical code spots. Use stacked pr to break large changes to separate prs, see [Quickstart for stacked pull requests](https://docs.github.com/en/pull-requests/get-started/stacked-prs-quickstart) for instruction.
