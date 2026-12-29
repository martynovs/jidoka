//! Who a User is and what they may do ([access](../../../docs/access.md), [ADR 0012](../../../docs/adr/0012-people-authenticate-with-passkeys-and-the-factory-approves-each-manager.md)):
//! the invitation bound to a Forge account at the first sign-in, the passkeys that take over from it, the drop that reopens it, and the
//! Access a User has in a Project. It decides; checking a Forge's answer or a passkey's signature is the shell's, which hands this the result.

mod login;
mod passkey;
mod pending;
mod rules;
mod signin;

pub use login::{
    Attempt, ForgeLogin, LoginFailure, forge_endpoint, forge_identity_endpoint, github_api,
};
pub use passkey::{Asserted, Ceremony, PasskeyFailure, Passkeys, Registered};
pub use pending::{Pending, PendingBook, PendingId, Refusal as PendingRefusal};
pub use rules::*;
pub use signin::{
    Lifetime, Method, Refusal as SignInRefusal, SignIn, SignInBook, SignInId, passkeys_dropped,
};
