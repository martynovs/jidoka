# Architecture

Jidoka runs two programs. The **Factory** decides what work comes next. An **Outpost** runs Agents on Hosts and reports what happened. They exchange Commands and Events, never a shared database.

## System context

A User adopts a Project on a Forge. The Forge remains the source of truth for issues and merge requests. The Factory polls it for changes and records each issue’s progress through a [Pipeline](./work/pipeline.md). When a Step needs a decision, the Factory puts a Message in an Inbox for a person or their Manager.

[Open the system context in C4](./c4/#/view/index/)

## Programs and stores

The Factory stores Courses, Commands, Project Access and Inboxes. Each Outpost keeps its own Workers, Sessions and Event stream. Both programs support SQLite and Postgres. Each writes state and the Events that describe it in one transaction.

If the connection drops, the Outpost keeps recording Events. When it reconnects, it resumes from the cursor the Factory acknowledges. An Outpost must obtain a claim from the Factory before it acts on a Command, so receiving a Command twice does not start another Worker.

[Open the container view in C4](./c4/#/view/containers/)

## Network boundaries

The browser uses the Factory’s HTTPS origin. An Outpost initiates every call on the Outpost Link, even when the Factory has work waiting. It uses irpc over iroh, directly or through a relay. The [API contracts](./api.md) distinguish those calls from HTTP requests.

An Agent calls its Outpost’s MCP endpoint with a bearer for one Run. The [OpenTelemetry receiver](./access/agents.md#opentelemetry-receiver) shares that listener but takes no bearer. A Manager uses a separate [Authorization](./access/managers.md) approved by the owner.

[Open the network boundaries in C4](./c4/#/view/networking/)

## Inside the Factory

The Forge poller sends a new issue to Triage. The Course driver reads Events from the store, checks that a reported outcome belongs to the current Worker and applies the Step’s rules. When a Project requires [Evidence](./work/pipeline.md#evidence-from-wrq), the Factory reads the named jobs from wrq. The Factory makes Forge API writes, including the merge. It records an Intent before a write that cannot safely be repeated and reconciles the result before retrying.

[Open the Factory components in C4](./c4/#/view/factory/)

## Inside an Outpost

After claiming work, the Outpost prepares a Worktree, starts the Agent through a terminal driver and monitors the Run. The Agent works in a Clone without the Forge key. For a permitted push, the Outpost takes the commit through its [Mirror](./work/sessions.md#the-clone-and-the-mirror) and uses the Project’s key. It reports the outcome to the Factory as an Event.

[Open the Outpost components in C4](./c4/#/view/outpost/)

The [decision records](./adr/README.md) explain these boundaries. For the code behind them, see [Crates and dependency rules](./development/crates.md).
