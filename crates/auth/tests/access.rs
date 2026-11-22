//! The rules of `docs/access.md`, case by case.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use jidoka_auth::{Access, Account, Change, Directory, ProjectId, Refusal, UserId};

fn account(forge: &str, id: &str, username: &str) -> Account {
    Account {
        forge: forge.to_owned(),
        id: id.to_owned(),
        username: username.to_owned(),
    }
}

fn project(name: &str) -> ProjectId {
    ProjectId(name.to_owned())
}

/// A directory whose Factory admin `root` has signed in.
fn with_admin() -> (Directory, UserId) {
    let mut directory = Directory::new(&[("gitlab", "root")]);
    let admin = directory
        .forge_sign_in(&account("gitlab", "1", "root"), 0)
        .unwrap();
    (directory, admin)
}

#[test]
fn a_factory_admin_named_in_the_configuration_needs_no_invitation_and_others_do() {
    let (mut directory, admin) = with_admin();
    assert_eq!(
        directory.forge_sign_in(&account("gitlab", "2", "alice"), 0),
        Err(Refusal::NotInvited)
    );
    assert_eq!(
        directory.invite(UserId(99), "gitlab", "alice", 100),
        Err(Refusal::NotFactoryAdmin)
    );
    directory.invite(admin, "gitlab", "alice", 100).unwrap();
    let alice = directory
        .forge_sign_in(&account("gitlab", "2", "alice"), 50)
        .unwrap();
    assert_ne!(alice, admin);
    assert_eq!(
        directory.forge_sign_in(&account("gitlab", "3", "alice"), 50),
        Err(Refusal::NotInvited),
        "the invitation is used up"
    );
}

#[test]
fn an_invitation_names_a_forge_and_expires_and_binds_the_immutable_id() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "github", "bob", 100).unwrap();
    assert_eq!(
        directory.forge_sign_in(&account("gitlab", "5", "bob"), 50),
        Err(Refusal::NotInvited),
        "another Forge"
    );
    assert_eq!(
        directory.forge_sign_in(&account("github", "5", "bob"), 100),
        Err(Refusal::NotInvited),
        "expired"
    );
    let bob = directory
        .forge_sign_in(&account("github", "5", "bob"), 99)
        .unwrap();
    // Renamed afterwards: the id is what counts.
    assert_eq!(
        directory.forge_sign_in(&account("github", "5", "robert"), 200),
        Ok(bob)
    );
    // Someone else who now holds the old username is not bob.
    assert_eq!(
        directory.forge_sign_in(&account("github", "6", "bob"), 200),
        Err(Refusal::NotInvited)
    );
}

#[test]
fn a_passkey_closes_the_forge_sign_in_and_a_drop_opens_it_again() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "alice", 1000).unwrap();
    let alice_account = account("gitlab", "2", "alice");
    let alice = directory.forge_sign_in(&alice_account, 0).unwrap();
    assert_eq!(directory.passkey_user(b"key-1"), None);

    directory.register_passkey(alice, b"key-1").unwrap();
    directory.register_passkey(alice, b"key-2").unwrap();
    assert_eq!(
        directory.passkey_user(b"key-2"),
        Some(alice),
        "a User may hold several"
    );
    assert_eq!(
        directory.forge_sign_in(&alice_account, 1),
        Err(Refusal::ForgeSignInClosed)
    );

    assert_eq!(
        directory.drop_passkeys(alice, alice),
        Err(Refusal::NotFactoryAdmin)
    );
    assert_eq!(
        directory.drop_passkeys(admin, alice),
        Ok(Change::PasskeysDropped {
            user: alice,
            by: Some(admin)
        })
    );
    assert_eq!(directory.passkey_user(b"key-1"), None);
    assert_eq!(
        directory.forge_sign_in(&alice_account, 2),
        Ok(alice),
        "the Forge sign-in is open again"
    );
    directory.register_passkey(alice, b"key-3").unwrap();
    assert_eq!(
        directory.operator_drop_passkeys(alice),
        Ok(Change::PasskeysDropped {
            user: alice,
            by: None
        }),
        "the operator's command needs no admin"
    );
    assert_eq!(
        directory.operator_drop_passkeys(UserId(99)),
        Err(Refusal::NoSuchUser)
    );
    assert_eq!(
        directory.drop_passkeys(admin, UserId(99)),
        Err(Refusal::NoSuchUser)
    );
    assert_eq!(
        directory.register_passkey(UserId(99), b"x"),
        Err(Refusal::NoSuchUser)
    );
}

