//! Tests for the query modules, each one gets its own empty database

use jiff::ToSpan;
use showtimes_db::{
    DatabaseShared, MIGRATOR, collabs,
    encryption::{Cipher, Secret, encrypt_old},
    integrations,
    m::*,
    news,
    page::{Page, SortBy},
    premiums,
    projects::{self, ItemFilter, ProjectFilter, ProjectStats, ProjectTodo},
    rss, servers, users,
};
use showtimes_shared::{ulid::Ulid, ulid_to_uuid};

async fn user(db: &DatabaseShared, name: &str) -> User {
    let discord = DiscordUser::new(format!("discord-{name}"), name);
    let mut user = User::new(name.to_string(), Some(discord));
    let mut conn = db.acquire().await.unwrap();
    users::save(&mut conn, &mut user).await.unwrap();
    user
}

async fn server(db: &DatabaseShared, name: &str, members: Vec<ServerUser>) -> Server {
    let mut server = Server::new(name, members);
    let mut conn = db.acquire().await.unwrap();
    servers::save(&mut conn, &mut server).await.unwrap();
    server
}

async fn project(db: &DatabaseShared, server: &Server, title: &str, items: u64) -> Project {
    let kind = ProjectType::Series;
    let roles = kind.kind().default_roles();
    let mut project =
        Project::new_with_poster_roles(title, kind, server.id, Poster::default(), roles).unwrap();
    for number in 1..=items {
        project.add_progress_with_number(number);
    }
    save(db, &mut project).await;
    project
}

async fn save(db: &DatabaseShared, project: &mut Project) {
    let mut conn = db.acquire().await.unwrap();
    projects::save(&mut conn, project).await.unwrap();
}

async fn reload(db: &DatabaseShared, id: Ulid) -> Project {
    projects::find_by_ids(db, &[id])
        .await
        .unwrap()
        .pop()
        .unwrap()
}

#[test]
fn a_progress_item_is_in_progress_once_any_role_is_done() {
    let mut roles = ProjectType::Series.kind().default_roles();
    let mut item = ProjectProgress::new_with_roles(1, false, &roles);
    assert!(!item.is_progressing());
    item.statuses[0].set_finished(true);
    assert!(item.is_progressing());

    // A new role starts as not done, and the others stay as they are
    roles.push(Role::new("NEW", "New").unwrap());
    item.propagate_roles(&roles);
    assert_eq!(item.statuses.len(), roles.len());
    let done = item.statuses.iter().filter(|s| s.finished());
    assert_eq!(done.count(), 1);
}

#[test]
fn default_roles_are_indonesian_and_can_be_localized() {
    let id_roles = ProjectKind::Shows.default_roles();
    assert_eq!(id_roles[0].name(), "Penerjemah");
    assert_eq!(id_roles[1].name(), "Pemeriksa Penerjemah");
    assert_eq!(
        ProjectKind::Shows.default_roles_for("unknown")[0].name(),
        "Penerjemah"
    );

    let en_roles = ProjectKind::Shows.default_roles_for("en-US");
    assert_eq!(en_roles[0].name(), "Translator");
    assert_eq!(en_roles[1].name(), "Translation Checker");
    assert_eq!(en_roles.len(), id_roles.len());

    let ja_roles = ProjectKind::Shows.default_roles_for("ja");
    assert_eq!(ja_roles[0].name(), "翻訳者");
}

#[test]
fn every_enum_value_survives_storage() {
    macro_rules! check {
        ($($value:expr),+ $(,)?) => {$(
            let stored = serde_json::to_value(&$value).unwrap();
            let read = serde_json::from_value(stored).unwrap();
            // Pins the type of `read`
            let read = std::iter::once($value).chain([read]).last().unwrap();
            assert_eq!(format!("{:?}", $value), format!("{read:?}"));
        )+};
    }
    use IntegrationType as I;
    use ProjectType as T;
    check!(
        T::Movies,
        T::Series,
        T::OVAs,
        T::Books,
        T::Manga,
        T::LightNovel,
        T::Games,
        T::VisualNovel,
        T::Unknown,
        I::DiscordRole,
        I::DiscordUser,
        I::DiscordChannel,
        I::DiscordGuild,
        I::FansubDB,
        I::FansubDBProject,
        I::FansubDBShows,
        I::ProviderAnilist,
        I::ProviderAnilistMal,
        I::ProviderVndb,
        I::ProviderTmdb,
    );
}

