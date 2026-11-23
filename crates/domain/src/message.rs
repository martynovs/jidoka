//! Messages and the Inboxes they are delivered to ([events](../../../docs/events.md#who-handles)): a Decision request goes to the Project's
//! Coordinator, which answers it or escalates it to the human Inbox, and the first reply closes a Message.

use std::collections::BTreeMap;

use crate::failure::FailureId;

/// A Message's number in its [`Book`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MessageId(pub u64);

/// What a Message is, so that the UI can show it and a Manager can understand it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something cannot move forward without a decision or data: it goes to the Coordinator.
    DecisionRequest,
    /// The Coordinator could not resolve a Decision request and passes it to a person: it goes to the human Inbox, referring to the request.
    Escalation,
    /// An Agent hands the work to a person or their Manager: it goes to the human Inbox.
    Handoff,
    /// The Coordinator tells a person a decision that really matters: it needs no answer.
    Notice,
    /// The answer to the Decision request of an Agent, delivered to the Agent's Inbox: it needs no answer.
    Reply,
    /// The Factory tells an Inbox about a Failure: it needs no answer, and it hides when the Failure is resolved, read or not.
    Alert,
}

/// Where a Message is delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbox {
    /// A Project's Coordinator.
    Coordinator,
    /// A Project's people.
    Human,
    /// An Outpost's owner and the Factory's admins, for the faults of its Hosts and of itself.
    Outpost(String),
    /// An Agent, by the issue and Role it works on.
    Agent {
        /// The Factory's id of the issue.
        issue: String,
        /// The Role.
        role: String,
    },
}

/// Who sent a Decision request, which decides what its answer does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sender {
    /// An Agent: its answer is delivered to its Inbox.
    Agent {
        /// The Factory's id of the issue.
        issue: String,
        /// The Role.
        role: String,
    },
    /// The Outpost or the Factory: there is no Agent to deliver to, and the answer is an action on the Factory.
    Machine,
    /// The Factory, asking whether an optional Step of an issue's Course runs: the decision is the answer, and acts on the Course.
    Step {
        /// The Factory's id of the issue.
        issue: String,
        /// The Step.
        step: String,
    },
}

/// Who replies to a Message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replier {
    /// The Project's Coordinator.
    Coordinator,
    /// A person with write Access, or their Manager.
    Person,
}

/// Whether a Message awaits a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// It awaits one.
    Open,
    /// It was replied to, by whom, and with what; or it needs no reply and is never open.
    Closed(Option<(Replier, String)>),
}

/// A Message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Its type.
    pub kind: Kind,
    /// The Project it belongs to, for the one who reads an Inbox; none for what belongs to no Project, as an Outpost's Inbox.
    pub project: Option<String>,
    /// Where it is delivered.
    pub inbox: Inbox,
    /// Who sent a Decision request.
    pub from: Option<Sender>,
    /// The Message it is about: an Escalation's Decision request, a Reply's.
    pub refers: Option<MessageId>,
    /// The Failure an Alert is about.
    pub failure: Option<FailureId>,
    /// Whether it is hidden: an Alert of a Failure that is resolved is.
    pub hidden: bool,
    /// What it says.
    pub body: String,
    /// Whether it awaits a reply.
    pub state: State,
}

/// Why a Book refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// There is no such Message.
    NoSuchMessage,
    /// The Message needs no reply or has one: the first reply closes it.
    NotOpen,
    /// This one may not reply to it: the Coordinator answers Decision requests only, and not one it escalated.
    NotYours,
    /// Only a Decision request is escalated.
    NotARequest,
    /// The Decision request was escalated already.
    AlreadyEscalated,
}

/// What a reply did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replied {
    /// The Messages it closed, the one replied to first: replying to an Escalation closes the request too, and the other way round.
    pub closed: Vec<MessageId>,
    /// The Reply delivered to an Agent's Inbox, when a Decision request that an Agent sent was answered.
    pub delivered: Option<MessageId>,
}

/// The Messages of a Factory and the rules that move them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    messages: BTreeMap<MessageId, Message>,
    next: u64,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            messages: BTreeMap::new(),
            next: 1,
        }
    }
}

impl Book {
    /// The Book as it was stored: the Messages and the number the next one gets.
    #[must_use]
    pub fn restore(messages: BTreeMap<MessageId, Message>, next: MessageId) -> Self {
        Self {
            messages,
            next: next.0,
        }
    }

    /// Every Message.
    #[must_use]
    pub fn messages(&self) -> &BTreeMap<MessageId, Message> {
        &self.messages
    }

    /// The number the next Message gets.
    #[must_use]
    pub fn next_id(&self) -> MessageId {
        MessageId(self.next)
    }

    /// A Decision request, delivered to the Project's Coordinator.
    pub fn request(&mut self, project: &str, from: Sender, body: &str) -> MessageId {
        self.add(Message {
            kind: Kind::DecisionRequest,
            project: Some(project.to_owned()),
            inbox: Inbox::Coordinator,
            from: Some(from),
            refers: None,
            failure: None,
            hidden: false,
            body: body.to_owned(),
            state: State::Open,
        })
    }

    /// A Handoff, delivered to the Project's human Inbox.
    pub fn hand_off(&mut self, project: &str, body: &str) -> MessageId {
        self.add(Message {
            kind: Kind::Handoff,
            project: Some(project.to_owned()),
            inbox: Inbox::Human,
            from: None,
            refers: None,
            failure: None,
            hidden: false,
            body: body.to_owned(),
            state: State::Open,
        })
    }

