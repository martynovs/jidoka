import "@typespec/http";

using Http;

/**
 * The API of the web UI and of a Manager on another machine: the only HTTP the Factory serves. What each operation means is in `docs/`;
 * this file says what crosses.
 */
@service(#{ title: "Jidoka" })
namespace Jidoka.Api;

/** The Factory's id of an Outpost: its endpoint id as text. */
@minLength(1)
@maxLength(128)
scalar OutpostId extends string;

/** A position in a stream of records. */
scalar Seq extends int64;

/** That the Factory answers. */
model Health {
  status: "ok";
}

/** An Outpost registered with the Factory, and how far its Events are held. */
model Outpost {
  id: OutpostId;

  /** The sequence number of the last Event held without a gap; 0 before the first. */
  held: Seq;
}

/** A Command the Factory decided: the start of a Worker for an issue and Role. */
model CommandView {
  /** Its id, which is its place in the stream of Commands. */
  id: Seq;

  issue: string;
  role: string;
  worker: string;
}

/** A recorded change, as the Factory shows it. */
model EventView {
  seq: Seq;

  /** When it happened, in milliseconds since the epoch. */
  at: int64;

  kind: string;

  /** The details as JSON text. */
  body: string;
}

/** Whether the Factory is up. */
@route("/api/health")
@get
op health(): Health;

/** The Outposts registered with the Factory. */
@route("/api/outposts")
@get
op listOutposts(): Outpost[];

/** The Commands decided, in order. */
@route("/api/commands")
@get
op listCommands(): CommandView[];

/** The Events of an Outpost that the Factory holds, after a cursor. */
@route("/api/outposts/{id}/events")
@get
op listOutpostEvents(@path id: OutpostId, @query after?: Seq = 0): EventView[] | OutpostNotFound;

/** There is no such Outpost. */
@error
model OutpostNotFound {
  @statusCode _: 404;
  message: string;
}

/** A Message as the Factory shows it. */
model MessageView {
  id: Seq;

  /** `request`, `escalation`, `handoff`, `notice`, `reply` or `alert`. */
  kind: string;

  /** The Project it belongs to; none for an Outpost's. */
  project?: string;

  /** What it says. */
  body: string;

  /** The Message it is about. */
  refers?: Seq;

  /** The Failure an Alert is about. */
  failure?: Seq;

  /** Whether it awaits a reply. */
  open: boolean;

  /** Who replied, `coordinator` or `person`, once someone did. */
  repliedBy?: string;

  /** The reply. */
  reply?: string;
}

/** A Failure as the Factory shows it. */
model FailureView {
  id: Seq;

  /** The kind of fault. */
  kind: string;

  /** What it is a fault of: `host`, `outpost`, `forge`, `worker` or `coordinator`. */
  thing: string;

  /** The subject's name. */
  name: string;

  /** The Project that sees it, when only one does. */
  seenBy?: string;

  /** How many Events reported it. */
  events: int64;

  /** `open`, `cleared`, `replaced` or `closed`. */
  standing: string;
}

/** What a person says in reply to a Message. */
model Reply {
  body: string;
}

/** The Messages a reply closed, and the Reply it delivered to an Agent. */
model Replied {
  /** The Messages it closed, the one replied to first. */
  closed: Seq[];

  /** The Message delivered to the Agent that asked, when an Agent did. */
  delivered?: Seq;
}

/** The request names no signed-in User. */
@error
model NotSignedIn {
  @statusCode _: 401;
  message: string;
}

/** The signed-in User has not the Access that this needs. */
@error
model Forbidden {
  @statusCode _: 403;
  message: string;
}

/** There is no such Message. */
@error
model MessageNotFound {
  @statusCode _: 404;
  message: string;
}

/** The Message cannot be replied to by this: it awaits no reply, or it is not the User's to answer. */
@error
model MessageRefused {
  @statusCode _: 409;
  message: string;
}

/** The Messages of a Project's `human` or `coordinator` Inbox, after a cursor; for a User with read Access to the Project. */
@route("/api/projects/{project}/inboxes/{inbox}/messages")
@get
op listInbox(
  @path project: string,
  @path inbox: string,
  @query after?: Seq = 0,
  @query open?: boolean = false,
): MessageView[] | NotSignedIn | Forbidden;

/** The Messages of an Outpost's Inbox, after a cursor; for its owner and the Factory admins. */
@route("/api/outposts/{id}/inbox/messages")
@get
op listOutpostInbox(@path id: OutpostId, @query after?: Seq = 0): MessageView[] | NotSignedIn | Forbidden;

/** The Failures that a Project's Inboxes were told of, after a cursor; for a User with read Access to the Project. */
@route("/api/projects/{project}/failures")
@get
op listFailures(
  @path project: string,
  @query after?: Seq = 0,
  @query open?: boolean = true,
): FailureView[] | NotSignedIn | Forbidden;

/** A person replies to a Message: the first reply closes it. For a User with write Access to the Message's Project. */
@route("/api/messages/{id}/reply")
@post
op replyToMessage(@path id: Seq, @body reply: Reply): Replied | NotSignedIn | Forbidden | MessageNotFound | MessageRefused;
