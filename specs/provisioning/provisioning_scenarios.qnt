module provisioning_scenarios {
  import provisioning.* from "./provisioning"

  action provision = observe.then(install).then(verify).then(advertise)
  action newHelper = begin.then(saveDecision).then(open)
  action toHelper = provision.then(claim).then(newHelper)
  action toGrant = prepared(true).then(authorize(false))
  action deliver = recordGrant.then(publishGrant).then(launch)
  action toLaunch = toGrant.then(deliver)

  run restartBeforeVerificationRequiresAnotherCheckTest = init.then(observe).then(install).then(restart)
    .expect(s.tool == Unknown and s.advertised == 0).then(provision).then(claim).expect(s.claimed)

  run delayedVerificationCannotAdvertiseTest = init.then(observe).then(install).then(changePin(2))
    .then(verify).then(advertise).expect(not(s.allowed) and s.advertised == 0)
    .then(provision).then(claim).expect(s.claimed and s.advertised == 2)

  run withdrawnPinRefusesOldAdvertisementTest = init.then(provision).then(changePin(0)).then(claim)
    .expect(not(s.allowed) and not(s.claimed))

  run freshAdvertisementDoesNotRetargetAnOldAttemptTest = init.then(toHelper).then(changePin(2))
    .then(provision).then(prepared(true)).then(authorize(false)).expect(not(s.grant) and s.bound == 1)
    .then(terminalGone).then(abandon).then(newHelper).then(toLaunch).expect(s.active == 1 and s.bound == 2)

  run supersededDuringSetupTest = init.then(toHelper).then(supersede).then(prepared(true))
    .then(authorize(false)).expect(not(s.allowed) and s.phase == Preparing).then(launch.fail())

  run supersededCannotAcknowledgeTest = init.then(toHelper).then(toLaunch).then(supersede)
    .then(acknowledge).expect(not(s.allowed) and s.phase == Authorized and s.active == 1)
    .then(finishRun).then(acknowledge).expect(not(s.allowed) and s.phase == Authorized)

  run supersededCannotAbandonTest = init.then(toHelper).then(supersede).then(terminalGone)
    .then(abandon).expect(not(s.allowed) and s.phase == Preparing)

  action registered = init.then(provision).then(claim).then(begin)
  action awaitingOpen = registered.then(saveDecision).then(restart)

  run lostDecisionCannotBeSavedTest = registered.then(restart).then(saveDecision.fail())

  run restartBeforeSavingDecisionTest = registered.then(restart).then(provision)
    .then(repeatBegin).expect(s.allowed and s.attempt == 1)
    .then(saveDecision).then(open).then(toLaunch).expect(s.active == 1)

  run ambiguousOpenBlocksRetryTest = awaitingOpen.then(provision).then(begin.fail())

  run fencedOpenCannotStartHelperTest = awaitingOpen.then(terminalGone).then(abandon).then(open.fail())

  run restartBetweenRegistrationAndOpenTest = awaitingOpen.then(provision)
    .then(terminalGone).then(abandon).then(newHelper).then(toLaunch)
    .expect(s.attempt == 2 and s.active == 1)

  run lateOpenAfterRestartUsesOriginalAttemptTest = awaitingOpen.then(open)
    .then(provision).then(toLaunch).expect(s.attempt == 1 and s.active == 1)

  run restartDuringSetupKeepsTheHelperTest = init.then(toHelper).then(restart)
    .expect(s.terminal == Installing and s.phase == Preparing).then(prepared(true))
    .then(authorize(false)).expect(not(s.allowed)).then(observe).then(install).then(verify)
    .then(authorize(false)).expect(not(s.allowed)).then(advertise)
    .then(authorize(false)).then(deliver).then(acknowledge).expect(s.attempt == 1 and s.active == 1)

  run lateInstallIsNotALaunchOrAFailureTest = init.then(toHelper).then(expire).then(repeatBegin)
    .expect(not(s.allowed)).then(prepared(true)).then(authorize(false))
    .expect(not(s.allowed) and s.phase == Preparing and s.active == 0 and not(s.failure))
    .then(terminalGone).then(abandon).then(newHelper).then(prepared(true))
    .then(authorize(true)).expect(not(s.allowed)).then(authorize(false)).then(deliver).expect(s.active == 1)

  action granted = init.then(toHelper).then(toGrant)
  action recorded = granted.then(recordGrant)
  action published = recorded.then(publishGrant)

  run lostGrantCannotBeRecordedTest = granted.then(restart).then(recordGrant.fail())

  run lostGrantRequiresAnotherCurrentCheckTest = granted.then(restart).then(expire).then(provision)
    .then(authorize(false)).expect(not(s.allowed) and s.phase == Authorized and s.active == 0)

  run lostGrantCanBeReissuedBeforeExpiryTest = granted.then(restart).then(provision)
    .then(authorize(false)).then(deliver).expect(s.active == 1 and s.attempt == 1)

  run recordedGrantIsNotPermissionToLaunchTest = recorded.then(restart).then(launch.fail())

  run crashBeforePublicationCannotReplayGrantTest = recorded.then(restart).then(publishGrant.fail())

  run crashBeforePublicationRequiresFencingTest = recorded.then(restart).then(terminalGone).then(abandon)
    .then(provision).then(newHelper).then(toLaunch).expect(s.attempt == 2 and s.active == 1)

  run publishedGrantSurvivesRestartTest = published.then(restart).then(launch).then(acknowledge)
    .expect(s.phase == Started and s.active == 1 and s.attempt == 1).then(launch.fail())

  run expiredPublishedGrantCannotLaunchTest = published.then(expire).then(launch.fail())

  run helperDiedWithPublishedGrantTest = published.then(terminalGone).then(restart).then(abandon)
    .expect(s.phase == Abandoned and s.active == 0 and not(s.failure))
    .then(provision).then(newHelper).then(toLaunch).expect(s.attempt == 2 and s.active == 1)

  run shortRunCanConfirmAfterDoneTest = init.then(toHelper).then(toLaunch).then(acceptDone)
    .then(finishRun).then(restart).then(expire).then(acknowledge)
    .expect(s.allowed and s.phase == Started and s.active == 0)
    .then(provision).then(begin).expect(not(s.allowed) and s.attempt == 1)

  run lostAcknowledgementAdoptsAfterExpiryTest = init.then(toHelper).then(toLaunch).then(restart)
    .then(provision).then(begin).expect(not(s.allowed) and s.active == 1)
    .then(expire).then(changePin(0)).then(acknowledge).then(acknowledge)
    .expect(not(NeverAdopted) and s.active == 1 and s.attempt == 1).then(open.fail())

  run endedRunCanResumeOnlyAfterPreparationTest = init.then(toHelper).then(toLaunch).then(acknowledge)
    .then(begin).expect(not(s.allowed)).then(finishRun).then(newHelper).then(toLaunch)
    .then(acknowledge).expect(s.phase == Started and s.active == 1 and s.attempt == 2)

  run installFailureIsNotEvidenceOfExitTest = init.then(toHelper).then(prepared(false))
    .expect(s.failure and s.phase == Preparing).then(abandon.fail())

  run oneRetryDoesNotResolveBothProjectsTest = init.then(toHelper).then(prepared(false)).then(otherProject(false))
    .expect(s.faults == Set(1, 2) and s.failure).then(terminalGone).then(abandon).then(newHelper).then(toLaunch)
    .then(acknowledge).expect(s.faults == Set(2) and s.failure and s.active == 1)
    .then(otherProject(true)).expect(not(NeverRecovered) and not(s.failure))

  run unrelatedAndRepeatedSuccessCannotRepairThisWorktreeTest = init.then(toHelper).then(prepared(false))
    .then(otherProject(true)).then(otherProject(true)).expect(s.failure and s.faults == Set(1))
}
