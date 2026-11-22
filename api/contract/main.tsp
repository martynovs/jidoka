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