#[test]
fn the_adopter_is_the_first_admin_and_only_an_admin_grants_access() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "alice", 1000).unwrap();
    directory.invite(admin, "gitlab", "carol", 1000).unwrap();
    let alice = directory
        .forge_sign_in(&account("gitlab", "2", "alice"), 0)
        .unwrap();
    let carol = directory
        .forge_sign_in(&account("gitlab", "3", "carol"), 0)
        .unwrap();
    let widgets = project("widgets");

    assert_eq!(
        directory.adopt(UserId(99), &widgets),
        Err(Refusal::NoSuchUser)
    );
    directory.adopt(alice, &widgets).unwrap();
    assert_eq!(directory.access(alice, &widgets), Some(Access::Admin));
    assert_eq!(directory.access(carol, &widgets), None);
    assert!(!directory.may(carol, &widgets, Access::Read));

    assert_eq!(
        directory.grant(carol, &widgets, carol, Access::Admin),
        Err(Refusal::NotProjectAdmin)
    );
    assert_eq!(
        directory.grant(alice, &widgets, UserId(99), Access::Read),
        Err(Refusal::NoSuchUser)
    );
    directory
        .grant(alice, &widgets, carol, Access::Write)
        .unwrap();
    assert!(directory.may(carol, &widgets, Access::Read));
    assert!(directory.may(carol, &widgets, Access::Write));
    assert!(!directory.may(carol, &widgets, Access::Admin));
    assert_eq!(
        directory.grant(carol, &widgets, alice, Access::Read),
        Err(Refusal::NotProjectAdmin),
        "write is not admin"
    );
}

#[test]
fn a_factory_admin_reads_every_project_and_has_more_only_when_granted() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "alice", 1000).unwrap();
    let alice = directory
        .forge_sign_in(&account("gitlab", "2", "alice"), 0)
        .unwrap();
    let widgets = project("widgets");
    directory.adopt(alice, &widgets).unwrap();

    assert_eq!(directory.access(admin, &widgets), Some(Access::Read));
    assert!(directory.may(admin, &project("anything"), Access::Read));
    assert!(!directory.may(admin, &widgets, Access::Write));
    assert_eq!(
        directory.grant(admin, &widgets, admin, Access::Admin),
        Err(Refusal::NotProjectAdmin),
        "reading is not being its admin"
    );
    directory
        .grant(alice, &widgets, admin, Access::Write)
        .unwrap();
    assert!(directory.may(admin, &widgets, Access::Write));
}

#[test]
fn a_configured_admin_name_is_bound_to_the_first_account_that_signs_in_as_it() {
    let (mut directory, admin) = with_admin();
    // Another account that now holds the same username is not the admin.
    assert_eq!(
        directory.forge_sign_in(&account("gitlab", "99", "root"), 5),
        Err(Refusal::NotInvited)
    );
    // The admin, renamed, is still the admin by id.
    assert_eq!(
        directory.forge_sign_in(&account("gitlab", "1", "renamed"), 5),
        Ok(admin)
    );
    assert!(directory.may(admin, &project("anything"), Access::Read));
}

#[test]
fn a_credential_belongs_to_one_user() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "alice", 1000).unwrap();
    let alice = directory
        .forge_sign_in(&account("gitlab", "2", "alice"), 0)
        .unwrap();
    directory.register_passkey(alice, b"key").unwrap();
    directory.register_passkey(alice, b"key").unwrap();
    assert_eq!(
        directory.register_passkey(admin, b"key"),
        Err(Refusal::PasskeyTaken)
    );
    assert_eq!(directory.passkey_user(b"key"), Some(alice));
}

#[test]
fn a_project_is_adopted_once_and_only_its_admin_adds_users_afterwards() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "alice", 1000).unwrap();
    directory.invite(admin, "gitlab", "carol", 1000).unwrap();
    let alice = directory
        .forge_sign_in(&account("gitlab", "2", "alice"), 0)
        .unwrap();
    let carol = directory
        .forge_sign_in(&account("gitlab", "3", "carol"), 0)
        .unwrap();
    directory.adopt(alice, &project("widgets")).unwrap();
    assert_eq!(
        directory.adopt(carol, &project("widgets")),
        Err(Refusal::AlreadyAdopted)
    );
    assert_eq!(directory.access(carol, &project("widgets")), None);
}

#[test]
fn an_account_is_known_by_its_forge_and_id_a_name_by_its_forge_and_an_invitation_by_its_username() {
    let (mut directory, admin) = with_admin();
    // The same id and the same name on another Forge are other accounts.
    assert_eq!(
        directory.forge_sign_in(&account("github", "1", "mallory"), 0),
        Err(Refusal::NotInvited)
    );
    assert_eq!(
        directory.forge_sign_in(&account("github", "9", "root"), 0),
        Err(Refusal::NotInvited)
    );
    // An invitation is for a username: another account on the Forge does not use it up.
    directory.invite(admin, "github", "bob", 100).unwrap();
    assert_eq!(
        directory.forge_sign_in(&account("github", "7", "eve"), 50),
        Err(Refusal::NotInvited)
    );
    directory
        .forge_sign_in(&account("github", "8", "bob"), 50)
        .unwrap();
}

#[test]
fn only_a_factory_admin_invites_whoever_else_is_a_user() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "alice", 100).unwrap();
    let alice = directory
        .forge_sign_in(&account("gitlab", "2", "alice"), 50)
        .unwrap();
    assert_eq!(
        directory.invite(alice, "gitlab", "carol", 100),
        Err(Refusal::NotFactoryAdmin)
    );
}
