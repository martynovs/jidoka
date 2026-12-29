//! The Factory's Messages and Inboxes, kept by the same store as the rest of its state: each change is written with its Event in one
//! transaction, and the rules that decide it are those of [`jidoka_domain::message`].

use jidoka_auth::UserId;

use crate::{Error, FailureId, Inbox, Kind, Message, MessageId, Replied, Replier, Sender, State};

/// Persisted head-commit binding and non-closing follow-up replies of a Message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageExtras {
    /// The branch head commit SHA a Handoff is bound to, if any.
    pub head: Option<String>,
    /// Non-closing steering follow-up replies recorded on an Escalation or Handoff.
    pub follow_ups: Vec<String>,
}

/// The Messages of the Projects.
pub trait Messages: Send + Sync {
    /// A Decision request, delivered to the Project's Coordinator.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn send_request(
        &self,
        project: &str,
        from: Sender,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error>;

    /// A Handoff, delivered to the Project's human Inbox.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn send_handoff(&self, project: &str, body: &str, at: i64) -> Result<MessageId, Error>;

    /// A Handoff bound to a specific branch head commit SHA, delivered to the Project's human Inbox.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn send_handoff_for_head(
        &self,
        project: &str,
        head: &str,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error>;

    /// Atomically send a head-bound Handoff to the Project's human Inbox and record a typed
    /// `checks_awaiting_approval` Event for `ACTION_REQUIRED` check suites.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_checks_awaiting_approval(
        &self,
        project: &str,
        head: &str,
        checks: &[String],
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error>;

    /// A Notice, delivered to the Project's human Inbox: it needs no reply.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn send_notice(&self, project: &str, body: &str, at: i64) -> Result<MessageId, Error>;

    /// An Input from a User with write Access on the Forge, delivered to `inbox`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn send_input(
        &self,
        project: &str,
        inbox: Inbox,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error>;

