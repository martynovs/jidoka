module mirror_scenarios {
  import mirror.* from "./mirror"

  action ready = offerKey.then(beginRegistration).then(installKey).then(reconcileKey)
  action start = prepare(false).then(recordLease).then(open).then(confirmOpen)
  action published = coldStart.then(ready).then(seedIssueBranch).then(start).expect(s == readyWorktree)
  action retireCandidate = published.then(mergeWork).then(stop).then(close).then(inspectForSweep).expect(s == sweepReady)

  run anInstalledButUnreconciledKeyCannotStartAWorkerTest = coldStart.then(offerKey).then(beginRegistration)
    .then(installKey).then(prepare(false).fail())

  run aLateRegistrationIsRevokedWithoutTheOutpostTest = coldStart.then(offerKey).then(beginRegistration)
    .then(flipFactoryLink).then(loseAccess).then(installKey).expect(s.key == Retiring)
    .then(revokeKey).expect(s.revokedOffline and s.key == NoKey)

  run withdrawalDoesNotRecallAnInFlightConfirmationTest = published.then(edit).then(authorizePublish)
    .then(loseAccess).then(finishPublish).expect(s.pushResult == "written").then(authorizePublish.fail())

  run aRevokedKeyCannotStartTheNativeWriteTest = published.then(edit).then(authorizePublish)
    .then(loseAccess).then(revokeKey).then(finishPublish).expect(s.pushResult == "refused" and s.forgeTip == DefaultHead)

  run anotherRefusedRefreshBlocksAnEarlierConfirmationTest = published.then(edit).then(authorizePublish)
    .then(loseAccess).then(blockRoute).then(finishPublish).expect(s.pushResult == "refused" and s.key == Retiring)

  run syncNeedsFreshConfirmationButCanFinishAfterWithdrawalTest = published.then(moveForge).then(authorizeSync)
    .then(loseAccess).then(finishSync).expect(s.cloneTip == ForgeEdit and lease == ForgeEdit)
    .then(authorizeSync.fail())

  run keyRemovalAlsoStopsAnInFlightSyncTest = published.then(moveForge).then(authorizeSync)
    .then(loseAccess).then(revokeKey).then(finishSync).expect(s.cloneTip == DefaultHead and lease == DefaultHead)

  action awaitingOpenReply = coldStart.then(ready).then(seedIssueBranch)
    .then(prepare(false)).then(recordLease).then(open).then(edit).then(authorizePublish)

  run aGrantCapturedBeforePendingOpenSupersessionCanFinishTest = awaitingOpenReply
    .then(supersedePending).then(finishPublish).expect(s.pushResult == "written")
    .then(authorizePublish.fail())

  run supersessionRefusesAnInFlightPushAfterUnbindingTest = awaitingOpenReply.then(supersedePending)
    .then(confirmOpen).then(stop).then(finishPublish)
    .expect(s.pushResult == "refused" and s.forgeTip == DefaultHead)

  run theCloneDoesNotMoveTheWorkersLeaseAcrossRestartTest = published.then(edit).then(moveForge)
    .then(observeClone).then(restart).then(adopt).then(authorizePublish).then(finishPublish)
    .expect(s.pushResult == "refused" and lease == DefaultHead and s.forgeTip == ForgeEdit)
    .then(authorizeSync).then(finishSync).then(authorizePublish).then(finishPublish)
    .expect(s.pushResult == "written" and s.forgeTip == WorkerHead)
    .then(authorizePublish).then(finishPublish).expect(s.pushResult == "unchanged" and lease == WorkerHead)

  run anAlreadyMatchingForgeTipDoesNotExcuseAStaleLeaseTest = published.then(edit).then(forgeGetsWorkerHead)
    .then(observeClone).then(authorizePublish).then(finishPublish)
    .expect(s.pushResult == "refused" and lease == DefaultHead and s.forgeTip == WorkerHead)

  action disconnectedRestart = published.then(restart).then(flipFactoryLink)

  run aDisconnectedOutpostCannotRestoreTheGitBindingTest = disconnectedRestart.then(adopt.fail())

  run reconnectingCanRestoreTheBindingOfTheSameWorkerTest = disconnectedRestart.then(flipFactoryLink)
    .then(adopt).expect(s.bound and s.startedBy == 1 and lease == DefaultHead)

  run failedFetchDoesNotStartANewWorktreeTest = coldStart.then(ready).then(flipForgeLink)
    .then(prepare(false).fail())

  run missingBranchUsesTheVerifiedDefaultTest = coldStart.then(ready).then(prepare(true)).then(recordLease)
    .expect(s.localTip == DefaultHead and lease == NoBranch)

  run aFreshWorktreeRequiresOnlineForgeHistoryTest = coldStart.then(ready).then(flipForgeLink).then(prepare(true).fail())

  run anExistingWorktreeCanReopenDuringAForgeOutageTest = published.then(stop).then(close).then(nextWorker)
    .then(flipForgeLink).then(prepare(false)).then(recordLease).expect(lease == DefaultHead)
    .then(open).then(confirmOpen).expect(s.bound and s.worker == 2)

  run reuseFastForwardsACleanWorktreeBeforeLeasingTheForgeTipTest = published.then(stop).then(close)
    .then(nextWorker).then(moveForge).then(prepare(false)).then(recordLease)
    .expect(s.localTip == ForgeEdit and lease == ForgeEdit)
    .then(open).then(confirmOpen).then(authorizePublish).then(finishPublish).expect(s.pushResult == "unchanged")

  action reusing = retireCandidate.then(nextWorker).then(prepare(false))

  run sweepCannotCrossPreparationTest = reusing.then(removeWorktree.fail())

  run restartBeforeTheLeaseWriteKeepsTheHoldButCannotOpenTest = reusing.then(restart)
    .expect(s.tree == Preparing and held and lease == Unknown).then(open.fail())

  run aRefusedOpenStillHoldsTheWorktreeAcrossRestartTest = reusing.then(recordLease).then(open).then(openRefused)
    .then(restart).expect(s.tree == Preparing and held).then(inspectForSweep.fail())

  action cleanupDuringOutage = reusing.then(recordLease).then(open).then(confirmOpen)
    .then(stop).then(close).then(flipForgeLink).expect(not(s.sweepChecked))

  run aReplacementCannotReuseAnOlderCleanupComparisonTest = cleanupDuringOutage.then(removeWorktree.fail())

  run anUnavailableForgeCannotProduceANewCleanupComparisonTest = cleanupDuringOutage.then(inspectForSweep.fail())

  run sweepRechecksLeftoversTest = retireCandidate.then(leaveLeftovers).then(removeWorktree.fail())

  run anUnheldCleanMergedWorktreeCanBeRemovedTest = retireCandidate.then(removeWorktree).expect(s.tree == Missing)
    .then(nextWorker).then(prepare(false)).expect(s.worker == 2 and s.tree == Preparing)
}
