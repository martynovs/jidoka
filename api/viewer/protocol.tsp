import "@typespec/openapi";
import "../protocol/main.tsp";

@@TypeSpec.OpenAPI.info(Jidoka.Link, #{ title: "Outpost Link (irpc)" });
@@doc(Jidoka.Link, "These are irpc calls over iroh, not HTTP endpoints. Only the Outpost initiates calls. The Factory identifies it by its endpoint id. Before registration it can only redeem an Enrolment code.");
