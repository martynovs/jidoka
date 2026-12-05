# A done carries typed Findings, and a Step may gate its outcome on them

This augments [ADR 0004](./0004-only-an-explicit-done-advances-a-pipeline.md): a Pipeline still moves only on an explicit done event, and that event may now carry the Findings of the Agent that sends it, each a typed record (one or more categories, the kinds of problem it is, such as security or a formal model; a severity; a place in the code; what is wrong and the fix the Agent proposes) rather than prose. The Factory keeps every Finding as data. A Step may declare a gate on its Findings, the lowest severity that blocks for each category with a default for the rest, the strictest threshold among a Finding's categories applying, and the Factory then computes that Step's outcome from the Findings its done carries; a Step without a gate keeps the outcome the Agent chose, as before.

## Considered Options

Keeping ADR 0004 alone leaves a review's findings as prose, so an Agent can mark a review approved while naming major problems in it, and nothing can count, compare or route what reviews found. Taking the outcome away from the Agent in every Step, as afactory does for its reviewers ([research](../research/afactory.md)), puts a rule in the Factory that not every Step wants; declaring the gate on the Step keeps the rule in the Pipeline's configuration, so the Factory hardcodes no Role's logic, which was ADR 0004's reason.

## Consequences

Findings are a record of their own in the Factory's store, so statistics, retrospectives and Pipelines that improve the code or the Pipelines can read them. A gated Step's outcome follows from its Findings, so an approval over a Finding at or above the gate is impossible there; an ungated Step's outcome is still the Agent's word.

## Revisit when

Findings from Agents prove too noisy to count, or a Step needs a gate on something other than severity.
