//! Verify Outpost CLI `redeem_enrolment` handles success, `AlreadyRegistered`, and refusals.

use std::future::{Future, ready};

use jidoka_outpost_cli::app::redeem_enrolment;
use jidoka_protocol::client::Error as LinkError;
use jidoka_protocol::client::jidoka_link::{
    Api, advertise, answer_request, ask_for_manager, claim, decide_step, enrol, escalate_request,
    manager_decide, manager_inbox, manager_reply, offer_forge_key, read_brief, read_commands,
    read_held, read_mirror_route, read_replies, read_requests, read_superseded, report_events,
    send_notice, take_manager_token, write_guarded_handoff_decision, write_input_resolution,
};
use jidoka_protocol::types as wire;

struct StubLink(Option<wire::EnrolRefusal>);

impl Api for StubLink {
    fn read_agent_pins(
        &self,
        _: jidoka_protocol::client::jidoka_link::read_agent_pins::Request,
    ) -> impl Future<
        Output = Result<
            wire::AgentPins,
            jidoka_protocol::client::jidoka_link::read_agent_pins::Error,
        >,
    > + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }

    fn prepare_worker(
        &self,
        _: jidoka_protocol::client::jidoka_link::prepare_worker::Request,
    ) -> impl Future<
        Output = Result<
            wire::PreparationDecision,
            jidoka_protocol::client::jidoka_link::prepare_worker::Error,
        >,
    > + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }

    fn enrol(
        &self,
        _: enrol::Request,
    ) -> impl Future<Output = Result<enrol::Answer, enrol::Error>> + Send {
        let res = match self.0.clone() {
            None => Ok(wire::EnrolAnswer {
                outpost: "a".repeat(64),
            }),
            Some(reason) => Err(LinkError::Refused(enrol::Refusal::Status409(wire::Anon4 {
                reason,
            }))),
        };
        ready(res)
    }
    fn read_commands(
        &self,
        _: read_commands::Request,
    ) -> impl Future<Output = Result<read_commands::Answer, read_commands::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn claim(
        &self,
        _: claim::Request,
    ) -> impl Future<Output = Result<claim::Answer, claim::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn report_events(
        &self,
        _: report_events::Request,
    ) -> impl Future<Output = Result<report_events::Answer, report_events::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn read_held(
        &self,
        _: read_held::Request,
    ) -> impl Future<Output = Result<read_held::Answer, read_held::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn advertise(
        &self,
        _: advertise::Request,
    ) -> impl Future<Output = Result<advertise::Answer, advertise::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn read_brief(
        &self,
        _: read_brief::Request,
    ) -> impl Future<Output = Result<read_brief::Answer, read_brief::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn read_mirror_route(
        &self,
        _: read_mirror_route::Request,
    ) -> impl Future<Output = Result<read_mirror_route::Answer, read_mirror_route::Error>> + Send
    {
        ready(Err(LinkError::Refused(
            read_mirror_route::Refusal::Status404,
        )))
    }
    fn offer_forge_key(
        &self,
        _: offer_forge_key::Request,
    ) -> impl Future<Output = Result<offer_forge_key::Answer, offer_forge_key::Error>> + Send {
        ready(Err(LinkError::Refused(offer_forge_key::Refusal::Status404)))
    }
    fn read_replies(
        &self,
        _: read_replies::Request,
    ) -> impl Future<Output = Result<read_replies::Answer, read_replies::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn read_requests(
        &self,
        _: read_requests::Request,
    ) -> impl Future<Output = Result<read_requests::Answer, read_requests::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn answer_request(
        &self,
        _: answer_request::Request,
    ) -> impl Future<Output = Result<answer_request::Answer, answer_request::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn decide_step(
        &self,
        _: decide_step::Request,
    ) -> impl Future<Output = Result<decide_step::Answer, decide_step::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn escalate_request(
        &self,
        _: escalate_request::Request,
    ) -> impl Future<Output = Result<escalate_request::Answer, escalate_request::Error>> + Send
    {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn send_notice(
        &self,
        _: send_notice::Request,
    ) -> impl Future<Output = Result<send_notice::Answer, send_notice::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn read_superseded(
        &self,
        _: read_superseded::Request,
    ) -> impl Future<Output = Result<read_superseded::Answer, read_superseded::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn ask_for_manager(
        &self,
        _: ask_for_manager::Request,
    ) -> impl Future<Output = Result<ask_for_manager::Answer, ask_for_manager::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn read_pending_update(
        &self,
        _: jidoka_protocol::client::jidoka_link::read_pending_update::Request,
    ) -> impl Future<
        Output = Result<
            jidoka_protocol::client::jidoka_link::read_pending_update::Answer,
            jidoka_protocol::client::jidoka_link::read_pending_update::Error,
        >,
    > + Send {
        ready(Ok(jidoka_protocol::types::UpdateCheck { pending: None }))
    }
    fn report_update_status(
        &self,
        _: jidoka_protocol::client::jidoka_link::report_update_status::Request,
    ) -> impl Future<
        Output = Result<
            jidoka_protocol::client::jidoka_link::report_update_status::Answer,
            jidoka_protocol::client::jidoka_link::report_update_status::Error,
        >,
    > + Send {
        ready(Ok(jidoka_protocol::types::UpdateAck { recorded: true }))
    }
    fn take_manager_token(
        &self,
        _: take_manager_token::Request,
    ) -> impl Future<Output = Result<take_manager_token::Answer, take_manager_token::Error>> + Send
    {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn manager_reply(
        &self,
        _: manager_reply::Request,
    ) -> impl Future<Output = Result<manager_reply::Answer, manager_reply::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn manager_inbox(
        &self,
        _: manager_inbox::Request,
    ) -> impl Future<Output = Result<manager_inbox::Answer, manager_inbox::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn manager_decide(
        &self,
        _: manager_decide::Request,
    ) -> impl Future<Output = Result<manager_decide::Answer, manager_decide::Error>> + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
    fn write_guarded_handoff_decision(
        &self,
        _: write_guarded_handoff_decision::Request,
    ) -> impl Future<
        Output = Result<
            write_guarded_handoff_decision::Answer,
            write_guarded_handoff_decision::Error,
        >,
    > + Send {
        ready(Err(LinkError::Request("unused".to_owned())))
    }

    fn write_input_resolution(
        &self,
        _: write_input_resolution::Request,
    ) -> impl Future<Output = Result<write_input_resolution::Answer, write_input_resolution::Error>> + Send
    {
        ready(Err(LinkError::Request("unused".to_owned())))
    }
}

#[tokio::test]
async fn redeem_enrolment_accepts_ok_and_already_registered_and_fails_on_invalid() {
    redeem_enrolment(
        &StubLink(None),
        "jdk_enrol_00000000000000000000000000000000",
    )
    .await
    .unwrap();
    redeem_enrolment(
        &StubLink(Some(wire::EnrolRefusal::AlreadyRegistered)),
        "jdk_enrol_00000000000000000000000000000000",
    )
    .await
    .unwrap();
    let err = redeem_enrolment(
        &StubLink(Some(wire::EnrolRefusal::Spent)),
        "jdk_enrol_00000000000000000000000000000000",
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("enrolment refused"), "{err}");
}
