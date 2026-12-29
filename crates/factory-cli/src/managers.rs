//! What an Outpost does for the Manager of its owner ([ADR 0012](../../../docs/adr/0012-people-authenticate-with-passkeys-and-the-factory-approves-each-manager.md)):
//! it asks for an authorization, takes the token when the owner has approved it on the consent page, and relays each call of the Manager with
//! that token. The Factory checks the token on every call, that the Message or Project is one it names, and that the owner who approved has
//! read Access (for the Inbox) or write Access (for replies and decisions): a Manager has exactly the Access of its User. What it did is an Event that names the request and the User.

use jidoka_auth::ProjectId;
use jidoka_factory_store::{
    Admins, Consent, Error, GuardedActor, GuardedHandoff, Inbox, ManagerRequest, Managers, Merges,
    Message, MessageId, Messages, People, Replied, Replier, Store,
};

use crate::cookie;
use crate::wrq::BranchTrees as _;

/// The most Projects one request may name.
pub const MAX_PROJECTS: usize = 32;

/// The longest name of a Project, in bytes.
pub const MAX_NAME: usize = 64;

/// The most minutes one authorization may last.
pub const MAX_MINUTES: i64 = 8 * 60;

/// What is made of a request for an authorization: it is kept, and its id says which, or it is refused, with why.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn ask<S: Managers>(
    store: &S,
    outpost: &str,
    projects: &[String],
    minutes: i64,
    now: i64,
) -> Result<Result<String, String>, Error> {
    let mut named: Vec<String> = projects.to_vec();
    named.sort();
    named.dedup();
    if named.is_empty()
        || named.len() > MAX_PROJECTS
        || named
            .iter()
            .any(|name| name.is_empty() || name.len() > MAX_NAME)
    {
        return Ok(Err(format!(
            "a request names from one to {MAX_PROJECTS} Projects, each by a name of at most {MAX_NAME} bytes"
        )));
    }
    let Some(minutes) = u32::try_from(minutes)
        .ok()
        .filter(|minutes| (1..=u32::try_from(MAX_MINUTES).unwrap_or(0)).contains(minutes))
    else {
        return Ok(Err(format!(
            "an authorization lasts from one to {MAX_MINUTES} minutes"
        )));
    };
    let id = cookie::new_value().map_err(Error::Storage)?;
    store.open_request(&ManagerRequest {
        id: id.clone(),
        outpost: outpost.to_owned(),
        projects: named,
        minutes,
        created: now,
        consent: Consent::Pending,
        taken: false,
    })?;
    Ok(Ok(id))
}

/// What an Outpost finds when it asks for the token of its request.
#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    /// The token, which is not given again.
    Token(String),
    /// The owner has not answered.
    Pending,
    /// The owner refused.
    Denied,
    /// There is none to give: it was taken, it has run out, or the request is not this Outpost's.
    Gone,
}

/// The Outpost that asked takes the token of its request, once.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn take<S: Managers>(store: &S, outpost: &str, id: &str, now: i64) -> Result<Taken, Error> {
    let Some(asked) = store
        .manager_request(id)?
        .filter(|asked| asked.outpost == outpost)
    else {
        return Ok(Taken::Gone);
    };
    match asked.consent {
        Consent::Pending => Ok(Taken::Pending),
        Consent::Denied => Ok(Taken::Denied),
        Consent::Ended => Ok(Taken::Gone),
        Consent::Approved { .. } => {
            let token = cookie::new_value().map_err(Error::Storage)?;
            if store.issue_token(id, outpost, &cookie::id_of(&token).0, now)? {
                Ok(Taken::Token(token))
            } else {
                Ok(Taken::Gone)
            }
        }
    }
}

/// Why a call of the Manager is not done.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The token is none this Outpost holds, or it has run out.
    Token,
    /// The Message is not there, is not one of the Projects the Manager may act on, is not one its User may answer, or awaits no reply.
    Message,
}

/// The Manager replies to a Message with the Access of the User that approved it.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn reply<S: Store + Messages + Managers + People>(
    store: &S,
    admins: &Admins,
    outpost: &str,
    token: &str,
    message: MessageId,
    head_sha: Option<&str>,
    body: &str,
    now: i64,
) -> Result<Result<Replied, Refusal>, Error> {
    let Some(manager) = store.manager_of(&cookie::id_of(token).0, outpost, now)? else {
        return Ok(Err(Refusal::Token));
    };
    let Some(project) = store
        .message(message)?
        .and_then(|found| found.project)
        .filter(|project| manager.projects.contains(project))
    else {
        return Ok(Err(Refusal::Message));
    };
    let directory = store.directory(admins)?;
    // What asks whether a Step runs is decided, not answered with text.
    if !directory.may_answer(manager.user, &ProjectId(project))
        || crate::decisions::is_about_a_step(store, message)?
    {
        return Ok(Err(Refusal::Message));
    }
    let replied = match store.reply_for_head(
        message,
        Replier::Person,
        Some(manager.user),
        head_sha,
        body,
        now,
    ) {
        Ok(replied) => replied,
        Err(Error::Message(_)) => return Ok(Err(Refusal::Message)),
        Err(other) => return Err(other),
    };
    let acted = serde_json::json!({
        "request": manager.request, "outpost": manager.outpost, "user": manager.user.0,
        "action": "reply", "message": message.0,
    });
    store.record_change("manager_acted", &acted.to_string(), now)?;
    Ok(Ok(replied))
}

