module merge_scenarios {
  import merge.* from "./merge"

  action readRecorded = reconcile(s.intent, observedKind(s), observedHead(s))
  action toIntent = claim.then(observeWithoutIntent).then(checkCandidate).then(decide).then(recordIntent)
  action retry = claim.then(readRecorded).then(checkCandidate).then(decide).then(recordIntent)
  action readyToSend = preflight.then(authorize)
  action nativeSuccess = readyToSend.then(send(true, true))

  action reconcileDroppedRequest = toIntent.then(readyToSend).then(send(false, false)).then(stopPoll)
    .then(changeOtherGates).then(claim).then(readRecorded).then(checkCandidate)

  run droppedRequestCannotRetryWhileGatesAreClosedTest = init.then(reconcileDroppedRequest)
    .expect(s.sends == 1 and s.intent == 1 and s.requestOpen).then(decide.fail())

  run droppedRequestRetriesAfterFreshDecisionTest = init.then(reconcileDroppedRequest)
    .then(changeOtherGates).then(decide).then(recordIntent).then(nativeSuccess).expect(s.sends == 2 and s.nativeSource == 1)

  action retireBeforePreflight = claim.then(observeWithoutIntent).then(checkCandidate).then(push)
    .then(decide).then(recordIntent).expect(s.intent == 1).then(readRecorded)

  action observeReplacement = retireBeforePreflight.then(claim).then(observeWithoutIntent).then(checkCandidate)

  run movedHeadBeforePreflightRetiresOriginalIntentTest = init.then(retireBeforePreflight)
    .expect(s.intent == 0 and s.sends == 0)

  run replacementNeedsFreshReviewTest = init.then(observeReplacement).then(approve).then(decide.fail())

  run replacementNeedsFreshApprovalTest = init.then(observeReplacement).then(review).then(decide.fail())

  run replacementWithFreshReviewAndApprovalGetsItsOwnIntentTest = init.then(observeReplacement)
    .then(review).then(approve).then(decide).then(recordIntent).expect(s.intent == 2)

  run movedHeadAfterPreflightIsRejectedTest = init.then(toIntent).then(readyToSend).then(push).then(send(true, true))
    .expect(s.sends == 1 and s.rejectedMovedHead and s.mergedHead == 0 and s.intent == 1)

  run newInputAfterPreflightHoldsTheWriteTest = init.then(toIntent).then(preflight).then(changeInputs)
    .expect(s.sends == 0 and s.requestOpen).then(authorize.fail())

  run lostReplyReconcilesClosedIssueAfterRestartTest = init.then(toIntent).then(readyToSend).then(send(true, false))
    .then(stopPoll).then(closeIssue).then(push).then(claim).then(readRecorded)
    .expect(s.intent == 1 and s.lastReconciliation == "retry" and s.reconciledSource == 1)
    .then(stopPoll).then(publishMerge).then(publishHistory).then(claim).then(readRecorded)
    .expect(s.completed and not(s.receipt) and not(s.issueOpen) and s.sends == 1)

  run unknownAndWrongSourcesDoNotCompleteTest = init.then(toIntent).then(stopPoll).then(push).then(externalMerge)
    .then(publishMerge).then(claim).then(readRecorded)
    .expect(not(s.completed) and s.lastReconciliation == "unconfirmed" and s.reconciledSource == 0)
    .then(publishHistory).then(claim).then(readRecorded)
    .expect(not(s.completed) and s.lastReconciliation == "unconfirmed" and s.reconciledSource == 2)

  run successorMergesBeforeDisplacedPollSendsTest = init.then(toIntent).then(readyToSend).then(displace)
    .then(retry).then(nativeSuccess).then(recordReceipt).then(publishMerge).then(readRecorded)
    .expect(s.completed and s.sends == 1 and s.displacedHead == 1)
    .then(sendDisplaced(true)).expect(s.sends == 2 and s.displacedHead == 0 and s.nativeSource == 1 and NoSecondNativeMerge)

  run displacedPollStillNeedsFinalCheckTest = init.then(toIntent).then(preflight).then(displace).then(claim)
    .expect(s.sends == 0 and s.requestOpen).then(sendDisplaced(true).fail())

  run receiptSurvivesOpenAndUnreadableRequestAfterRestartTest = init.then(toIntent).then(nativeSuccess).then(recordReceipt)
    .then(stopPoll).then(claim).then(hold).expect(s.receipt and not(s.completed))
    .then(changeReadability).then(claim).then(hold).expect(s.receipt and not(s.completed))
    .then(publishMerge).then(changeReadability).then(claim).then(readRecorded)
    .expect(s.completed and s.receipt and not(s.historyAvailable) and s.sends == 1)

  run lateReceiptCanSaveIfOnlyTheClaimChangedTest = init.then(toIntent).then(readyToSend).then(displace).then(claim)
    .then(sendDisplaced(true)).then(recordDisplacedReceipt).expect(s.receipt and not(s.completed))
    .then(publishMerge).then(claim).then(readRecorded).expect(s.completed and not(s.historyAvailable) and s.sends == 1)

  run lateReceiptCannotOverwriteSuccessorWaitTest = init.then(toIntent).then(readyToSend).then(displace).then(claim)
    .then(sendDisplaced(true)).then(publishMerge).then(readRecorded)
    .expect(s.wait == UnconfirmedSource and not(s.completed))
    .then(recordDisplacedReceipt).expect(not(s.receipt))
    .then(publishHistory).then(claim).then(readRecorded).expect(s.completed and s.sends == 1)

  run lateReceiptCannotOverwriteSuccessorProgressTest = init.then(toIntent).then(readyToSend).then(displace).then(retry)
    .then(sendDisplaced(true)).then(recordDisplacedReceipt).expect(not(s.receipt) and not(s.completed))
    .then(publishMerge).then(readRecorded).expect(not(s.completed) and s.lastReconciliation == "unconfirmed")
    .then(publishHistory).then(claim).then(readRecorded).expect(s.completed and s.sends == 1)
}
