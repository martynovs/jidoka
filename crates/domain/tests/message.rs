//! Messages and Inboxes of `jidoka_domain::message`, case by case.

use jidoka_domain::message::{
    Book, Inbox, Kind, MessageId, Refusal, Replied, Replier, Sender, State,
};

fn agent() -> Sender {
    Sender::Agent {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    }
}

#[test]
fn resolving_an_input_cannot_close_a_handoff_or_resolve_the_same_copy_twice() {
    let mut book = Book::default();
    let input = book.input("p", Inbox::Human, "review this");
    let handoff = book.hand_off("p", "deploy this");
    assert_eq!(book.resolve_input(handoff), Err(Refusal::NotOpen));
    assert_eq!(book.messages()[&handoff].state, State::Open);
    assert_eq!(book.resolve_input(input), Ok(()));
    assert_eq!(book.resolve_input(input), Err(Refusal::NotOpen));
    assert_eq!(
        book.resolve_input(book.next_id()),
        Err(Refusal::NoSuchMessage)
    );
}

#[test]
fn a_decision_request_goes_to_the_coordinator_and_its_first_reply_closes_it() {
    let mut book = Book::default();
    let id = book.request("p", Sender::Machine, "run the UI review?");
    let message = &book.messages()[&id];
    assert_eq!(
        (message.kind, &message.inbox),
        (Kind::DecisionRequest, &Inbox::Coordinator)
    );
    assert_eq!(message.state, State::Open);

    let replied = book.reply(id, Replier::Coordinator, "run").unwrap();
    assert_eq!(
        replied,
        Replied {
            closed: vec![id],
            delivered: None
        },
        "a machine's request has no Agent to deliver to"
    );
    assert_eq!(
        book.messages()[&id].state,
        State::Closed(Some((Replier::Coordinator, "run".to_owned())))
    );
    assert_eq!(
        book.reply(id, Replier::Person, "not"),
        Err(Refusal::NotOpen),
        "the first reply closes it"
    );
}

#[test]
fn the_answer_to_an_agents_request_is_delivered_to_its_inbox() {
    let mut book = Book::default();
    let id = book.request("p", agent(), "which of the two?");
    let replied = book.reply(id, Replier::Coordinator, "the first").unwrap();
    let delivered = replied.delivered.unwrap();
    let reply = &book.messages()[&delivered];
    assert_eq!(reply.kind, Kind::Reply);
    assert_eq!(
        reply.inbox,
        Inbox::Agent {
            issue: "p#1".to_owned(),
            role: "developer".to_owned()
        }
    );
    assert_eq!((reply.refers, reply.body.as_str()), (Some(id), "the first"));
    assert_eq!(reply.state, State::Closed(None), "it needs no answer");
    assert_eq!(
        book.reply(delivered, Replier::Person, "thanks"),
        Err(Refusal::NotOpen)
    );
}

#[test]
fn an_escalation_attaches_the_request_and_a_persons_reply_to_either_closes_both() {
    for via_escalation in [true, false] {
        let mut book = Book::default();
        let request = book.request("p", agent(), "unsure");
        let escalation = book.escalate(request, "needs a person").unwrap();
        let message = &book.messages()[&escalation];
        assert_eq!(
            (message.kind, &message.inbox, message.refers),
            (Kind::Escalation, &Inbox::Human, Some(request))
        );
        assert_eq!(
            book.escalate(request, "again"),
            Err(Refusal::AlreadyEscalated)
        );
        assert_eq!(
            book.reply(request, Replier::Coordinator, "after all"),
            Err(Refusal::NotYours),
            "the question is with a person now"
        );
        assert_eq!(
            book.reply(escalation, Replier::Coordinator, "no"),
            Err(Refusal::NotYours)
        );

        let target = if via_escalation { escalation } else { request };
        let replied = book.reply(target, Replier::Person, "go on").unwrap();
        assert_eq!(replied.closed.first(), Some(&target));
        assert_eq!(replied.closed.len(), 2);
        for closed in [request, escalation] {
            assert_eq!(
                book.messages()[&closed].state,
                State::Closed(Some((Replier::Person, "go on".to_owned())))
            );
        }
        assert!(
            replied.delivered.is_some(),
            "the Agent that asked is answered"
        );
    }
}

