//! The rules of `mdbook/access/users.md`, case by case.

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

// r[verify adr-0012]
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

// r[verify adr-0002]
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

#[test]
fn a_user_registers_an_outpost_and_owns_it_and_the_factory_routes_it_what_its_owner_may_write() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "bob", 100).unwrap();
    let bob = directory
        .forge_sign_in(&account("gitlab", "2", "bob"), 1)
        .unwrap();
    assert_eq!(
        directory.register_outpost(UserId(9), "o1"),
        Err(Refusal::NoSuchUser)
    );
    directory.register_outpost(bob, "o1").unwrap();
    assert_eq!(
        directory.register_outpost(admin, "o1"),
        Err(Refusal::AlreadyRegistered),
        "an endpoint id has one owner"
    );
    assert!(directory.accepts("o1") && !directory.accepts("o2"));
    assert_eq!(directory.outposts().get("o1"), Some(&bob));

    // The owner's Access decides what is routed to the Outpost.
    let widgets = project("widgets");
    directory.adopt(admin, &widgets).unwrap();
    assert!(!directory.routes("o1", &widgets), "Bob has no Access there");
    directory.grant(admin, &widgets, bob, Access::Read).unwrap();
    assert!(!directory.routes("o1", &widgets), "reading is not enough");
    directory
        .grant(admin, &widgets, bob, Access::Write)
        .unwrap();
    assert!(directory.routes("o1", &widgets));
    directory.grant(admin, &widgets, bob, Access::Read).unwrap();
    assert!(
        !directory.routes("o1", &widgets),
        "the owner lost write Access"
    );
    assert!(
        !directory.routes("o2", &widgets),
        "an unregistered Outpost gets nothing"
    );
}

#[test]
fn only_the_owner_and_a_factory_admin_act_on_an_outposts_inbox_and_remove_its_registration() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "bob", 100).unwrap();
    directory.invite(admin, "gitlab", "eve", 100).unwrap();
    let bob = directory
        .forge_sign_in(&account("gitlab", "2", "bob"), 1)
        .unwrap();
    let eve = directory
        .forge_sign_in(&account("gitlab", "3", "eve"), 1)
        .unwrap();
    directory.register_outpost(bob, "o1").unwrap();
    assert!(directory.may_act_on_outpost(bob, "o1"));
    assert!(directory.may_act_on_outpost(admin, "o1"));
    assert!(!directory.may_act_on_outpost(eve, "o1"));
    assert_eq!(
        directory.remove_outpost(eve, "o1"),
        Err(Refusal::NotOwnerOrAdmin)
    );
    assert_eq!(
        directory.remove_outpost(bob, "nowhere"),
        Err(Refusal::NoSuchOutpost)
    );
    directory.remove_outpost(bob, "o1").unwrap();
    assert!(
        !directory.accepts("o1"),
        "removing the registration ends its access"
    );
    assert!(
        !directory.may_act_on_outpost(admin, "o1"),
        "a removed Outpost has no Inbox"
    );
    assert!(
        !directory.may_act_on_outpost(admin, "o1"),
        "a removed Outpost has no Inbox"
    );
    directory.register_outpost(eve, "o1").unwrap();
    directory.remove_outpost(admin, "o1").unwrap();
}

#[test]
fn reading_a_projects_inbox_needs_read_and_answering_in_it_needs_write() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "bob", 100).unwrap();
    let bob = directory
        .forge_sign_in(&account("gitlab", "2", "bob"), 1)
        .unwrap();
    let widgets = project("widgets");
    directory.adopt(bob, &widgets).unwrap();
    assert!(
        directory.may_read(admin, &widgets),
        "a Factory admin reads every Project"
    );
    assert!(
        !directory.may_answer(admin, &widgets),
        "and answers none until granted"
    );
    directory
        .grant(bob, &widgets, admin, Access::Write)
        .unwrap();
    assert!(directory.may_answer(admin, &widgets));
    assert!(directory.may_read(bob, &widgets) && directory.may_answer(bob, &widgets));
    assert!(!directory.may_read(UserId(9), &widgets));
}

#[test]
fn what_the_directory_holds_can_be_listed() {
    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "bob", 100).unwrap();
    directory.register_passkey(admin, b"key").unwrap();
    directory.adopt(admin, &project("widgets")).unwrap();
    assert_eq!(
        directory.invitations(),
        [("gitlab".to_owned(), "bob".to_owned(), 100)]
    );
    assert!(
        directory
            .claimed()
            .contains(&("gitlab".to_owned(), "root".to_owned()))
    );
    let users = directory.users();
    assert_eq!(users.len(), 1);
    assert!(users[0].factory_admin && users[0].passkeys.iter().any(|key| key == b"key"));
    assert_eq!(users[0].account.username, "root");
    assert_eq!(
        directory.grants()[&project("widgets")][&admin],
        Access::Admin
    );
}

#[test]
fn a_factory_admin_stops_being_one_when_the_configuration_stops_naming_them_and_is_one_again_when_it_does()
 {
    let (directory, admin) = with_admin();
    assert!(directory.is_factory_admin(admin));
    let kept = directory.snapshot();
    let listed = [("gitlab".to_owned(), "root".to_owned())];

    let removed = Directory::restore(kept.clone(), &[]);
    assert!(!removed.is_factory_admin(admin));
    assert_eq!(removed.access(admin, &project("widgets")), None);
    let mut removed = removed;
    assert_eq!(
        removed.invite(admin, "gitlab", "bob", 10),
        Err(Refusal::NotFactoryAdmin)
    );
    assert_eq!(
        removed.drop_passkeys(admin, admin),
        Err(Refusal::NotFactoryAdmin)
    );
    assert!(!removed.may_act_on_outpost(admin, "o1"));

    // What was kept says they were named, so naming them again makes them one again.
    assert_eq!(removed.snapshot(), kept);
    assert!(Directory::restore(kept, &listed).is_factory_admin(admin));
}