    /// A Notice, delivered to the Project's human Inbox: nothing awaits a reply to it.
    pub fn notice(&mut self, project: &str, body: &str) -> MessageId {
        self.add(Message {
            kind: Kind::Notice,
            project: Some(project.to_owned()),
            inbox: Inbox::Human,
            from: None,
            refers: None,
            failure: None,
            hidden: false,
            body: body.to_owned(),
            state: State::Closed(None),
        })
    }

    /// An Alert of a Failure, delivered to an Inbox: nothing awaits a reply to it.
    pub fn alert(
        &mut self,
        project: Option<&str>,
        inbox: Inbox,
        failure: FailureId,
        body: &str,
    ) -> MessageId {
        self.add(Message {
            kind: Kind::Alert,
            project: project.map(str::to_owned),
            inbox,
            from: None,
            refers: None,
            failure: Some(failure),
            hidden: false,
            body: body.to_owned(),
            state: State::Closed(None),
        })
    }

    /// The Failure is resolved: its Alerts hide, read or not. Returns those that were not hidden already.
    pub fn hide_alerts(&mut self, failure: FailureId) -> Vec<MessageId> {
        let mut hidden = Vec::new();
        for (id, message) in &mut self.messages {
            if message.failure == Some(failure) && !message.hidden {
                message.hidden = true;
                hidden.push(*id);
            }
        }
        hidden
    }

    /// The Coordinator passes a Decision request it cannot resolve to the human Inbox, with the request attached.
    ///
    /// # Errors
    /// [`Refusal::NoSuchMessage`], [`Refusal::NotARequest`], [`Refusal::NotOpen`] when it has a reply, or [`Refusal::AlreadyEscalated`].
    pub fn escalate(&mut self, id: MessageId, body: &str) -> Result<MessageId, Refusal> {
        let request = self.messages.get(&id).ok_or(Refusal::NoSuchMessage)?;
        if request.kind != Kind::DecisionRequest {
            return Err(Refusal::NotARequest);
        }
        if request.state != State::Open {
            return Err(Refusal::NotOpen);
        }
        if self.escalation_of(id).is_some() {
            return Err(Refusal::AlreadyEscalated);
        }
        let project = request.project.clone();
        Ok(self.add(Message {
            kind: Kind::Escalation,
            project,
            inbox: Inbox::Human,
            from: None,
            refers: Some(id),
            failure: None,
            hidden: false,
            body: body.to_owned(),
            state: State::Open,
        }))
    }

    /// Reply to a Message: the first reply closes it. A reply to an Escalation answers the request it attaches, and a person's reply to an
    /// escalated request answers the Escalation too. The answer to a Decision request that an Agent sent is delivered to the Agent's Inbox.
    ///
    /// # Errors
    /// [`Refusal::NoSuchMessage`], [`Refusal::NotOpen`], or [`Refusal::NotYours`]: a person answering a Decision request that the Coordinator has
    /// not escalated.
    pub fn reply(&mut self, id: MessageId, by: Replier, body: &str) -> Result<Replied, Refusal> {
        let message = self.messages.get(&id).ok_or(Refusal::NoSuchMessage)?;
        if message.state != State::Open {
            return Err(Refusal::NotOpen);
        }
        let (request, escalation) = match message.kind {
            Kind::DecisionRequest => (Some(id), self.escalation_of(id)),
            Kind::Escalation => (message.refers, Some(id)),
            Kind::Handoff => (None, None),
            Kind::Notice | Kind::Reply | Kind::Alert => return Err(Refusal::NotOpen),
        };
        // The Coordinator answers a request that it has not escalated and nothing else; a person answers what was passed to them, a Handoff and
        // an Escalation, and a request only after it was escalated.
        let is_request = message.kind == Kind::DecisionRequest;
        let allowed = match by {
            Replier::Coordinator => is_request && escalation.is_none(),
            Replier::Person => !is_request || escalation.is_some(),
        };
        if !allowed {
            return Err(Refusal::NotYours);
        }
        let mut closed = vec![id];
        closed.extend(
            request
                .into_iter()
                .chain(escalation)
                .filter(|other| *other != id),
        );
        for closing in &closed {
            if let Some(message) = self.messages.get_mut(closing) {
                message.state = State::Closed(Some((by, body.to_owned())));
            }
        }
        let delivered = request.and_then(|request| self.deliver(request, body));
        Ok(Replied { closed, delivered })
    }

    fn escalation_of(&self, request: MessageId) -> Option<MessageId> {
        self.messages
            .iter()
            .find(|(_, message)| {
                message.kind == Kind::Escalation && message.refers == Some(request)
            })
            .map(|(id, _)| *id)
    }

    /// The Reply to a Decision request that an Agent sent, in the Agent's Inbox.
    fn deliver(&mut self, request: MessageId, body: &str) -> Option<MessageId> {
        let asked = self.messages.get(&request)?;
        let Some(Sender::Agent { issue, role }) = asked.from.clone() else {
            return None;
        };
        let project = asked.project.clone();
        Some(self.add(Message {
            kind: Kind::Reply,
            project,
            inbox: Inbox::Agent { issue, role },
            from: None,
            refers: Some(request),
            failure: None,
            hidden: false,
            body: body.to_owned(),
            state: State::Closed(None),
        }))
    }

    fn add(&mut self, message: Message) -> MessageId {
        let id = MessageId(self.next);
        self.next += 1;
        self.messages.insert(id, message);
        id
    }
}
