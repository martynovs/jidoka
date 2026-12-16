# Tasks: Role Boundaries and Briefs

## 1. Read-Only Role Fence
- [ ] 1.1 Add `read_only: bool` to Role configuration schema and `.jidoka/roles.toml` parser.
- [ ] 1.2 Implement per-Agent-kind read-only launch flags and `--help` verification in `crates/outpost-driver`.
- [ ] 1.3 Wrap Forge reads for `read_only` Roles in keyed fence delimiters and taint-mark outputs passed downstream.

## 2. Trusted Default-Branch Config
- [ ] 2.1 Audit all `.jidoka/` reads in Factory and Outpost to ensure Pipelines, Strategies, Brief sections, skills, and cleanup commands load exclusively from the default branch.

## 3. Fixed Brief Sections and Escalation Schema
- [ ] 3.1 Update fixed Brief sections for intent separation, pre-edit `mise`/`wrq` dry-run, and self-contained outcome language.
- [ ] 3.2 Add 5-part structured Escalation payload and repeated same-theme Finding escalation guidance for the Coordinator.
