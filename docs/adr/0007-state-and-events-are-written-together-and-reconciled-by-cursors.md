# State and its Events are written together, in the Factory and in each Outpost, and reconciled by cursors

The Factory and every Outpost keep their own state and Events in their own database, SQLite or Postgres, and the code that applies the output of a state machine's `step` writes the new state and the resulting Events in one transaction, so every change is traceable and the two cannot drift. An Outpost records Events as they happen even while it cannot reach the Factory, and when the link is back each side reconciles with the other by Event stream cursors, so nothing is lost across a disconnection and an Event's time is the time it happened on the Host.

## Considered Options

Event sourcing, with the log as the source of truth and state projected from it, makes drift impossible by construction but adds projections, replays and the evolution of old events, which this scale does not need. Keeping a store only in the Factory, with an Outpost sending Events and resending after a reconnect, is simpler to build, but an Outpost's restart then loses what it had not delivered, and time spent disconnected is not measured at the source. The cost of the chosen way is a second database to run and migrate on every Outpost, and a reconcile protocol to model and test.

## Revisit when

An Outpost's store proves too heavy for the machines Users run it on.
