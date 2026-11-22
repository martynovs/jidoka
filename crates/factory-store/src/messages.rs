//! The Factory's Messages and Inboxes, kept by the same store as the rest of its state: each change is written with its Event in one
//! transaction, and the rules that decide it are those of [`jidoka_domain::message`].

use crate::{Error, Inbox, Kind, Message, MessageId, Replied, Replier, Sender, State};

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

    /// A Notice, delivered to the Project's human Inbox: it needs no reply.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn send_notice(&self, project: &str, body: &str, at: i64) -> Result<MessageId, Error>;

    /// The Coordinator passes a Decision request it cannot resolve to the human Inbox: the Escalation that attaches it.
    ///
    /// # Errors
    /// [`Error::Message`] when the rules refuse, [`Error::Storage`] when the database fails.
    fn escalate(&self, id: MessageId, body: &str, at: i64) -> Result<MessageId, Error>;

    /// Reply to a Message: the first reply closes it, and what goes with it.
    ///
    /// # Errors
    /// [`Error::Message`] when the rules refuse, [`Error::Storage`] when the database fails.
    fn reply(&self, id: MessageId, by: Replier, body: &str, at: i64) -> Result<Replied, Error>;

    /// A Message, `None` when there is none of that number.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn message(&self, id: MessageId) -> Result<Option<Message>, Error>;

    /// The Messages of an Inbox of a Project after a number, in order, up to `limit`: those that await a reply only, or all of them.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn inbox(
        &self,
        project: &str,
        inbox: &Inbox,
        awaiting_only: bool,
        after: MessageId,
        limit: u32,
    ) -> Result<Vec<(MessageId, Message)>, Error>;
}

/// A Message as a table keeps it: only text, numbers and flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// `request`, `escalation`, `handoff`, `notice` or `reply`.
    pub kind: String,
    /// The Project.
    pub project: String,
    /// `coordinator`, `human` or `agent`.
    pub inbox: String,
    /// The issue of an Agent's Inbox.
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
    /// What it says.
    pub body: String,
    /// Whether it awaits a reply.
    pub open: bool,
    /// `coordinator` or `person`, once it has a reply.
    pub by: Option<String>,
    /// The reply.
    pub reply: Option<String>,
}

impl From<&Message> for Row {
    fn from(message: &Message) -> Self {
        let kind = match message.kind {
            Kind::DecisionRequest => "request",
            Kind::Escalation => "escalation",
            Kind::Handoff => "handoff",
            Kind::Notice => "notice",
            Kind::Reply => "reply",
        };
        let (inbox, inbox_issue, inbox_role) = match &message.inbox {
            Inbox::Coordinator => ("coordinator", None, None),
            Inbox::Human => ("human", None, None),
            Inbox::Agent { issue, role } => ("agent", Some(issue.clone()), Some(role.clone())),
        };
        let (from, from_issue, from_role) = match &message.from {
            None => (None, None, None),
            Some(Sender::Machine) => (Some("machine"), None, None),
            Some(Sender::Agent { issue, role }) => {
                (Some("agent"), Some(issue.clone()), Some(role.clone()))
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
            body: message.body.clone(),
            open,
            by: by.map(str::to_owned),
            reply,
        }
    }
}

impl TryFrom<Row> for Message {
    type Error = String;

    fn try_from(row: Row) -> Result<Self, String> {
        let kind = match row.kind.as_str() {
            "request" => Kind::DecisionRequest,
            "escalation" => Kind::Escalation,
            "handoff" => Kind::Handoff,
            "notice" => Kind::Notice,
            "reply" => Kind::Reply,
            other => return Err(format!("a Message of kind {other:?}")),
        };
        let inbox = match (row.inbox.as_str(), row.inbox_issue, row.inbox_role) {
            ("coordinator", None, None) => Inbox::Coordinator,
            ("human", None, None) => Inbox::Human,
            ("agent", Some(issue), Some(role)) => Inbox::Agent { issue, role },
            (other, _, _) => return Err(format!("a Message in the Inbox {other:?}")),
        };
        let from = match (row.from.as_deref(), row.from_issue, row.from_role) {
            (None, None, None) => None,
            (Some("machine"), None, None) => Some(Sender::Machine),
            (Some("agent"), Some(issue), Some(role)) => Some(Sender::Agent { issue, role }),
            (other, _, _) => return Err(format!("a Message from {other:?}")),
        };
        let state = match (row.open, row.by.as_deref(), row.reply) {
            (true, None, None) => State::Open,
            (false, None, None) => State::Closed(None),
            (false, Some("coordinator"), Some(text)) => {
                State::Closed(Some((Replier::Coordinator, text)))
            }
            (false, Some("person"), Some(text)) => State::Closed(Some((Replier::Person, text))),
            _ => return Err("a Message in a state that is not one".to_owned()),
        };
        Ok(Self {
            kind,
            project: row.project,
            inbox,
            from,
            refers: row.refers.map(MessageId),
            body: row.body,
            state,
        })
    }
}