pub(crate) fn guarded_head_matches(
    projects: Option<&crate::poll::Projects>,
    handoff: &GuardedHandoff,
    expected_head: &str,
) -> Result<(), &'static str> {
    if handoff.paths.is_none() {
        return Err("this Handoff does not identify its Guarded paths; refresh the Inbox");
    }
    let stale = "this merge request is closed or its head changed; refresh the Inbox";
    if handoff.head != expected_head {
        return Err(stale);
    }
    let unavailable = "cannot verify the merge request on the Forge; try again later";
    let projects = projects.ok_or(unavailable)?;
    let current = projects
        .merge_request(&handoff.project, handoff.number)
        .map_err(|error| {
            tracing::warn!(project = %handoff.project, number = handoff.number, %error, "could not verify Guarded-path Handoff");
            unavailable
        })?;
    if current.number != handoff.number
        || current.state != jidoka_forge::MergeRequestState::Open
        || current.head_sha != expected_head
    {
        return Err(stale);
    }
    // The Forge can still report the old merge request head after the branch has moved.
    let published = projects
        .revision(&handoff.project, &current.head_branch)
        .map_err(|error| {
            tracing::warn!(project = %handoff.project, branch = %current.head_branch, %error, "could not verify Guarded-path Handoff");
            unavailable
        })?;
    if published.is_none_or(|revision| revision.sha != expected_head) {
        return Err(stale);
    }
    Ok(())
}

pub(crate) fn decide_guarded<S: Messages + Merges + Managers + People>(
    store: &S,
    admins: &Admins,
    outpost: &str,
    projects: Option<&crate::poll::Projects>,
    message: MessageId,
    decision: &jidoka_protocol::types::ManagerGuardedHandoffDecision,
) -> Result<Result<Replied, Refusal>, Error> {
    let token_id = cookie::id_of(&decision.token).0;
    let Some(manager) = store.manager_of(&token_id, outpost, crate::clock::now_ms())? else {
        return Ok(Err(Refusal::Token));
    };
    let Some(handoff) = store.guarded_handoff(message)? else {
        return Ok(Err(Refusal::Message));
    };
    let project = ProjectId(handoff.project.clone());
    if !manager.projects.contains(&project.0)
        || !store.directory(admins)?.may_answer(manager.user, &project)
        || !store
            .message(message)?
            .is_some_and(|message| matches!(message.state, jidoka_domain::message::State::Open))
        || guarded_head_matches(projects, &handoff, &decision.head_sha).is_err()
    {
        return Ok(Err(Refusal::Message));
    }
    let actor = GuardedActor::Manager {
        user: manager.user,
        outpost: manager.outpost,
        authorization_id: manager.request,
    };
    match store.decide_guarded_handoff_as(
        message,
        &decision.head_sha,
        &actor,
        decision.approve,
        crate::clock::now_ms(),
    ) {
        Ok(replied) => Ok(Ok(replied)),
        Err(Error::GuardedManager) => Ok(Err(Refusal::Token)),
        Err(Error::GuardedAccess | Error::Message(_)) => Ok(Err(Refusal::Message)),
        Err(error) => Err(error),
    }
}

/// The Manager reads the human Inbox of a Project it may act on, with the Access of the User that approved it.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn inbox<S: Store + Messages + Managers + People>(
    store: &S,
    admins: &Admins,
    outpost: &str,
    token: &str,
    project: &str,
    after: u64,
    open: bool,
    now: i64,
) -> Result<Result<Vec<(MessageId, Message)>, Refusal>, Error> {
    let Some(manager) = store.manager_of(&cookie::id_of(token).0, outpost, now)? else {
        return Ok(Err(Refusal::Token));
    };
    if !manager.projects.iter().any(|p| p == project) {
        return Ok(Err(Refusal::Message));
    }
    let directory = store.directory(admins)?;
    if !directory.may_read(manager.user, &ProjectId(project.to_owned())) {
        return Ok(Err(Refusal::Message));
    }
    let messages = store.inbox(Some(project), &Inbox::Human, open, MessageId(after), 100)?;
    Ok(Ok(messages))
}

/// The Manager decides an optional-Step Message of a Project it may act on, with the Access of the User that approved it.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn decide<S: Store + Messages + Managers + People>(
    store: &S,
    admins: &Admins,
    outpost: &str,
    token: &str,
    message: MessageId,
    run: bool,
    now: i64,
) -> Result<Result<Replied, Refusal>, Error> {
    let Some(manager) = store.manager_of(&cookie::id_of(token).0, outpost, now)? else {
        return Ok(Err(Refusal::Token));
    };
    let Some(found) = store.message(message)? else {
        return Ok(Err(Refusal::Message));
    };
    let Some(project) = found
        .project
        .filter(|project| manager.projects.contains(project))
    else {
        return Ok(Err(Refusal::Message));
    };
    let directory = store.directory(admins)?;
    if !directory.may_answer(manager.user, &ProjectId(project)) {
        return Ok(Err(Refusal::Message));
    }
    let request_id = found.refers.unwrap_or(message);
    let replied = match crate::decisions::decide(
        store,
        request_id,
        run,
        Replier::Person,
        Some(manager.user),
        now,
    ) {
        Ok(replied) => replied,
        Err(Error::Message(_)) => return Ok(Err(Refusal::Message)),
        Err(other) => return Err(other),
    };
    let acted = serde_json::json!({
        "request": manager.request, "outpost": manager.outpost, "user": manager.user.0,
        "action": "decide", "message": message.0, "run": run,
    });
    store.record_change("manager_acted", &acted.to_string(), now)?;
    Ok(Ok(replied))
}
