import "@typespec/openapi";
import "../contract/main.tsp";

using Http;

@@TypeSpec.OpenAPI.info(Jidoka.Api, #{ title: "UI API (HTTP)" });
@@doc(Jidoka.Api, "The browser calls the Factory on its HTTPS origin. A Sign-in identifies the User. Access to a Project is checked for each request.");

/** The Factory sets this Secure, HttpOnly cookie on sign-in. */
model SignIn is ApiKeyAuth<ApiKeyLocation.cookie, "__Host-signin">;

/** Return the cookie set when the browser started this Forge sign-in. */
model SignInAttempt is ApiKeyAuth<ApiKeyLocation.cookie, "__Host-signin-attempt">;

/** Return the cookie set at the start of this passkey ceremony. */
model Ceremony is ApiKeyAuth<ApiKeyLocation.cookie, "__Host-ceremony">;

@@useAuth(Jidoka.Api, SignIn);
@@useAuth(Jidoka.Api.health, NoAuth);
@@useAuth(Jidoka.Api.listForges, NoAuth);
@@useAuth(Jidoka.Api.startSignIn, NoAuth);
@@useAuth(Jidoka.Api.finishSignIn, SignInAttempt);
@@useAuth(Jidoka.Api.startPasskeySignIn, NoAuth);
@@useAuth(Jidoka.Api.finishPasskeySignIn, Ceremony);
@@useAuth(Jidoka.Api.finishPasskeyRegistration, [SignIn, Ceremony]);
@@useAuth(Jidoka.Api.finishManagerApproval, [SignIn, Ceremony]);