#[test]
fn only_an_open_decision_request_is_escalated() {
    let mut book = Book::default();
    assert_eq!(
        book.escalate(MessageId(9), "x"),
        Err(Refusal::NoSuchMessage)
    );
    let handoff = book.hand_off("p", "look at the UI");
    assert_eq!(book.escalate(handoff, "x"), Err(Refusal::NotARequest));
    let request = book.request("p", Sender::Machine, "q");
    book.reply(request, Replier::Coordinator, "a").unwrap();
    assert_eq!(book.escalate(request, "x"), Err(Refusal::NotOpen));
}

#[test]
fn a_handoff_is_answered_by_a_person_and_a_notice_needs_no_answer() {
    let mut book = Book::default();
    let handoff = book.hand_off("p", "is the UI acceptable?");
    assert_eq!(book.messages()[&handoff].inbox, Inbox::Human);
    assert_eq!(
        book.reply(handoff, Replier::Coordinator, "yes"),
        Err(Refusal::NotYours)
    );
    assert_eq!(
        book.reply(MessageId(99), Replier::Person, "yes"),
        Err(Refusal::NoSuchMessage)
    );
    let replied = book.reply(handoff, Replier::Person, "yes").unwrap();
    assert_eq!(replied.closed, [handoff]);

    let notice = book.notice("p", "dropped the duplicate");
    assert_eq!(book.messages()[&notice].state, State::Closed(None));
    assert_eq!(
        book.reply(notice, Replier::Person, "ok"),
        Err(Refusal::NotOpen)
    );
}

#[test]
fn a_book_that_was_stored_goes_on_where_it_stood() {
    let mut book = Book::default();
    book.request("p", Sender::Machine, "q");
    let restored = Book::restore(book.messages().clone(), book.next_id());
    assert_eq!(restored, book);
    let mut restored = restored;
    assert_eq!(restored.hand_off("p", "h"), MessageId(2));
}

#[test]
fn an_alert_needs_no_answer_and_hides_with_its_failure() {
    use jidoka_domain::failure::FailureId;

    let mut book = Book::default();
    let outpost = book.alert(
        None,
        Inbox::Outpost("o1".to_owned()),
        FailureId(1),
        "o1 is out of disk",
    );
    let coordinator = book.alert(Some("p"), Inbox::Coordinator, FailureId(1), "informs");
    let other = book.alert(Some("p"), Inbox::Human, FailureId(2), "another fault");
    let message = &book.messages()[&outpost];
    assert_eq!(
        (message.kind, message.project.as_deref()),
        (Kind::Alert, None)
    );
    assert_eq!(message.state, State::Closed(None));
    assert!(!message.hidden);
    assert_eq!(
        book.reply(coordinator, Replier::Person, "ok"),
        Err(Refusal::NotOpen)
    );

    assert_eq!(book.hide_alerts(FailureId(1)), [outpost, coordinator]);
    assert!(book.messages()[&outpost].hidden && book.messages()[&coordinator].hidden);
    assert!(
        !book.messages()[&other].hidden,
        "another Failure's Alert stays"
    );
    assert_eq!(book.hide_alerts(FailureId(1)), [], "hidden once");
}

#[test]
fn follow_up_replies_keep_open_and_head_bound_handoff_rejects_stale_head() {
    let mut book = Book::default();
    let request = book.request("p", Sender::Machine, "q");
    assert_eq!(
        book.follow_up(request, "clarify"),
        Err(Refusal::NotFollowUpable)
    );
    assert_eq!(
        book.follow_up(MessageId(99), "missing"),
        Err(Refusal::NoSuchMessage)
    );
    let escalation = book.escalate(request, "needs person").unwrap();
    book.follow_up(escalation, "what about X?").unwrap();
    assert_eq!(book.follow_ups(escalation), ["what about X?"]);
    assert_eq!(book.messages()[&escalation].state, State::Open);

    let handoff = book.hand_off_for_head("p", "abc123", "approve guarded path");
    assert_eq!(book.head_of(handoff), Some("abc123"));
    book.follow_up(handoff, "check diff").unwrap();
    assert_eq!(book.follow_ups(handoff), ["check diff"]);
    assert_eq!(
        book.decide(handoff, Replier::Person, Some("def456"), "approve"),
        Err(Refusal::StaleHead)
    );
    assert_eq!(book.messages()[&handoff].state, State::Open);
    let closed = book
        .decide(handoff, Replier::Person, Some("abc123"), "approve")
        .unwrap();
    assert_eq!(closed.closed, [handoff]);
    assert_eq!(book.follow_up(handoff, "late"), Err(Refusal::NotOpen));
}