fn cipher() -> Cipher {
    Cipher::new("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn plain_tokens_are_refused(db: DatabaseShared) {
    sqlx::query(
        "INSERT INTO users (id, username, discord_id, discord_username, discord_access_token,
            discord_refresh_token, created, updated)
        VALUES (uuidv7(), 'a', '1', 'a', NULL, NULL, now(), now())",
    )
    .execute(&db)
    .await
    .unwrap();

    let write_plain = "UPDATE users SET discord_access_token = 'plain' WHERE discord_id = '1'";
    assert!(sqlx::query(write_plain).execute(&db).await.is_err());
    encrypt_old(&db, &cipher()).await.unwrap();
    assert!(sqlx::query(write_plain).execute(&db).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn users_round_trip_and_api_keys(db: DatabaseShared) {
    let mut alice = user(&db, "alice").await;
    let bob = user(&db, "bob").await;
    let key = showtimes_shared::APIKey::new();
    alice.api_key = vec![APIKey::new("bot", key, vec![APIKeyCapability::ManageRSS])];
    let cipher = cipher();
    let secret = Secret::DiscordAccessToken("discord-alice");
    let token = cipher.encrypt(secret, "token").unwrap();
    alice.discord_meta.as_mut().unwrap().access_token = Some(token.clone());
    let mut conn = db.acquire().await.unwrap();
    users::save(&mut conn, &mut alice).await.unwrap();

    let found = users::find_by_api_keys(&db, &[key]).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, alice.id);
    assert!(found[0].api_key[0].key == key);
    assert_eq!(found[0].api_key[0].id, alice.api_key[0].id);
    assert_eq!(found[0].api_key[0].name, "bot");
    assert_eq!(
        found[0].api_key[0].capabilities,
        [APIKeyCapability::ManageRSS]
    );
    let discord = found[0].discord_meta.as_ref().unwrap();
    assert_eq!(discord.access_token, Some(token.clone()));
    assert_eq!(cipher.decrypt(secret, &token).unwrap(), "token");

    let stored: String = sqlx::query_scalar("SELECT key_hash FROM user_api_keys")
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(!stored.contains(&key.to_string()));

    let other = showtimes_shared::APIKey::new();
    assert!(
        users::find_by_api_keys(&db, &[other])
            .await
            .unwrap()
            .is_empty()
    );
    let found = users::find_by_discord_ids(&db, &["discord-bob".to_string()]).await;
    assert_eq!(found.unwrap()[0].id, bob.id);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn one_discord_account_cannot_belong_to_two_users(db: DatabaseShared) {
    user(&db, "alice").await;
    let mut copy = User::new("copy".into(), Some(DiscordUser::new("discord-alice", "a")));
    let mut conn = db.acquire().await.unwrap();
    assert!(users::save(&mut conn, &mut copy).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn servers_round_trip_with_every_member(db: DatabaseShared) {
    let (alice, bob) = (user(&db, "alice").await, user(&db, "bob").await);
    let members = vec![
        ServerUser::new(alice.id, UserPrivilege::Owner),
        ServerUser::new(bob.id, UserPrivilege::ProjectManager),
    ];
    let mut first = server(&db, "first", members.clone()).await;
    let second = server(&db, "second", members).await;
    let managed = project(&db, &first, "Managed", 1).await.id;
    first.owners[1].extras.push(managed);
    let mut conn = db.acquire().await.unwrap();
    servers::save(&mut conn, &mut first).await.unwrap();

    // Used to return a single server for users that have several
    let found = servers::find_by_members(&db, &[alice.id]).await.unwrap();
    let ids: Vec<Ulid> = found.iter().map(|s| s.id).collect();
    assert_eq!(ids, [first.id, second.id]);
    assert_eq!(found[0].owners[0].privilege, UserPrivilege::Owner);
    assert_eq!(found[0].owners[1].id, bob.id);
    assert!(found[0].owners[1].has_id(managed));

    // Used to remove the owner together with anyone else
    let mut first = found.into_iter().next().unwrap();
    first.remove_owner(&bob.id);
    first.remove_owner(&alice.id);
    assert_eq!(first.owners.len(), 1);
    assert_eq!(first.owners[0].id, alice.id);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn servers_are_found_by_integration(db: DatabaseShared) {
    let mut wanted = server(&db, "wanted", vec![]).await;
    let guild = IntegrationId::new("123", IntegrationType::DiscordGuild);
    wanted.add_integration(guild.clone());
    wanted.add_integration(IntegrationId::new("9", IntegrationType::FansubDB));
    let mut other = server(&db, "other", vec![]).await;
    other.add_integration(IntegrationId::new("123", IntegrationType::DiscordChannel));
    let mut conn = db.acquire().await.unwrap();
    servers::save(&mut conn, &mut wanted).await.unwrap();
    servers::save(&mut conn, &mut other).await.unwrap();

    let filter = servers::ServerFilter {
        integration: Some(guild),
        ..Default::default()
    };
    let found = servers::list(&db, &filter, &Page::default()).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, wanted.id);
    assert_eq!(servers::count(&db, &filter).await.unwrap(), 1);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn projects_round_trip(db: DatabaseShared) {
    let alice = user(&db, "alice").await;
    let srv = server(&db, "server", vec![]).await;
    let mut original = project(&db, &srv, "Show", 3).await;
    original.assignees[1].set_actor(Some(alice.id));
    original.aliases.push("Alias".to_string());
    original.status = ProjectStatus::Paused;
    let item = original.find_progress_mut(2).unwrap();
    item.schedule_manually(jiff::Timestamp::from_second(1_700_000_000).ok());
    item.set_delay_reason("sick");
    item.statuses[0].set_finished(true);
    item.set_finished(true);
    item.release_url = Some("https://example.com/2".to_string());
    let mut translations = std::collections::BTreeMap::new();
    translations.insert("en".to_string(), "Translator".to_string());
    translations.insert("ja-JP".to_string(), "翻訳者".to_string());
    original.roles[0].set_translations(translations);
    save(&db, &mut original).await;

    let read = reload(&db, original.id).await;
    assert_eq!(read.title, "Show");
    assert_eq!(read.status, ProjectStatus::Paused);
    assert_eq!(read.aliases, ["Alias"]);
    assert_eq!(read.roles, original.roles);
    assert_eq!(read.roles[0].name_for("en-US"), "Translator");
    assert_eq!(read.roles[0].name_for("ja"), "翻訳者");
    assert_eq!(read.roles[0].name_for("fr"), read.roles[0].name());
    assert_eq!(read.assignees, original.assignees);
    assert_eq!(read.progress, original.progress);

    // Removed roles and progress items are gone, the rest stays
    let mut read = read;
    let removed = read.roles.remove(0);
    read.propagate_roles();
    read.remove_progress(1);
    save(&db, &mut read).await;
    let read = reload(&db, original.id).await;
    assert!(read.roles.iter().all(|role| role.key() != removed.key()));
    assert_eq!(read.assignees[0].actor(), Some(alice.id));
    let numbers: Vec<u64> = read.progress.iter().map(|e| e.number).collect();
    assert_eq!(numbers, [2, 3]);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn saving_a_project_only_writes_changed_progress_items(db: DatabaseShared) {
    async fn versions(db: &DatabaseShared) -> Vec<String> {
        sqlx::query_scalar("SELECT xmin::text FROM project_progress ORDER BY number")
            .fetch_all(db)
            .await
            .unwrap()
    }
    let srv = server(&db, "server", vec![]).await;
    let mut show = project(&db, &srv, "Show", 3).await;
    let before = versions(&db).await;
    show.find_progress_mut(2).unwrap().set_finished(true);
    save(&db, &mut show).await;
    let after = versions(&db).await;
    assert_eq!(before[0], after[0]);
    assert_ne!(before[1], after[1]);
    assert_eq!(before[2], after[2]);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn concurrent_updates_do_not_overwrite_each_other(db: DatabaseShared) {
    let srv = server(&db, "server", vec![]).await;
    let show = project(&db, &srv, "Show", 8).await;

    let tasks: Vec<_> = (1..=8)
        .map(|number| {
            let (db, id) = (db.clone(), show.id);
            tokio::spawn(async move {
                let mut tx = db.begin().await.unwrap();
                let mut show = projects::find_for_update(&mut tx, &[id])
                    .await
                    .unwrap()
                    .remove(0);
                show.find_progress_mut(number).unwrap().set_finished(true);
                projects::save(&mut tx, &mut show).await.unwrap();
                tx.commit().await.unwrap();
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }

    let show = reload(&db, show.id).await;
    assert!(show.progress.iter().all(|item| item.finished));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn pages_cover_everything_once(db: DatabaseShared) {
    let srv = server(&db, "server", vec![]).await;
    // Equal titles, so the ID has to break the tie
    for title in ["b", "a", "b", "b", "c", "a", "b"] {
        project(&db, &srv, title, 0).await;
    }
    let filter = projects::ProjectFilter::default();

    for sort in [SortBy::Id, SortBy::Name, SortBy::Created, SortBy::Updated] {
        for descending in [false, true] {
            let all = Page {
                sort,
                descending,
                ..Default::default()
            };
            let expected: Vec<Ulid> = projects::list(&db, &filter, &all)
                .await
                .unwrap()
                .iter()
                .map(|p| p.id)
                .collect();
            assert_eq!(expected.len(), 7);

            let mut seen = Vec::new();
            let mut cursor = None;
            loop {
                let page = Page {
                    cursor,
                    limit: Some(3),
                    ..all
                };
                let mut rows = projects::list(&db, &filter, &page).await.unwrap();
                let next = (rows.len() == 3).then(|| rows.pop().unwrap().id);
                seen.extend(rows.iter().map(|p| p.id));
                cursor = next;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(seen, expected, "{sort:?} descending: {descending}");
        }
    }

    let gone = Page {
        cursor: Some(showtimes_shared::ulid_serializer::default()),
        ..Default::default()
    };
    assert!(projects::list(&db, &filter, &gone).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn project_filters_combine(db: DatabaseShared) {
    let (alice, bob) = (user(&db, "alice").await, user(&db, "bob").await);
    let first = server(
        &db,
        "first",
        vec![ServerUser::new(alice.id, UserPrivilege::Owner)],
    )
    .await;
    let one = project(&db, &first, "One 100%", 0).await;
    let two = project(&db, &first, "Two", 0).await;
    let mut manager = ServerUser::new(bob.id, UserPrivilege::ProjectManager);
    manager.extras.push(two.id);
    let mut first = first;
    first.add_owner(manager);
    let mut conn = db.acquire().await.unwrap();
    servers::save(&mut conn, &mut first).await.unwrap();
    let second = server(&db, "second", vec![]).await;
    let mut three = project(&db, &second, "Three", 0).await;
    three.aliases.push("Tiga One".to_string());
    save(&db, &mut three).await;

    let find = async |filter: projects::ProjectFilter| {
        let rows = projects::list(&db, &filter, &Page::default())
            .await
            .unwrap();
        assert_eq!(
            projects::count(&db, &filter).await.unwrap(),
            rows.len() as u64
        );
        rows.iter().map(|p| p.id).collect::<Vec<_>>()
    };
    let none = projects::ProjectFilter::default;

    let filter = projects::ProjectFilter {
        member: Some(alice.id),
        ..none()
    };
    assert_eq!(find(filter).await, [one.id, two.id]);
    let filter = projects::ProjectFilter {
        member: Some(bob.id),
        ..none()
    };
    assert_eq!(find(filter).await, [two.id]);
    let filter = projects::ProjectFilter {
        ids: Some(vec![one.id, three.id]),
        servers: Some(vec![second.id]),
        ..none()
    };
    assert_eq!(find(filter).await, [three.id]);
    let filter = projects::ProjectFilter {
        search: Some("one".into()),
        ..none()
    };
    assert_eq!(find(filter).await, [one.id, three.id]);
    // Wildcards from the user are plain text
    let filter = projects::ProjectFilter {
        search: Some("0%".into()),
        ..none()
    };
    assert_eq!(find(filter).await, [one.id]);
    let filter = projects::ProjectFilter {
        search: Some("_".into()),
        ..none()
    };
    assert!(find(filter).await.is_empty());
    let status = |status| projects::ProjectFilter {
        ids: Some(vec![one.id]),
        status: Some(status),
        ..none()
    };
    assert_eq!(find(status(ProjectStatus::Active)).await, [one.id]);
    assert!(find(status(ProjectStatus::Paused)).await.is_empty());

    // The same work in two servers, and one from another source with the same ID
    let mut one = one;
    let integration = |kind| IntegrationId::new("7", kind);
    one.integrations = vec![integration(IntegrationType::ProviderAnilist)];
    save(&db, &mut one).await;
    three.integrations = vec![integration(IntegrationType::ProviderAnilist)];
    save(&db, &mut three).await;
    let mut two = two;
    two.integrations = vec![integration(IntegrationType::ProviderVndb)];
    save(&db, &mut two).await;
    let wanted = |member| projects::ProjectFilter {
        member,
        integrations: Some(vec![integration(IntegrationType::ProviderAnilist)]),
        ..none()
    };
    assert_eq!(find(wanted(None)).await, [one.id, three.id]);
    // Nobody finds out that another server has it
    assert_eq!(find(wanted(Some(alice.id))).await, [one.id]);
    assert!(find(wanted(Some(bob.id))).await.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn projects_with_something_to_do(db: DatabaseShared) {
    let alice = user(&db, "alice").await;
    let bob = user(&db, "bob").await;
    let srv = server(&db, "server", vec![]).await;
    // Alice has the first role, and `done` says how many roles are done in the first and second item
    let make = async |title: &str, done: [usize; 2], released: bool| {
        let mut made = project(&db, &srv, title, 2).await;
        made.assignees[0].set_actor(Some(alice.id));
        for (item, done) in made.progress.iter_mut().zip(done) {
            item.statuses[..done]
                .iter_mut()
                .for_each(|status| status.set_finished(true));
        }
        made.progress[0].set_finished(released);
        save(&db, &mut made).await;
        made
    };
    let roles = project(&db, &srv, "Empty", 0).await.roles.len();
    let open = make("Open", [0, 0], false).await;
    make("Hers is done", [1, 0], false).await;
    let ready = make("Ready", [roles, 0], false).await;
    let next = make("Next", [0, 0], true).await;
    let next_ready = make("Next is ready", [0, roles], true).await;
    let mut archived = make("Archived", [0, 0], false).await;
    archived.status = ProjectStatus::Archived;
    save(&db, &mut archived).await;

    let find = async |todo| {
        let filter = ProjectFilter {
            todo: Some(todo),
            ..Default::default()
        };
        let found = projects::list(&db, &filter, &Page::default())
            .await
            .unwrap();
        let total = projects::count(&db, &filter).await.unwrap();
        assert_eq!(total, found.len() as u64);
        found.iter().map(|p| p.id).collect::<Vec<_>>()
    };
    assert_eq!(find(ProjectTodo::By(alice.id)).await, [open.id, next.id]);
    assert!(find(ProjectTodo::By(bob.id)).await.is_empty());
    assert_eq!(find(ProjectTodo::Release).await, [ready.id, next_ready.id]);

    // The second part of a movie does not wait for the first one
    let mut movie = make("Movie", [1, 0], false).await;
    movie.kind = ProjectType::Movies;
    save(&db, &mut movie).await;
    let expected = [open.id, next.id, movie.id];
    assert_eq!(find(ProjectTodo::By(alice.id)).await, expected);
    let mut movie = make("Other movie", [0, roles], false).await;
    movie.kind = ProjectType::Movies;
    save(&db, &mut movie).await;
    let expected = [ready.id, next_ready.id, movie.id];
    assert_eq!(find(ProjectTodo::Release).await, expected);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn someone_else_can_do_one_item(db: DatabaseShared) {
    let alice = user(&db, "alice").await;
    let bob = user(&db, "bob").await;
    let srv = server(&db, "server", vec![]).await;
    let mut show = project(&db, &srv, "Show", 4).await;
    show.assignees[0].set_actor(Some(alice.id));
    let at = |day: i64| jiff::Timestamp::from_second(day * 86_400).ok();
    show.progress[0].set_scheduled_at(at(2));
    show.progress[1].set_scheduled_at(at(1));
    show.progress[1].statuses[0].substitute = Some(bob.id);
    show.progress[2].set_scheduled_at(at(9));
    save(&db, &mut show).await;
    project(&db, &srv, "Other", 2).await;

    let read = reload(&db, show.id).await;
    assert_eq!(read.progress, show.progress);
    assert_eq!(read.who_does(&read.progress[1].statuses[0]), Some(bob.id));
    assert_eq!(read.who_does(&read.progress[0].statuses[0]), Some(alice.id));

    let find = async |user: &User, items: ItemFilter| {
        let visible = ProjectFilter {
            member: Some(user.id),
            ..Default::default()
        };
        let items = ItemFilter {
            todo: Some(ProjectTodo::By(user.id)),
            ..items
        };
        let (found, total) = projects::list_items(&db, &visible, &items, 100)
            .await
            .unwrap();
        assert_eq!(total, found.len() as u64);
        assert!(found.iter().all(|(id, _)| *id == show.id));
        found.iter().map(|(_, number)| *number).collect::<Vec<_>>()
    };
    let all = ItemFilter::default;
    // The oldest first, and without a date last
    assert_eq!(find(&alice, all()).await, [1, 3, 4]);
    // The substitute sees the project, but only has to do that one
    assert_eq!(find(&bob, all()).await, [2]);
    let until = |unscheduled| ItemFilter {
        until: at(9),
        unscheduled,
        ..all()
    };
    assert_eq!(find(&alice, until(false)).await, [1]);
    assert_eq!(find(&alice, until(true)).await, [1, 4]);
    let from = ItemFilter {
        from: at(9),
        ..all()
    };
    assert_eq!(find(&alice, from).await, [3]);

    let (found, total) = projects::list_items(&db, &ProjectFilter::default(), &all(), 2)
        .await
        .unwrap();
    assert_eq!((found, total), (vec![(show.id, 2), (show.id, 1)], 6));

    // An archived project only has what was released
    let mut old = project(&db, &srv, "Old", 2).await;
    old.status = ProjectStatus::Archived;
    old.progress[0].set_finished(true);
    save(&db, &mut old).await;
    let only_old = ProjectFilter {
        ids: Some(vec![old.id]),
        ..Default::default()
    };
    let (found, _) = projects::list_items(&db, &only_old, &all(), 10)
        .await
        .unwrap();
    assert_eq!(found, [(old.id, 1)]);

    // They keep it with another account
    let carol = user(&db, "carol").await;
    let people = users::find_by_server(&db, srv.id).await.unwrap();
    assert_eq!(
        people.iter().map(|u| u.id).collect::<Vec<_>>(),
        [alice.id, bob.id]
    );
    assert_eq!(users::count_work(&db, bob.id).await.unwrap(), (0, 1));
    let mut conn = db.acquire().await.unwrap();
    users::merge(&mut conn, carol.id, bob.id).await.unwrap();
    let read = reload(&db, show.id).await;
    assert_eq!(read.progress[1].statuses[0].substitute, Some(carol.id));
    users::delete(&db, &[carol.id]).await.unwrap();
    let read = reload(&db, show.id).await;
    assert_eq!(read.progress[1].statuses[0].substitute, None);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn stuck_projects_are_found(db: DatabaseShared) {
    let alice = user(&db, "alice").await;
    let srv = server(&db, "server", vec![]).await;
    let hours_ago = |hours: i64| jiff::Timestamp::now().checked_sub(hours.hours()).ok();
    let add = async |title: &str, scheduled_at: Option<jiff::Timestamp>, all: bool| {
        let mut show = project(&db, &srv, title, 2).await;
        let count = show.assignees.len() - usize::from(!all);
        for assignee in &mut show.assignees[..count] {
            assignee.set_actor(Some(alice.id));
        }
        show.progress[0].set_scheduled_at(scheduled_at);
        save(&db, &mut show).await;
        show
    };
    let late = add("Late", hours_ago(4 * 24), true).await;
    let missing = add("Nobody", hours_ago(-24), false).await;
    let quiet = add("Quiet", None, true).await;
    let waiting = add("Waiting", hours_ago(-24), true).await;
    add("Fine", hours_ago(24), true).await;
    add("New", None, true).await;
    sqlx::query("UPDATE projects SET updated = now() - interval '15 days' WHERE id = ANY($1)")
        .bind(vec![ulid_to_uuid(quiet.id), ulid_to_uuid(waiting.id)])
        .execute(&db)
        .await
        .unwrap();

    let items = ItemFilter {
        todo: Some(ProjectTodo::Stuck),
        ..Default::default()
    };
    let (found, _) = projects::list_items(&db, &ProjectFilter::default(), &items, 10)
        .await
        .unwrap();
    // Only the current item, and not what waits for a date in the future
    assert_eq!(found, [(late.id, 1), (missing.id, 1), (quiet.id, 1)]);
    let filter = ProjectFilter {
        todo: Some(ProjectTodo::Stuck),
        ..Default::default()
    };
    assert_eq!(projects::count(&db, &filter).await.unwrap(), 3);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn users_can_be_filtered(db: DatabaseShared) {
    let normal = user(&db, "normal").await;
    let mut admin = user(&db, "admin").await;
    admin.kind = UserKind::Admin;
    let mut ghost = user(&db, "ghost").await;
    ghost.registered = false;
    let mut conn = db.acquire().await.unwrap();
    for changed in [&mut admin, &mut ghost] {
        users::save(&mut conn, changed).await.unwrap();
    }

    for (registered, is_admin, expected) in [
        (None, None, vec![normal.id, admin.id, ghost.id]),
        (Some(true), None, vec![normal.id, admin.id]),
        (Some(false), None, vec![ghost.id]),
        (None, Some(true), vec![admin.id]),
        (Some(true), Some(false), vec![normal.id]),
    ] {
        let filter = users::UserFilter {
            registered,
            admin: is_admin,
            ..Default::default()
        };
        let found = users::list(&db, &filter, &Page::default()).await.unwrap();
        assert_eq!(found.iter().map(|u| u.id).collect::<Vec<_>>(), expected);
        let total = users::count(&db, &filter).await.unwrap();
        assert_eq!(total, expected.len() as u64);
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn unused_users_have_nothing_to_do(db: DatabaseShared) {
    let make = async |name: &str, registered: bool, days: i32| {
        let mut made = user(&db, name).await;
        made.registered = registered;
        let mut conn = db.acquire().await.unwrap();
        users::save(&mut conn, &mut made).await.unwrap();
        sqlx::query("UPDATE users SET created = now() - make_interval(days => $2) WHERE id = $1")
            .bind(ulid_to_uuid(made.id))
            .bind(days)
            .execute(&db)
            .await
            .unwrap();
        made
    };
    let unused = make("unused", false, 2).await;
    make("logged in", true, 2).await;
    make("just added", false, 0).await;
    let member = make("member", false, 2).await;
    let staff = make("staff", false, 2).await;
    let owner = ServerUser::new(member.id, UserPrivilege::Owner);
    let srv = server(&db, "server", vec![owner]).await;
    let mut show = project(&db, &srv, "Show", 1).await;
    show.assignees[0].set_actor(Some(staff.id));
    show.assignees[1].set_actor(Some(staff.id));
    save(&db, &mut show).await;
    project(&db, &srv, "Other", 1).await;

    let filter = users::UserFilter {
        unused: true,
        ..Default::default()
    };
    let found = users::list(&db, &filter, &Page::default()).await.unwrap();
    assert_eq!(found.iter().map(|u| u.id).collect::<Vec<_>>(), [unused.id]);

    let work = async |user: &User| users::count_work(&db, user.id).await.unwrap();
    assert_eq!(work(&unused).await, (0, 0));
    assert_eq!(work(&member).await, (1, 0));
    // Two roles in the same project
    assert_eq!(work(&staff).await, (0, 1));
    let filter = ProjectFilter {
        staff: Some(staff.id),
        ..Default::default()
    };
    let found = projects::list(&db, &filter, &Page::default())
        .await
        .unwrap();
    assert_eq!(found.iter().map(|p| p.id).collect::<Vec<_>>(), [show.id]);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn activity_is_saved_once_a_day(db: DatabaseShared) {
    let mut alice = user(&db, "alice").await;
    let id = alice.id;
    let load = async || {
        let mut found = users::find_by_ids(&db, &[id]).await.unwrap();
        found.pop().unwrap()
    };
    assert_eq!(load().await.last_active, None);
    users::set_active(&db, &alice).await.unwrap();
    let today = load().await;
    assert!(today.last_active.is_some());
    users::set_active(&db, &today).await.unwrap();
    assert_eq!(load().await.last_active, today.last_active);

    // Saving something else does not change it
    let mut conn = db.acquire().await.unwrap();
    users::save(&mut conn, &mut alice).await.unwrap();
    assert_eq!(load().await.last_active, today.last_active);

    let mut old = today.clone();
    old.last_active = Some(jiff::Timestamp::UNIX_EPOCH);
    users::set_active(&db, &old).await.unwrap();
    assert!(load().await.last_active > today.last_active);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn search_works_in_every_script(db: DatabaseShared) {
    let first = server(&db, "first", vec![]).await;
    for title in [
        "薬屋のひとりごと",
        "나 혼자만 레벨업",
        "ＳＡＯ",
        "ｶﾞﾝﾀﾞﾑ",
        "100% \\o/",
        "Pokémon Horizons",
    ] {
        project(&db, &first, title, 1).await;
    }

    for (search, expected) in [
        ("ひとりごと", Some("薬屋のひとりごと")),
        ("薬屋", Some("薬屋のひとりごと")),
        ("레벨업", Some("나 혼자만 레벨업")),
        // Full-width and half-width are the same
        ("sao", Some("ＳＡＯ")),
        ("ガンダム", Some("ｶﾞﾝﾀﾞﾑ")),
        // Accents are ignored
        ("Pokemon", Some("Pokémon Horizons")),
        ("pokémon", Some("Pokémon Horizons")),
        // Typos match via word similarity
        ("Pokemno Horizons", Some("Pokémon Horizons")),
        // but wildcards never become wildcards or fuzzy matches
        ("１００％", Some("100% \\o/")),
        ("＼ｏ", Some("100% \\o/")),
        ("Ｓ％Ｏ", None),
        ("Ｓ＿Ｏ", None),
    ] {
        let filter = projects::ProjectFilter {
            search: Some(search.into()),
            ..Default::default()
        };
        let found = projects::list(&db, &filter, &Page::default())
            .await
            .unwrap();
        let titles: Vec<_> = found.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, Vec::from_iter(expected), "searching {search}");
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn deleting_a_project_cleans_up(db: DatabaseShared) {
    let bob = user(&db, "bob").await;
    let mut first = server(&db, "first", vec![]).await;
    let second = server(&db, "second", vec![]).await;
    let gone = project(&db, &first, "Gone", 2).await;
    let kept = project(&db, &first, "Kept", 2).await;
    let partner = project(&db, &second, "Partner", 2).await;
    let mut manager = ServerUser::new(bob.id, UserPrivilege::ProjectManager);
    manager.extras = vec![gone.id, kept.id];
    first.add_owner(manager);
    let mut conn = db.acquire().await.unwrap();
    servers::save(&mut conn, &mut first).await.unwrap();
    let mut sync = ServerCollaborationSync::new(vec![(&gone).into(), (&partner).into()]);
    collabs::save_sync(&mut conn, &mut sync).await.unwrap();
    let invite = ServerCollaborationInvite::new(
        ServerCollaborationInviteSource::new(first.id, gone.id),
        ServerCollaborationInviteTarget::new(second.id),
    );
    collabs::insert_invite(&db, &invite).await.unwrap();

    assert_eq!(projects::delete(&mut conn, &[gone.id]).await.unwrap(), 1);

    let items: i64 = sqlx::query_scalar("SELECT count(*) FROM project_progress")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(items, 4);
    let first = servers::find_by_ids(&db, &[first.id]).await.unwrap();
    assert_eq!(first[0].owners[0].extras, [kept.id]);
    // Nothing left to sync with
    assert!(
        collabs::find_syncs_by_ids(&db, &[sync.id])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        collabs::find_invites_by_ids(&db, &[invite.id])
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn deleting_a_server_deletes_every_project(db: DatabaseShared) {
    let srv = server(&db, "server", vec![]).await;
    for title in ["a", "b", "c"] {
        project(&db, &srv, title, 1).await;
    }
    let mut conn = db.acquire().await.unwrap();
    assert_eq!(servers::delete(&mut conn, &[srv.id]).await.unwrap(), 1);
    let left = projects::count(&db, &Default::default()).await.unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_project_is_in_one_collaboration_only(db: DatabaseShared) {
    let (first, second) = (
        server(&db, "first", vec![]).await,
        server(&db, "second", vec![]).await,
    );
    let one = project(&db, &first, "One", 0).await;
    let two = project(&db, &second, "Two", 0).await;
    let three = project(&db, &second, "Three", 0).await;
    let mut conn = db.acquire().await.unwrap();
    let mut sync = ServerCollaborationSync::new(vec![(&one).into(), (&two).into()]);
    collabs::save_sync(&mut conn, &mut sync).await.unwrap();

    let found = collabs::find_syncs_by_projects(&db, &[two.id])
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].projects[0].server, first.id);
    assert_eq!(found[0].projects[1].project, two.id);
    let found = collabs::find_syncs_by_servers(&db, &[second.id])
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert!(
        collabs::find_syncs_by_projects(&db, &[three.id])
            .await
            .unwrap()
            .is_empty()
    );

    let mut again = ServerCollaborationSync::new(vec![(&one).into(), (&three).into()]);
    assert!(collabs::save_sync(&mut conn, &mut again).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn stats_count_finished_projects(db: DatabaseShared) {
    let srv = server(&db, "server", vec![]).await;
    project(&db, &srv, "Ongoing", 2).await;
    let mut done = project(&db, &srv, "Done", 2).await;
    done.progress.iter_mut().for_each(|e| e.set_finished(true));
    save(&db, &mut done).await;

    // Nobody works on this one, so its episode does not wait for anything
    let mut paused = project(&db, &srv, "Paused", 1).await;
    paused.status = ProjectStatus::Paused;
    let scheduled = jiff::Timestamp::now() - 1.hour();
    paused.progress[0].set_scheduled_at(Some(scheduled));
    save(&db, &mut paused).await;
    let mut ongoing = project(&db, &srv, "Late", 3).await;
    ongoing.progress[0].set_finished(true);
    ongoing.progress[1].set_scheduled_at(Some(scheduled));
    ongoing.progress[2].set_scheduled_at(Some(scheduled + 48.hours()));
    save(&db, &mut ongoing).await;
    let other = server(&db, "other", vec![]).await;
    project(&db, &other, "Elsewhere", 1).await;

    let count = async |server: Ulid| {
        let filter = ProjectFilter {
            servers: Some(vec![server]),
            ..Default::default()
        };
        projects::stats(&db, &filter).await.unwrap()
    };
    let expected = ProjectStats {
        total: 4,
        finished: 1,
        ongoing: 2,
        released_items: 3,
        waiting_items: 1,
    };
    assert_eq!(count(srv.id).await, expected);
    // Without any project
    assert_eq!(count(Ulid::default()).await.released_items, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_newest_news_come_first(db: DatabaseShared) {
    let now = jiff::Timestamp::now();
    let first = News::new("First");
    // Written later, but about something older
    let mut older = News::new("Older");
    older.published_at = now - 48.hours();
    let mut upcoming = News::new("Upcoming");
    upcoming.published_at = now + 48.hours();
    for item in [&first, &older, &upcoming] {
        news::insert(&db, item).await.unwrap();
    }
    let ids = async |limit, upcoming| {
        let found = news::latest(&db, limit, upcoming).await.unwrap();
        found.iter().map(|item| item.id).collect::<Vec<_>>()
    };
    assert_eq!(ids(9, false).await, [first.id, older.id]);
    assert_eq!(ids(1, false).await, [first.id]);
    assert_eq!(ids(9, true).await, [upcoming.id, first.id, older.id]);

    let link = Some("https://example.com/");
    let changed = news::update(&db, upcoming.id, "Now", "*Text*", link, Some(now));
    let changed = changed.await.unwrap().unwrap();
    assert_eq!((&*changed.title, &*changed.body), ("Now", "*Text*"));
    assert_eq!(changed.link.as_deref(), link);
    assert_eq!(ids(9, false).await.len(), 3);
    // Without a date it keeps the one it has
    let kept = news::update(&db, older.id, "Older", "", None, None);
    let kept = kept.await.unwrap().unwrap().published_at;
    assert_eq!(kept.as_second(), older.published_at.as_second());

    assert!(news::delete(&db, first.id).await.unwrap());
    assert!(!news::delete(&db, first.id).await.unwrap());
    let gone = news::update(&db, first.id, "Gone", "", None, None);
    assert_eq!(gone.await.unwrap(), None);

    // Whatever gets here, a browser never runs it
    let mut script = News::new("Script");
    script.link = Some("javascript:alert(1)".into());
    assert!(news::insert(&db, &script).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn active_feeds_depend_on_premium(db: DatabaseShared) {
    let (free, paid) = (
        server(&db, "free", vec![]).await,
        server(&db, "paid", vec![]).await,
    );
    let mut feeds = Vec::new();
    for owner in [&free, &paid] {
        for number in 0..3 {
            let url = format!("https://example.com/{number}").parse().unwrap();
            let mut feed = RSSFeed::new(url, owner.id);
            // The first one is disabled, so it must not use up the limit
            feed.set_enabled(number > 0);
            let mut conn = db.acquire().await.unwrap();
            rss::save(&mut conn, &mut feed).await.unwrap();
            feeds.push(feed);
        }
    }
    let now = jiff::Timestamp::now();
    let mut expired = ServerPremium::new(free.id, now - 1.hour());
    let mut active = ServerPremium::new(paid.id, now + 1.hour());
    premiums::save(&db, &mut expired).await.unwrap();
    premiums::save(&db, &mut active).await.unwrap();

    let ids = async |premium, limit| {
        let rows = rss::find_active(&db, premium, limit).await.unwrap();
        rows.iter().map(|feed| feed.id).collect::<Vec<_>>()
    };
    assert_eq!(ids(false, 1).await, [feeds[1].id]);
    assert_eq!(ids(false, 5).await, [feeds[1].id, feeds[2].id]);
    assert_eq!(ids(true, 1).await, [feeds[4].id]);

    rss::set_fetched(&db, feeds[1].id, None, Some("tag"))
        .await
        .unwrap();
    let feed = rss::find_by_ids(&db, &[feeds[1].id])
        .await
        .unwrap()
        .remove(0);
    assert_eq!(feed.etag.as_deref(), Some("tag"));
    assert_eq!(feed.url, feeds[1].url);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn feeds_that_keep_failing_are_disabled(db: DatabaseShared) {
    let owner = server(&db, "owner", vec![]).await;
    let mut feed = RSSFeed::new("https://example.com/1".parse().unwrap(), owner.id);
    let mut conn = db.acquire().await.unwrap();
    rss::save(&mut conn, &mut feed).await.unwrap();
    let fail = async |feed: &RSSFeed| rss::add_failure(&db, feed, 2).await.unwrap();

    // Only failures in a row count
    assert!(!fail(&feed).await);
    rss::clear_failures(&db, feed.id).await.unwrap();
    assert!(!fail(&feed).await);

    // A fetch of the old address says nothing about the new one
    let mut moved = feed.clone();
    moved.url = "https://example.com/2".parse().unwrap();
    assert!(!fail(&moved).await);
    assert_eq!(rss::find_active(&db, false, 5).await.unwrap().len(), 1);

    assert!(fail(&feed).await);
    assert!(rss::find_active(&db, false, 5).await.unwrap().is_empty());
    let feed = rss::find_by_ids(&db, &[feed.id]).await.unwrap().remove(0);
    assert_eq!((feed.enabled, feed.failures), (false, 2));
    // Told only once
    assert!(!fail(&feed).await);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn invites_are_found_from_both_sides(db: DatabaseShared) {
    let first = server(&db, "first", vec![]).await;
    let second = server(&db, "second", vec![]).await;
    let source = project(&db, &first, "Source", 1).await;
    let target = project(&db, &second, "Target", 1).await;
    let unrelated = project(&db, &second, "Unrelated", 1).await;

    let invite = ServerCollaborationInvite::new(
        ServerCollaborationInviteSource::new(first.id, source.id),
        ServerCollaborationInviteTarget::new_with_project(second.id, target.id),
    );
    collabs::insert_invite(&db, &invite).await.unwrap();

    for (project, found) in [(&source, 1), (&target, 1), (&unrelated, 0)] {
        let invites = collabs::find_invites_by_projects(&db, &[project.id])
            .await
            .unwrap();
        assert_eq!(invites.len(), found, "{}", project.title);
    }
    for server in [&first, &second] {
        let invites = collabs::find_invites_by_servers(&db, &[server.id])
            .await
            .unwrap();
        assert_eq!(invites.len(), 1, "{}", server.name);
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn deleting_rss_feed_removes_lonely_integrations(db: DatabaseShared) {
    let owner = server(&db, "owner", vec![]).await;
    let mut feed = RSSFeed::new("https://example.com/rss".parse().unwrap(), owner.id);
    feed.integrations.push(IntegrationId::new(
        "channel-1",
        IntegrationType::DiscordChannel,
    ));
    let mut conn = db.acquire().await.unwrap();
    rss::save(&mut conn, &mut feed).await.unwrap();

    rss::delete(&mut conn, feed.id).await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM integrations WHERE kind = 'discord_channel' AND external_id = 'channel-1'",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn integration_metadata_cache_respects_max_age(db: DatabaseShared) {
    let max_age = jiff::SignedDuration::from_hours(6);
    assert!(
        integrations::get_cached_metadata(&db, IntegrationType::ProviderAnilist, "42", max_age)
            .await
            .unwrap()
            .is_none()
    );

    let meta = serde_json::json!({ "title": "Frieren" });
    integrations::set_metadata(&db, IntegrationType::ProviderAnilist, "42", &meta)
        .await
        .unwrap();
    assert_eq!(
        integrations::get_cached_metadata(&db, IntegrationType::ProviderAnilist, "42", max_age)
            .await
            .unwrap(),
        Some(meta.clone())
    );

    sqlx::query(
        "UPDATE integrations SET updated = now() - interval '7 hours' WHERE external_id = '42'",
    )
    .execute(&db)
    .await
    .unwrap();
    assert!(
        integrations::get_cached_metadata(&db, IntegrationType::ProviderAnilist, "42", max_age)
            .await
            .unwrap()
            .is_none()
    );

    let refreshed = serde_json::json!({ "title": "Frieren S2" });
    integrations::set_metadata(&db, IntegrationType::ProviderAnilist, "42", &refreshed)
        .await
        .unwrap();
    assert_eq!(
        integrations::get_cached_metadata(&db, IntegrationType::ProviderAnilist, "42", max_age)
            .await
            .unwrap(),
        Some(refreshed)
    );
}
