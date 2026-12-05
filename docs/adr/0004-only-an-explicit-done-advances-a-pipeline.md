# Only an explicit done event advances a Pipeline

A Pipeline moves to its next Step only on an explicit done event that carries the outcome: from the performing Agent (its verdict is that event), from the Factory or the Outpost for a mechanical Job, or as the decision of a person or their Manager; the Coordinator's done means only that it did not run an optional Step. An Agent finishing, exiting or writing an opinion elsewhere, such as a comment on a merge request, moves nothing, and an Agent that exits cleanly without saying it is done, and without a Message, goes to the Coordinator as a Decision request, while a crash or silence is a Failure.

## Considered Options

Inferring the outcome from what the Agent did (a merge request state, a review comment) would need no explicit call, but it hardcodes per-Role logic in the Factory, which we have avoided everywhere else. Letting the Coordinator stand in for a stalled Agent would unblock stalled Steps, but it would let an Agent that did not perform the work choose its outcome.