    /// A standalone Reply delivered directly to an Agent's Inbox (e.g. a refused `done` naming missing Evidence).
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn send_reply(
        &self,
        project: &str,
        issue: &str,
        role: &str,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error>;

    /// The Coordinator passes a Decision request it cannot resolve to the human Inbox: the Escalation that attaches it.
    ///
    /// # Errors
    /// [`Error::Message`] when the rules refuse, [`Error::Storage`] when the database fails.
    fn escalate(&self, id: MessageId, body: &str, at: i64) -> Result<MessageId, Error>;

    /// Record a non-closing follow-up reply on an open Escalation or Handoff.
    ///
    /// # Errors
    /// [`Error::Message`] when the rules refuse (`NotFollowUpable`, `NotOpen`, `NoSuchMessage`), [`Error::Storage`] when the database fails.
    fn follow_up(
        &self,
        id: MessageId,
        user: Option<UserId>,
        body: &str,
        at: i64,
    ) -> Result<(), Error>;

    /// Reply to a Message: the first reply closes it, and what goes with it. The Event says which User replied, when a person did.
    ///
    /// # Errors
    /// [`Error::Message`] when the rules refuse, [`Error::Storage`] when the database fails.
    fn reply(
        &self,
        id: MessageId,
        by: Replier,
        user: Option<UserId>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error>;

    /// Reply to and close a Message, enforcing head-commit binding when the Message is bound to a head SHA.
    /// Guarded-path Handoffs require [`crate::Merges::decide_guarded_handoff_as`] instead.
    ///
    /// # Errors
    /// [`Error::Message`] when the rules refuse (including `StaleHead`), [`Error::Storage`] when the database fails.
    fn reply_for_head(
        &self,
        id: MessageId,
        by: Replier,
        user: Option<UserId>,
        current_head: Option<&str>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error>;

    /// A person or the Coordinator decides what a Step request asks, and the Course follows, all in one transaction: the request is replied to
    /// (and closed, with what it is attached to), and `change` is written as a done is.
    ///
    /// # Errors
    /// [`Error::Message`] when the rules refuse the reply, [`Error::Storage`] when the database fails.
    fn decide(
        &self,
        id: MessageId,
        change: &crate::Advance,
        by: Replier,
        user: Option<UserId>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error>;

    /// A Message, `None` when there is none of that number.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn message(&self, id: MessageId) -> Result<Option<Message>, Error>;

    /// Persisted head-commit binding and follow-up replies for a Message.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn message_extras(&self, id: MessageId) -> Result<MessageExtras, Error>;

    /// The Messages of an Inbox of a Project (none for an Outpost's) after a number, in order, up to `limit`: those that await a reply only, or
    /// all of them. An Alert that is hidden is not in an Inbox.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn inbox(
        &self,
        project: Option<&str>,
        inbox: &Inbox,
        awaiting_only: bool,
        after: MessageId,
        limit: u32,
    ) -> Result<Vec<(MessageId, Message)>, Error>;
}

/// A Message as a table keeps it: only text, numbers and flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// `request`, `escalation`, `handoff`, `notice`, `reply` or `alert`.
    pub kind: String,
    /// The Project, none for what belongs to no Project.
    pub project: Option<String>,
    /// `coordinator`, `human`, `agent` or `outpost`.
    pub inbox: String,
    /// The issue of an Agent's Inbox, or the name of an Outpost's.
    pub inbox_issue: Option<String>,
    /// The Role of an Agent's Inbox.
    pub inbox_role: Option<String>,
    /// `agent` or `machine` for a Decision request.
    pub from: Option<String>,
    /// The issue of the Agent that sent a Decision request.
    pub from_issue: Option<String>,
    /// The Role of the Agent that sent a Decision request.
    pub from_role: Option<String>,
    /// The Message it is about.
    pub refers: Option<u64>,
    /// The Failure an Alert is about.
    pub failure: Option<u64>,
    /// Whether it is hidden.
    pub hidden: bool,
    /// What it says.
    pub body: String,
    /// Whether it awaits a reply.
    pub open: bool,
    /// `coordinator` or `person`, once it has a reply.
    pub by: Option<String>,
    /// The reply.
    pub reply: Option<String>,
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::DecisionRequest => "request",
        Kind::Escalation => "escalation",
        Kind::Handoff => "handoff",
        Kind::Notice => "notice",
        Kind::Reply => "reply",
        Kind::Alert => "alert",
        Kind::Input => "input",
    }
}

impl From<&Message> for Row {
    fn from(message: &Message) -> Self {
        let kind = kind_name(message.kind);
        let (inbox, inbox_issue, inbox_role) = match &message.inbox {
            Inbox::Coordinator => ("coordinator", None, None),
            Inbox::Human => ("human", None, None),
            Inbox::Outpost(name) => ("outpost", Some(name.clone()), None),
            Inbox::Agent { issue, role } => ("agent", Some(issue.clone()), Some(role.clone())),
        };
        let (from, from_issue, from_role) = match &message.from {
            None => (None, None, None),
            Some(Sender::Machine) => (Some("machine"), None, None),
            Some(Sender::Agent { issue, role }) => {
                (Some("agent"), Some(issue.clone()), Some(role.clone()))
            }
            Some(Sender::Step { issue, step }) => {
                (Some("step"), Some(issue.clone()), Some(step.clone()))
            }
        };
        let (open, by, reply) = match &message.state {
            State::Open => (true, None, None),
            State::Closed(None) => (false, None, None),
            State::Closed(Some((by, text))) => (
                false,
                Some(match by {
                    Replier::Coordinator => "coordinator",
                    Replier::Person => "person",
                }),
                Some(text.clone()),
            ),
        };
        Self {
            kind: kind.to_owned(),
            project: message.project.clone(),
            inbox: inbox.to_owned(),
            inbox_issue,
            inbox_role,
            from: from.map(str::to_owned),
            from_issue,
            from_role,
            refers: message.refers.map(|refers| refers.0),
            failure: message.failure.map(|failure| failure.0),
            hidden: message.hidden,
            body: message.body.clone(),
            open,
            by: by.map(str::to_owned),
            reply,
        }
    }
}

fn kind_of(name: &str) -> Result<Kind, String> {
    match name {
        "request" => Ok(Kind::DecisionRequest),
        "escalation" => Ok(Kind::Escalation),
        "handoff" => Ok(Kind::Handoff),
        "notice" => Ok(Kind::Notice),
        "reply" => Ok(Kind::Reply),
        "alert" => Ok(Kind::Alert),
        "input" => Ok(Kind::Input),
        other => Err(format!("a Message of kind {other:?}")),
    }
}

fn inbox_of(name: &str, issue: Option<String>, role: Option<String>) -> Result<Inbox, String> {
    match (name, issue, role) {
        ("coordinator", None, None) => Ok(Inbox::Coordinator),
        ("human", None, None) => Ok(Inbox::Human),
        ("outpost", Some(name), None) => Ok(Inbox::Outpost(name)),
        ("agent", Some(issue), Some(role)) => Ok(Inbox::Agent { issue, role }),
        (other, _, _) => Err(format!("a Message in the Inbox {other:?}")),
    }
}

fn sender_of(
    name: Option<&str>,
    issue: Option<String>,
    role: Option<String>,
) -> Result<Option<Sender>, String> {
    match (name, issue, role) {
        (None, None, None) => Ok(None),
        (Some("machine"), None, None) => Ok(Some(Sender::Machine)),
        (Some("agent"), Some(issue), Some(role)) => Ok(Some(Sender::Agent { issue, role })),
        (Some("step"), Some(issue), Some(step)) => Ok(Some(Sender::Step { issue, step })),
        (other, _, _) => Err(format!("a Message from {other:?}")),
    }
}

fn state_of(open: bool, by: Option<&str>, reply: Option<String>) -> Result<State, String> {
    match (open, by, reply) {
        (true, None, None) => Ok(State::Open),
        (false, None, None) => Ok(State::Closed(None)),
        (false, Some("coordinator"), Some(text)) => {
            Ok(State::Closed(Some((Replier::Coordinator, text))))
        }
        (false, Some("person"), Some(text)) => Ok(State::Closed(Some((Replier::Person, text)))),
        _ => Err("a Message in a state that is not one".to_owned()),
    }
}

impl TryFrom<Row> for Message {
    type Error = String;

    fn try_from(row: Row) -> Result<Self, String> {
        Ok(Self {
            kind: kind_of(&row.kind)?,
            project: row.project,
            inbox: inbox_of(&row.inbox, row.inbox_issue, row.inbox_role)?,
            from: sender_of(row.from.as_deref(), row.from_issue, row.from_role)?,
            refers: row.refers.map(MessageId),
            failure: row.failure.map(FailureId),
            hidden: row.hidden,
            body: row.body,
            state: state_of(row.open, row.by.as_deref(), row.reply)?,
        })
    }
}
