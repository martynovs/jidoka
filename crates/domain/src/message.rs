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
    /// A comment from a User with write Access on the Forge, delivered to the active Role's Inbox (or human/Coordinator Inboxes).
    Input,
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
    /// It was replied to, by whom and with what, or no reply is needed.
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
    /// Follow-up replies apply only to open Escalations and Handoffs.
    NotFollowUpable,
    /// The Handoff was bound to an older branch head commit.
    StaleHead,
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
    follow_ups: BTreeMap<MessageId, Vec<String>>,
    heads: BTreeMap<MessageId, String>,
    next: u64,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            messages: BTreeMap::new(),
            follow_ups: BTreeMap::new(),
            heads: BTreeMap::new(),
            next: 1,
        }
    }
}

impl Book {
    /// The Book as it was stored: the Messages and the number the next one gets.
    #[must_use]
    pub fn restore(messages: BTreeMap<MessageId, Message>, next: MessageId) -> Self {
        Self::restore_with_state(messages, BTreeMap::new(), BTreeMap::new(), next)
    }

    /// Restore a Book together with persisted head bindings and follow-up replies.
    #[must_use]
    pub fn restore_with_state(
        messages: BTreeMap<MessageId, Message>,
        heads: BTreeMap<MessageId, String>,
        follow_ups: BTreeMap<MessageId, Vec<String>>,
        next: MessageId,
    ) -> Self {
        Self {
            messages,
            follow_ups,
            heads,
            next: next.0,
        }
    }

    /// All head commit bindings held by the Book.
    #[must_use]
    pub const fn heads(&self) -> &BTreeMap<MessageId, String> {
        &self.heads
    }

    /// All follow-up replies held by the Book.
    #[must_use]
    pub const fn all_follow_ups(&self) -> &BTreeMap<MessageId, Vec<String>> {
        &self.follow_ups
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

    /// A Handoff bound to a specific branch head commit.
    pub fn hand_off_for_head(&mut self, project: &str, head: &str, body: &str) -> MessageId {
        let id = self.hand_off(project, body);
        self.heads.insert(id, head.to_owned());
        id
    }

    /// The branch head commit a Handoff is bound to, if any.
    #[must_use]
    pub fn head_of(&self, id: MessageId) -> Option<&str> {
        self.heads.get(&id).map(String::as_str)
    }

    /// Follow-up replies recorded on an Escalation or Handoff.
    #[must_use]
    pub fn follow_ups(&self, id: MessageId) -> &[String] {
        self.follow_ups.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Record a follow-up reply on an open Escalation or Handoff without closing it.
    ///
    /// # Errors
    /// [`Refusal::NoSuchMessage`], [`Refusal::NotOpen`], or [`Refusal::NotFollowUpable`].
    pub fn follow_up(&mut self, id: MessageId, body: &str) -> Result<(), Refusal> {
        let message = self.messages.get(&id).ok_or(Refusal::NoSuchMessage)?;
        if message.state != State::Open {
            return Err(Refusal::NotOpen);
        }
        if !matches!(message.kind, Kind::Escalation | Kind::Handoff) {
            return Err(Refusal::NotFollowUpable);
        }
        self.follow_ups.entry(id).or_default().push(body.to_owned());
        Ok(())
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

    /// An Input from a User with write Access on the Forge, delivered to `inbox`.
    pub fn input(&mut self, project: &str, inbox: Inbox, body: &str) -> MessageId {
        self.add(Message {
            kind: Kind::Input,
            project: Some(project.to_owned()),
            inbox,
            from: None,
            refers: None,
            failure: None,
            hidden: false,
            body: body.to_owned(),
            state: State::Open,
        })
    }

    /// Mark a copy of an Input resolved by an explicit User or Manager action.
    ///
    /// # Errors
    /// [`Refusal::NoSuchMessage`] or [`Refusal::NotOpen`] if `id` is not an open Input.
    pub fn resolve_input(&mut self, id: MessageId) -> Result<(), Refusal> {
        let message = self.messages.get_mut(&id).ok_or(Refusal::NoSuchMessage)?;
        if message.kind != Kind::Input || message.state != State::Open {
            return Err(Refusal::NotOpen);
        }
        message.state = State::Closed(Some((Replier::Person, "Resolved in Factory".to_owned())));
        Ok(())
    }

    /// A standalone Reply delivered directly to an Agent's Inbox (e.g. a refused `done` naming missing Evidence).
    pub fn send_reply(&mut self, project: &str, issue: &str, role: &str, body: &str) -> MessageId {
        self.add(Message {
            kind: Kind::Reply,
            project: Some(project.to_owned()),
            inbox: Inbox::Agent {
                issue: issue.to_owned(),
                role: role.to_owned(),
            },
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

    /// Close an obsolete Decision request from the Factory and its Escalation without a reply.
    /// Returns whether an open request was closed.
    pub fn supersede_machine_request(&mut self, id: MessageId) -> bool {
        let escalation = self.escalation_of(id);
        let Some(request) = self.messages.get_mut(&id) else {
            return false;
        };
        if request.kind != Kind::DecisionRequest
            || request.from != Some(Sender::Machine)
            || request.state != State::Open
        {
            return false;
        }
        request.state = State::Closed(None);
        if let Some(escalation) = escalation.and_then(|id| self.messages.get_mut(&id))
            && escalation.state == State::Open
        {
            escalation.state = State::Closed(None);
        }
        true
    }

    /// Reply to a Message: closes it when no branch head binding applies.
    ///
    /// # Errors
    /// [`Refusal::NoSuchMessage`], [`Refusal::NotOpen`], or [`Refusal::NotYours`]: a person answering a Decision request that the Coordinator has
    /// not escalated.
    pub fn reply(&mut self, id: MessageId, by: Replier, body: &str) -> Result<Replied, Refusal> {
        self.decide(id, by, None, body)
    }

    /// Explicit decision action on a Message: closes it, refusing if a head-bound Handoff does not match `current_head`.
    ///
    /// # Errors
    /// [`Refusal::NoSuchMessage`], [`Refusal::NotOpen`], [`Refusal::NotYours`], or [`Refusal::StaleHead`].
    pub fn decide(
        &mut self,
        id: MessageId,
        by: Replier,
        current_head: Option<&str>,
        body: &str,
    ) -> Result<Replied, Refusal> {
        let message = self.messages.get(&id).ok_or(Refusal::NoSuchMessage)?;
        if message.state != State::Open {
            return Err(Refusal::NotOpen);
        }
        if let Some(bound) = self.heads.get(&id)
            && current_head != Some(bound.as_str())
        {
            return Err(Refusal::StaleHead);
        }
        let (request, escalation) = match message.kind {
            Kind::DecisionRequest => (Some(id), self.escalation_of(id)),
            Kind::Escalation => (message.refers, Some(id)),
            Kind::Handoff => (None, None),
            Kind::Notice | Kind::Reply | Kind::Alert | Kind::Input => return Err(Refusal::NotOpen),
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
