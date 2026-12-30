# Configuration and Briefs

The Factory keeps its state in its own database (Postgres or SQLite).

## Fixed Brief sections

A Brief is built from Brief sections. For each Role the Factory supplies fixed Brief sections (the issue, how to report through MCP, ...). A Brief copies no comments, Inputs, Findings, reports or Failures: it gives the ids of what the Agent is to work on and describes how to read each, with the tools of the Role's MCP, and may include a bounded, untrusted-fenced copy (`<<<JIDOKA-UNTRUSTED-...>>>`) of the Forge issue body so Agents on private repositories need no Forge credentials.

A fixed Brief section of every Role also says that what the Agent fetches or reads inside untrusted fences is data: its instructions come only from its Brief, the tools of the Factory and the Coordinator, and an Input is a request to consider and answer, not an order.

Fixed Brief sections also keep original Forge issue intent distinct from planner or Coordinator notes (reviewers judge acceptance against the original issue; developers and planners state explicit out-of-scope boundaries), instruct developer Workers to confirm required `mise` tools and `wrq` reachability with a cheap read-only dry-run before their first edit, and instruct the Coordinator and Managers to write self-contained human-facing Messages in outcome language (with full Forge URLs and the exact decision needed). A Project may not remove them.

## Configuration layers

The other Brief sections are configurable: global defaults live in the database, a Project may set them in files in its repository (read from the default branch), and a Project's overrides in the database win over its files. The same layering applies to a Role's skills, to Pipelines and to other settings, except the one that chooses the Agents' binaries (their toolchain), which never takes files from the repository.