#[test]
fn a_sign_in_lives_while_it_is_used_and_not_past_its_absolute_time_and_ends_with_the_passkeys() {
    use jidoka_auth::{Lifetime, Method, SignInBook, SignInId, SignInRefusal};

    let life = Lifetime {
        idle: 10,
        absolute: 25,
    };
    let (id, other) = (SignInId("a".to_owned()), SignInId("b".to_owned()));
    let mut book = SignInBook::default();
    book.issue(id.clone(), UserId(1), Method::Forge, 0).unwrap();
    book.issue(other.clone(), UserId(2), Method::Passkey, 0)
        .unwrap();
    assert_eq!(
        book.issue(id.clone(), UserId(1), Method::Forge, 1),
        Err(SignInRefusal::NameTaken)
    );

    // Used, it lives on past its idle time; at its absolute time it ends whatever its use.
    assert_eq!(book.look_up(&id, 9, life), Some(UserId(1)));
    assert_eq!(book.look_up(&id, 18, life), Some(UserId(1)));
    assert_eq!(book.look_up(&id, 24, life), Some(UserId(1)));
    assert_eq!(book.look_up(&id, 25, life), None, "the absolute time");
    assert_eq!(
        book.look_up(&id, 26, life),
        None,
        "and once gone it is no one's"
    );
    // Unused, it ends at its idle time, and the one that is gone is removed.
    assert_eq!(book.look_up(&other, 10, life), None);
    assert!(book.rows().is_empty());

    // Ending one, ending all of a User's, and sweeping what is no longer alive.
    book.issue(id.clone(), UserId(1), Method::Forge, 100)
        .unwrap();
    book.issue(other.clone(), UserId(1), Method::Passkey, 100)
        .unwrap();
    book.issue(SignInId("c".to_owned()), UserId(2), Method::Passkey, 100)
        .unwrap();
    assert!(book.end(&id));
    assert!(!book.end(&id));
    assert_eq!(book.end_all(UserId(1)), 1);
    assert_eq!(book.sweep(105, life), 0);
    assert_eq!(book.sweep(110, life), 1);
    assert!(book.rows().is_empty());
    assert_eq!(SignInBook::restore(book.rows().clone()), book);
}

#[test]
fn the_users_whose_passkeys_a_change_dropped_are_found_from_what_was_and_what_is() {
    use jidoka_auth::passkeys_dropped;

    let (mut directory, admin) = with_admin();
    directory.invite(admin, "gitlab", "bob", 100).unwrap();
    let bob = directory
        .forge_sign_in(&account("gitlab", "2", "bob"), 1)
        .unwrap();
    directory.register_passkey(admin, b"a").unwrap();
    directory.register_passkey(bob, b"b").unwrap();
    let before = directory.snapshot();
    assert_eq!(passkeys_dropped(&before, &before), Vec::<UserId>::new());
    directory.drop_passkeys(admin, bob).unwrap();
    assert_eq!(passkeys_dropped(&before, &directory.snapshot()), [bob]);
    // A passkey added is not one dropped, and a User who was not there before is not one who lost anything.
    directory.register_passkey(bob, b"c").unwrap();
    let after = directory.snapshot();
    assert_eq!(
        passkeys_dropped(&directory_with_no_passkeys(), &after),
        Vec::<UserId>::new()
    );
}

fn directory_with_no_passkeys() -> jidoka_auth::Snapshot {
    jidoka_auth::Snapshot::default()
}

#[test]
fn what_a_first_request_kept_is_taken_once_before_it_ends_and_by_the_request_it_is_for() {
    use jidoka_auth::{Pending, PendingBook, PendingId, PendingRefusal};

    let id = |name: &str| PendingId(name.to_owned());
    let pending = |kind: &str, payload: &str, expires: i64| Pending {
        kind: kind.to_owned(),
        payload: payload.to_owned(),
        expires,
    };
    let mut book = PendingBook::default();
    book.put(id("a"), pending("forge-sign-in", "state-a", 100))
        .unwrap();
    assert_eq!(
        book.put(id("a"), pending("forge-sign-in", "other", 100)),
        Err(PendingRefusal::NameTaken)
    );
    book.put(id("b"), pending("passkey", "challenge-b", 100))
        .unwrap();
    book.put(id("c"), pending("forge-sign-in", "state-c", 50))
        .unwrap();

    // Another kind is not served and not used up; the right one is served once.
    assert_eq!(book.take(&id("a"), "passkey", 10), None);
    assert_eq!(
        book.take(&id("a"), "forge-sign-in", 10),
        Some("state-a".to_owned())
    );
    assert_eq!(book.take(&id("a"), "forge-sign-in", 11), None, "once");
    assert_eq!(book.take(&id("nobody"), "forge-sign-in", 11), None);
    // One that has ended is not served, and is gone.
    assert_eq!(book.take(&id("c"), "forge-sign-in", 50), None);
    assert!(!book.rows().contains_key(&id("c")));
    // Sweeping removes what has ended, and not what has not.
    assert_eq!(book.sweep(99), 0);
    assert_eq!(book.sweep(100), 1);
    assert_eq!(PendingBook::restore(book.rows().clone()), book);
}
