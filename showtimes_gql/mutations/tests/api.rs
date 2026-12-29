//! Tests that go through the GraphQL API, each one gets its own empty database

use std::{collections::HashSet, sync::Arc};

use async_graphql::{EmptySubscription, Request, Schema, UploadValue, Variables};
use serde_json::{Value, json};
use showtimes_db::{
    DatabaseShared, MIGRATOR, collabs, m::*, premiums, projects, rss, servers, users,
};
use showtimes_gql_common::data_loader::*;
use showtimes_gql_mutations::MutationRoot;
use showtimes_gql_queries::QueryRoot;
use showtimes_session::{ShowtimesAudience, ShowtimesUserClaims, ShowtimesUserSession};
use showtimes_shared::Config;

struct Api {
    db: DatabaseShared,
    schema: Schema<QueryRoot, MutationRoot, EmptySubscription>,
}

impl Api {
    fn new(db: DatabaseShared) -> Self {
        let config: Config = toml::from_str(include_str!("../../../config.toml.example")).unwrap();
        let storage = std::env::temp_dir().join(format!(
            "showtimes-test-{}",
            showtimes_shared::ulid_serializer::default()
        ));
        let storage = showtimes_fs::FsPool::LocalFs(showtimes_fs::local::LocalFs::new(storage));

        let mut schema = Schema::build(QueryRoot, MutationRoot, EmptySubscription)
            .data(db.clone())
            .data(Arc::new(config))
            .data(Arc::new(storage));
        macro_rules! loaders {
            ($($loader:ident),+) => {$(
                schema = schema.data(start($loader::new(&db)));
            )+};
        }
        loaders!(
            UserDataLoader,
            ProjectDataLoader,
            ServerDataLoader,
            ServerSyncLoader,
            ServerInviteLoader,
            RSSFeedLoader,
            ServerPremiumLoader
        );
        let schema = schema.finish();
        Self { db, schema }
    }

    /// The data of the response, or the code of the first error
    async fn run_as(
        &self,
        user: &User,
        session: ShowtimesUserSession,
        query: &str,
    ) -> Result<Value, i64> {
        let request = Request::new(query).data(user.clone()).data(session);
        let response = serde_json::to_value(self.schema.execute(request).await).unwrap();
        match response.pointer("/errors/0") {
            None => Ok(response["data"].clone()),
            Some(error) => Err(error
                .pointer("/extensions/code")
                .and_then(|code| code.as_i64())
                .unwrap_or_else(|| panic!("Error without a code: {error}"))),
        }
    }

    /// The way the bot does it: with the master key, for a user or as the stubbed owner
    async fn run_as_bot(&self, user: &User, query: &str) -> Result<Value, i64> {
        let claims = ShowtimesUserClaims::new_api(String::new(), ShowtimesAudience::MasterKey);
        self.run_as(user, ShowtimesUserSession::new("", claims), query)
            .await
    }

    async fn run(&self, user: &User, query: &str) -> Result<Value, i64> {
        let claims = ShowtimesUserClaims::new_api(user.id.to_string(), ShowtimesAudience::User);
        self.run_as(user, ShowtimesUserSession::new("", claims), query)
            .await
    }

    async fn user(&self, name: &str) -> User {
        let mut user = User::new(name.to_string(), Some(DiscordUser::new(name, name)));
        let mut conn = self.db.acquire().await.unwrap();
        users::save(&mut conn, &mut user).await.unwrap();
        user
    }

    async fn server(&self, owner: &User) -> Server {
        let owner = ServerUser::new(owner.id, UserPrivilege::Owner);
        let mut server = Server::new("A server", vec![owner]);
        self.save_server(&mut server).await;
        server
    }

    async fn save_server(&self, server: &mut Server) {
        let mut conn = self.db.acquire().await.unwrap();
        servers::save(&mut conn, server).await.unwrap();
    }

    async fn project(&self, server: &Server) -> Project {
        let kind = ProjectType::Series;
        let roles = kind.kind().default_roles();
        let poster = Poster::default();
        let mut project =
            Project::new_with_poster_roles("A project", kind, server.id, poster, roles).unwrap();
        project.add_progress_with_number_and_date(1, jiff::Timestamp::from_second(1000).unwrap());
        project.add_progress_with_number(2);
        let mut conn = self.db.acquire().await.unwrap();
        projects::save(&mut conn, &mut project).await.unwrap();
        project
    }

    async fn reload(&self, project: &Project) -> Project {
        let mut found = projects::find_by_ids(&self.db, &[project.id])
            .await
            .unwrap();
        found.pop().unwrap()
    }

    /// The kinds of the saved events, oldest first
    async fn events(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT kind FROM events ORDER BY id")
            .fetch_all(&self.db)
            .await
            .unwrap()
    }

    /// What changed in this project, oldest first
    async fn changes(&self, project: &Project) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT data FROM events WHERE kind = 'project_changed' AND project_id = $1
            ORDER BY id",
        )
        .bind(showtimes_shared::ulid_to_uuid(project.id))
        .fetch_all(&self.db)
        .await
        .unwrap()
    }

    /// Two projects of different servers and owners, kept in sync
    async fn collaboration(&self) -> [(User, Project); 2] {
        let mut result = vec![];
        for name in ["first", "second"] {
            let owner = self.user(name).await;
            let server = self.server(&owner).await;
            result.push((owner, self.project(&server).await));
        }
        let [first, second] = <[_; 2]>::try_from(result).unwrap();

        let invite = self
            .run(
                &first.0,
                &format!(
                    r#"mutation {{ collaborateProjects(input: {{
                        project: "{}", targetProject: "{}", targetServer: "{}"
                    }}) {{ id }} }}"#,
                    first.1.id, second.1.id, second.1.creator
                ),
            )
            .await
            .unwrap();
        let accept = format!(
            "mutation {{ collaborateAccept(id: {}) {{ id }} }}",
            invite["collaborateProjects"]["id"]
        );
        // The one who asked cannot answer, and it can only be answered once
        assert_eq!(self.run(&first.0, &accept).await, Err(1005));
        self.run(&second.0, &accept).await.unwrap();
        assert_eq!(self.run(&second.0, &accept).await, Err(5001));

        [first, second]
    }
}

fn set_progress(project: &Project, item: &str) -> String {
    format!(
        r#"mutation {{ updateProject(id: "{}", input: {{ progress: [{{ {item} }}] }}) {{ id }} }}"#,
        project.id
    )
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn progress_only_changes_what_was_asked(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;

    let query = set_progress(
        &project,
        r#"number: 1, statuses: [{ role: "TL", finished: true }]"#,
    );
    api.run(&owner, &query).await.unwrap();

    let saved = api.reload(&project).await;
    let done: Vec<&str> = saved.progress[0]
        .statuses
        .iter()
        .filter(|s| s.finished())
        .map(|s| s.key())
        .collect();
    assert_eq!(done, ["TL"]);
    assert_eq!(
        saved.progress[0].scheduled_at,
        project.progress[0].scheduled_at
    );
    assert!(!saved.progress[1].statuses.iter().any(|s| s.finished()));
    assert_eq!(api.events().await, ["project_changed"]);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn changes_need_the_right_privilege(db: DatabaseShared) {
    let api = Api::new(db);
    let [owner, outsider, manager] = [
        api.user("owner").await,
        api.user("outsider").await,
        api.user("manager").await,
    ];
    let mut server = api.server(&owner).await;
    let project = api.project(&server).await;
    let other_project = api.project(&server).await;
    let mut member = ServerUser::new(manager.id, UserPrivilege::ProjectManager);
    member.extras.push(project.id);
    server.owners.push(member);
    api.save_server(&mut server).await;

    let finish = "number: 1, finished: true";
    let delete_project = format!(
        r#"mutation {{ deleteProject(id: "{}") {{ success }} }}"#,
        project.id
    );
    let delete_server = format!(
        r#"mutation {{ deleteServer(id: "{}") {{ success }} }}"#,
        server.id
    );
    let rename = format!(
        r#"mutation {{ updateServer(id: "{}", input: {{ name: "Renamed" }}) {{ id }} }}"#,
        server.id
    );

    for query in [
        &set_progress(&project, finish),
        &delete_project,
        &delete_server,
        &rename,
    ] {
        assert_eq!(api.run(&outsider, query).await, Err(1005), "{query}");
    }
    // A project manager only has the projects that were given to them
    api.run(&manager, &set_progress(&project, finish))
        .await
        .unwrap();
    for query in [
        &set_progress(&other_project, finish),
        &delete_project,
        &delete_server,
        &rename,
    ] {
        assert_eq!(api.run(&manager, query).await, Err(1005), "{query}");
    }

    // Someone else's projects and servers do not show up either
    let query = "{ projects { nodes { id } pageInfo { total } } servers { nodes { id } } }";
    let seen = api.run(&outsider, query).await.unwrap();
    assert_eq!(seen["projects"]["nodes"], json!([]));
    assert_eq!(seen["projects"]["pageInfo"]["total"], json!(0));
    assert_eq!(seen["servers"]["nodes"], json!([]));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn only_the_status_of_an_archived_project_can_change(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    let set_status = |status: &str| {
        format!(
            r#"mutation {{ updateProject(id: "{}", input: {{ status: {status} }}) {{ status }} }}"#,
            project.id
        )
    };
    let finish = set_progress(&project, "number: 1, finished: true");
    let add = format!(
        r#"mutation {{ updateProjectProgressAddAuto(id: "{}", total: 2) {{ id }} }}"#,
        project.id
    );

    api.run(&owner, &set_status("ARCHIVED")).await.unwrap();
    assert_eq!(api.run(&owner, &finish).await, Err(3004));
    assert_eq!(api.run(&owner, &add).await, Err(3004));
    assert_eq!(api.run(&owner, &set_status("ARCHIVED")).await, Err(3004));

    api.run(&owner, &set_status("ACTIVE")).await.unwrap();
    api.run(&owner, &finish).await.unwrap();
    api.run(&owner, &add).await.unwrap();
    assert_eq!(api.reload(&project).await.progress.len(), 4);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_collaboration_shares_progress_until_it_ends(db: DatabaseShared) {
    let api = Api::new(db);
    let [(first_owner, first), (second_owner, second)] = api.collaboration().await;

    api.run(
        &second_owner,
        &set_progress(&second, "number: 2, finished: true"),
    )
    .await
    .unwrap();
    assert!(api.reload(&first).await.progress[1].is_finished());

    let sync = collabs::find_syncs_by_projects(&api.db, &[first.id])
        .await
        .unwrap()
        .pop()
        .unwrap();
    let together =
        "{ servers { nodes { collaboratingProjects { id collaboration { servers { id } } } } } }";
    let found = api.run(&first_owner, together).await.unwrap();
    assert_eq!(
        found["servers"]["nodes"][0]["collaboratingProjects"],
        json!([{
            "id": first.id.to_string(),
            "collaboration": { "servers": [{ "id": second.creator.to_string() }] },
        }])
    );

    let unlink = format!(
        r#"mutation {{ collaborateDelete(id: "{}", target: "{}") {{ success }} }}"#,
        sync.id, first.id
    );
    assert_eq!(api.run(&second_owner, &unlink).await, Err(1005));
    api.run(&first_owner, &unlink).await.unwrap();

    api.run(
        &second_owner,
        &set_progress(&second, "number: 1, finished: true"),
    )
    .await
    .unwrap();
    assert!(!api.reload(&first).await.progress[0].is_finished());
    let events = api.events().await;
    assert_eq!(
        events
            .iter()
            .filter(|e| *e == "collaboration_deleted")
            .count(),
        1
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn accepting_without_a_project_copies_it(db: DatabaseShared) {
    let api = Api::new(db);
    let [owner, other_owner] = [api.user("first").await, api.user("second").await];
    let [server, other_server] = [api.server(&owner).await, api.server(&other_owner).await];
    let project = api.project(&server).await;

    let invite = format!(
        r#"mutation {{ collaborateProjects(input: {{
            project: "{}", targetServer: "{}"
        }}) {{ id }} }}"#,
        project.id, other_server.id
    );
    let invite = api.run(&owner, &invite).await.unwrap();
    let accept = format!(
        "mutation {{ collaborateAccept(id: {}) {{ id }} }}",
        invite["collaborateProjects"]["id"]
    );
    api.run(&other_owner, &accept).await.unwrap();

    let copies = projects::find_by_servers(&api.db, &[other_server.id])
        .await
        .unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(
        api.events().await,
        [
            "collaboration_created",
            "project_created",
            "collaboration_accepted"
        ]
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn an_invite_finds_the_same_series(db: DatabaseShared) {
    let api = Api::new(db);
    let [owner, other_owner] = [api.user("first").await, api.user("second").await];
    let [server, mut other] = [api.server(&owner).await, api.server(&other_owner).await];
    other.integrations = vec![IntegrationId::new(
        "42".to_string(),
        IntegrationType::DiscordGuild,
    )];
    api.save_server(&mut other).await;
    let [mut project, mut same] = [api.project(&server).await, api.project(&other).await];
    let anilist = IntegrationId::new("154587".to_string(), IntegrationType::ProviderAnilist);
    for project in [&mut project, &mut same] {
        project.integrations = vec![anilist.clone()];
        let mut conn = api.db.acquire().await.unwrap();
        projects::save(&mut conn, project).await.unwrap();
    }

    // Everyone can look up a server by either ID or its name
    for (query, count) in [
        (other.id.to_string().as_str(), 1),
        (" 42 ", 1),
        ("SERV", 2),
        ("4", 0),
        ("%", 0),
        (" ", 0),
    ] {
        let search = format!(r#"{{ searchServers(query: "{query}") {{ id name }} }}"#);
        let found = api.run(&owner, &search).await.unwrap();
        let found = found["searchServers"].as_array().unwrap();
        assert_eq!(found.len(), count, "{query}");
    }
    // The full list has only their own ones, also when searching
    let search = r#"{ servers(search: "serv") { nodes { id } } }"#;
    let found = api.run(&owner, search).await.unwrap();
    assert_eq!(found["servers"]["nodes"].as_array().unwrap().len(), 1);

    let invite = |server: showtimes_shared::ulid::Ulid| {
        format!(
            r#"mutation {{ collaborateProjects(input: {{ project: "{}", targetServer: "{server}" }})
                {{ id target {{ project {{ id }} }} }} }}"#,
            project.id
        )
    };
    assert_eq!(api.run(&owner, &invite(server.id)).await, Err(4002));
    let sent = api.run(&owner, &invite(other.id)).await.unwrap();
    let target = sent.pointer("/collaborateProjects/target/project/id");
    assert_eq!(target, Some(&json!(same.id.to_string())));
    assert_eq!(api.run(&owner, &invite(other.id)).await, Err(5002));

    let accept = format!(
        "mutation {{ collaborateAccept(id: {}) {{ id }} }}",
        sent["collaborateProjects"]["id"]
    );
    api.run(&other_owner, &accept).await.unwrap();
    let theirs = projects::find_by_servers(&api.db, &[other.id]).await;
    assert_eq!(theirs.unwrap().len(), 1);
    assert_eq!(api.run(&owner, &invite(other.id)).await, Err(4002));
}

/// The changes without what is the same for all of them
fn only_changes(events: &[Value]) -> Vec<Value> {
    let mut events = events.to_vec();
    for event in &mut events {
        let event = event.as_object_mut().unwrap();
        for key in ["project", "server", "batch", "silent"] {
            assert!(event.remove(key).is_some(), "{key}");
        }
    }
    events
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn each_change_is_its_own_event(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;

    let staff = format!(
        r#"mutation {{ updateProject(id: "{}", input: {{
            title: "Renamed", aliases: ["Other"], posterColor: 1,
            assignees: [{{ role: "TL", id: "{}" }}],
            roles: [
                {{ role: {{ key: "NEW", name: "New" }}, action: ADD }},
                {{ role: {{ key: "ED", name: "Editing" }}, action: UPDATE }},
                {{ role: {{ key: "QC", name: "Gone" }}, action: REMOVE }}
            ]
        }}) {{ id }} }}"#,
        project.id, owner.id
    );
    api.run(&owner, &staff).await.unwrap();
    // A role that was just added can be marked too
    let item = set_progress(
        &project,
        r#"number: 1, silent: true, finished: true, delayReason: "Busy",
        scheduledAt: "1970-01-02T00:00:00Z",
        statuses: [{ role: "TL", finished: true }, { role: "NEW", finished: true }]"#,
    );
    api.run(&owner, &item).await.unwrap();
    // Nothing is different the second time
    api.run(&owner, &item).await.unwrap();
    for query in [
        set_progress(&project, "number: 1, unsetDelay: true"),
        format!(
            r#"mutation {{ updateProjectProgressRemove(id: "{}", numbers: [2, 9]) {{ id }} }}"#,
            project.id
        ),
        format!(
            r#"mutation {{ updateProjectProgressAddAuto(id: "{}", total: 1) {{ id }} }}"#,
            project.id
        ),
        format!(
            r#"mutation {{ updateProject(id: "{}", input: {{ status: PAUSED }}) {{ id }} }}"#,
            project.id
        ),
    ] {
        api.run(&owner, &query).await.unwrap();
    }

    let old_name = |key| {
        project
            .roles
            .iter()
            .find(|r| r.key() == key)
            .unwrap()
            .name()
    };
    let events = api.changes(&project).await;
    let mut expected = json!([
        { "type": "renamed", "old_title": "A project", "new_title": "Renamed" },
        { "type": "aliases_changed", "old_aliases": [], "new_aliases": ["Other"] },
        { "type": "role_removed", "key": "QC", "name": old_name("QC"), "user": null },
        { "type": "role_renamed", "key": "ED", "old_name": old_name("ED"), "new_name": "Editing" },
        { "type": "role_added", "key": "NEW", "name": "New" },
        { "type": "staff_changed", "role": "TL", "old_user": null, "new_user": owner.id.to_string() },
        { "type": "poster_changed", "poster": serde_json::to_value(&project.poster).unwrap() },
        {
            "type": "progress_rescheduled", "number": 1,
            "old_scheduled_at": "1970-01-01T00:16:40Z", "new_scheduled_at": "1970-01-02T00:00:00Z"
        },
        { "type": "progress_delay_changed", "number": 1, "old_reason": null, "new_reason": "Busy" },
        {
            "type": "progress_role_changed", "number": 1, "role": "TL", "finished": true,
            "user": owner.id.to_string()
        },
        {
            "type": "progress_role_changed", "number": 1, "role": "NEW", "finished": true,
            "user": null
        },
        {
            "type": "progress_release_changed", "number": 1, "released": true,
            "scheduled_at": "1970-01-02T00:00:00Z", "url": null
        },
        { "type": "progress_delay_changed", "number": 1, "old_reason": "Busy", "new_reason": null },
        { "type": "progress_removed", "number": 2 },
        { "type": "progress_added", "number": 2, "scheduled_at": "1970-01-09T00:00:00Z" },
        { "type": "status_changed", "old_status": "active", "new_status": "paused" },
    ]);
    expected[6]["poster"]["color"] = json!(1);
    assert_eq!(json!(only_changes(&events)), expected);

    let silent: Vec<_> = events.iter().map(|e| e["silent"] == true).collect();
    assert!(silent[7..12].iter().all(|s| *s));
    assert_eq!(silent.iter().filter(|s| **s).count(), 5);
    let batches: HashSet<_> = events.iter().map(|e| e["batch"].to_string()).collect();
    assert_eq!(batches.len(), 6);

    // The same through the API
    let query = r#"{ events { projectChanged(id: "00000000000000000000000000") {
        kind
        data { id serverId server { name } project { title } change {
            __typename
            ... on ProjectStaffChangedGQL { role oldUser { id } newUser { id } }
            ... on ProgressReleaseChangedGQL { number released scheduledAt }
        } }
    } } }"#;
    assert_eq!(api.run(&owner, query).await, Err(1005));
    let log = api.run(&User::stub_owner(), query).await.unwrap();
    let log = log["events"]["projectChanged"].as_array().unwrap();
    assert_eq!(log.len(), events.len());
    assert_eq!(
        log[5],
        json!({ "kind": "PROJECT_CHANGED", "data": {
            "id": project.id.to_string(),
            "serverId": server.id.to_string(),
            "server": { "name": "A server" },
            "project": { "title": "Renamed" },
            "change": {
                "__typename": "ProjectStaffChangedGQL", "role": "TL",
                "oldUser": null, "newUser": { "id": owner.id.to_string() }
            }
        } })
    );
    assert_eq!(log[11]["data"]["change"]["released"], true);

    // And in the log for admins, the newest first
    let query = r#"{ events { log(kind: PROJECT_CHANGED, perPage: 2) {
        nodes { kind actor actorUser { id } user { id } server { name } project { title } data }
        pageInfo { total nextCursor }
    } } }"#;
    assert_eq!(api.run(&owner, query).await, Err(1005));
    let log = api.run(&User::stub_owner(), query).await.unwrap();
    let log = &log["events"]["log"];
    assert_eq!(log["pageInfo"]["total"], events.len());
    assert!(log["pageInfo"]["nextCursor"].is_string());
    assert_eq!(log["nodes"].as_array().unwrap().len(), 2);
    let newest = &log["nodes"][0];
    assert_eq!(newest["data"], *events.last().unwrap());
    assert_eq!(newest["actor"], owner.id.to_string());
    assert_eq!(newest["actorUser"]["id"], newest["actor"]);
    assert_eq!(newest["project"]["title"], "Renamed");
    assert_eq!(newest["server"]["name"], "A server");
    assert_eq!(newest["user"], Value::Null);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn shared_changes_are_one_batch_and_quiet_in_an_archive(db: DatabaseShared) {
    let api = Api::new(db);
    let [(owner, project), (other_owner, other)] = api.collaboration().await;
    let archive = format!(
        r#"mutation {{ updateProject(id: "{}", input: {{ status: ARCHIVED }}) {{ id }} }}"#,
        other.id
    );
    api.run(&other_owner, &archive).await.unwrap();
    let release = set_progress(&project, "number: 1, finished: true");
    api.run(&owner, &release).await.unwrap();

    let [event] = <[Value; 1]>::try_from(api.changes(&project).await).unwrap();
    let [_, other_event] = <[Value; 2]>::try_from(api.changes(&other).await).unwrap();
    assert_eq!(event["batch"], other_event["batch"]);
    assert_eq!(event["silent"], false);
    assert_eq!(other_event["silent"], true);
    assert_eq!(other_event["server"], other.creator.to_string());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn todo_lists_and_chosen_dates(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let stranger = api.user("stranger").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    let titles = async |user: &User, todo: &str| {
        let query =
            format!("{{ projects(todo: {todo}) {{ nodes {{ title }} pageInfo {{ total }} }} }}");
        let found = api.run(user, &query).await.unwrap();
        found["projects"]["pageInfo"]["total"].as_u64().unwrap()
    };
    assert_eq!(titles(&owner, "MINE").await, 0);
    let assign = format!(
        r#"mutation {{ updateProject(id: "{}", input: {{ assignees: [{{ role: "TL", id: "{}" }}] }}) {{ id }} }}"#,
        project.id, owner.id
    );
    api.run(&owner, &assign).await.unwrap();
    assert_eq!(titles(&owner, "MINE").await, 1);
    let statuses: Vec<_> = project
        .roles
        .iter()
        .map(|role| format!(r#"{{ role: "{}", finished: true }}"#, role.key()))
        .collect();
    let all_done = format!("number: 1, statuses: [{}]", statuses.join(", "));
    api.run(&owner, &set_progress(&project, &all_done))
        .await
        .unwrap();
    assert_eq!(titles(&owner, "MINE").await, 0);
    assert_eq!(titles(&owner, "RELEASE").await, 1);
    // Still only what they can see
    assert_eq!(titles(&stranger, "RELEASE").await, 0);

    let date = r#"number: 1, scheduledAt: "1970-01-02T00:00:00Z""#;
    api.run(&owner, &set_progress(&project, date))
        .await
        .unwrap();
    let query = format!(
        r#"{{ projects(ids: ["{}"]) {{ nodes {{ progress {{ scheduledManually }} }} }} }}"#,
        project.id
    );
    let found = api.run(&owner, &query).await.unwrap();
    let progress = &found["projects"]["nodes"][0]["progress"];
    assert_eq!(progress[0]["scheduledManually"], true);
    assert_eq!(progress[1]["scheduledManually"], false);

    // Removed on purpose, so an update does not bring it back
    let removed = "number: 1, unsetSchedule: true";
    api.run(&owner, &set_progress(&project, removed))
        .await
        .unwrap();
    let query = query.replace("scheduledManually", "scheduledAt scheduledManually");
    let found = api.run(&owner, &query).await.unwrap();
    let item = &found["projects"]["nodes"][0]["progress"][0];
    assert_eq!(item["scheduledAt"], Value::Null);
    assert_eq!(item["scheduledManually"], true);
    let follow = "number: 1, followSource: true";
    api.run(&owner, &set_progress(&project, follow))
        .await
        .unwrap();
    let found = api.run(&owner, &query).await.unwrap();
    let item = &found["projects"]["nodes"][0]["progress"][0];
    assert_eq!(item["scheduledManually"], false);

    // Filtering users is still only for admins
    let users = "{ users(registered: true) { nodes { id } } }";
    assert_eq!(api.run(&owner, users).await, Err(1005));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_substitute_may_only_do_their_episode(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let helper = api.user("helper").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    let set = |number: u32, status: &str| {
        set_progress(&project, &format!("number: {number}, statuses: [{status}]"))
    };
    let tasks = async |user: &User| {
        let query =
            "{ episodes(todo: MINE) { total nodes { project { id } progress { number } } } }";
        api.run(user, query).await.unwrap()["episodes"].take()
    };

    // Nobody can choose themselves
    let choose = set(
        1,
        &format!(r#"{{ role: "TL", substitute: "{}" }}"#, helper.id),
    );
    assert!(api.run(&helper, &choose).await.is_err());
    assert_eq!(tasks(&helper).await["total"], 0);
    api.run(&owner, &choose).await.unwrap();
    let expected = json!({
        "total": 1,
        "nodes": [{ "project": { "id": project.id.to_string() }, "progress": { "number": 1 } }],
    });
    assert_eq!(tasks(&helper).await, expected);

    let done = |number, role| set(number, &format!(r#"{{ role: "{role}", finished: true }}"#));
    assert!(api.run(&helper, &done(2, "TL")).await.is_err());
    assert!(api.run(&helper, &done(1, "QC")).await.is_err());
    // Also not someone else instead of them
    let other = set(1, r#"{ role: "TL", finished: true, substitute: null }"#);
    assert!(api.run(&helper, &other).await.is_err());
    let release = set_progress(&project, "number: 1, finished: true");
    assert!(api.run(&helper, &release).await.is_err());
    api.run(&helper, &done(1, "TL")).await.unwrap();
    assert_eq!(tasks(&helper).await["total"], 0);

    // The QC of an episode can release it, and no other one
    let choose = set(
        1,
        &format!(r#"{{ role: "QC", substitute: "{}" }}"#, helper.id),
    );
    api.run(&owner, &choose).await.unwrap();
    let other = set_progress(&project, "number: 2, finished: true");
    assert!(api.run(&helper, &other).await.is_err());
    api.run(&helper, &release).await.unwrap();
    // Taking it back keeps what was marked
    api.run(&owner, &set(1, r#"{ role: "TL", substitute: null }"#))
        .await
        .unwrap();
    let query = format!(
        r#"{{ projects(ids: ["{}"]) {{ nodes {{ progress {{ statuses {{ role {{ key }} finished substitute {{ id }} }} }} }} }} }}"#,
        project.id
    );
    let found = api.run(&owner, &query).await.unwrap();
    let status = &found["projects"]["nodes"][0]["progress"][0]["statuses"][0];
    assert_eq!(
        *status,
        json!({ "role": { "key": "TL" }, "finished": true, "substitute": null })
    );
    let changes: Vec<String> = sqlx::query_scalar(
        "SELECT data->>'role' FROM events WHERE change_type = 'progress_staff_changed' ORDER BY id",
    )
    .fetch_all(&api.db)
    .await
    .unwrap();
    assert_eq!(changes, ["TL", "QC", "TL"]);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_key_of_a_calendar_is_only_shown_once(db: DatabaseShared) {
    let api = Api::new(db);
    let alice = api.user("alice").await;
    let bob = api.user("bob").await;
    let has = async |user: &User| {
        let found = api.run(user, "{ current { user { hasCalendar } } }").await;
        found.unwrap()["current"]["user"]["hasCalendar"].take()
    };
    let created = api
        .run(&alice, "mutation { createCalendar }")
        .await
        .unwrap();
    let path = created["createCalendar"].as_str().unwrap();
    let key = path.strip_prefix("/calendar/").unwrap();
    let key = key.strip_suffix(".ics").unwrap();
    let stored: String = sqlx::query_scalar("SELECT key_hash FROM user_calendars")
        .fetch_one(&api.db)
        .await
        .unwrap();
    assert!(!stored.contains(key));
    assert_eq!(
        (has(&alice).await, has(&bob).await),
        (json!(true), json!(false))
    );
    // It is no API key
    let key = showtimes_shared::APIKey::from_string(format!("nsh_{key}")).unwrap();
    let found = users::find_by_api_keys(&api.db, &[key]).await.unwrap();
    assert!(found.is_empty());

    let delete = "mutation { deleteCalendar { success } }";
    api.run(&bob, delete).await.unwrap();
    assert_eq!(has(&alice).await, true);
    api.run(&alice, delete).await.unwrap();
    assert_eq!(has(&alice).await, false);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn admins_can_clean_up_and_look_up_users(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let mut admin = api.user("admin").await;
    admin.kind = UserKind::Admin;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    sqlx::query(
        "INSERT INTO users (id, username, registered, created, updated)
        SELECT uuidv7(), 'ghost', false, now() - interval '1 week', now() FROM generate_series(1, 3)",
    )
    .execute(&api.db)
    .await
    .unwrap();
    // One of them is still needed
    sqlx::query(
        "UPDATE project_roles SET assignee_id = (SELECT id FROM users WHERE username = 'ghost' LIMIT 1)
        WHERE key = 'TL'",
    )
    .execute(&api.db)
    .await
    .unwrap();

    let delete = "mutation { deleteUnusedUsers }";
    assert_eq!(api.run(&owner, delete).await, Err(1005));
    let done = api.run(&admin, delete).await.unwrap();
    assert_eq!(done["deleteUnusedUsers"], 2);
    let done = api.run(&admin, delete).await.unwrap();
    assert_eq!(done["deleteUnusedUsers"], 0);
    let left = "{ users { nodes { username } } }";
    let left = api.run(&admin, left).await.unwrap();
    let names = left["users"]["nodes"].as_array().unwrap();
    assert_eq!(names.iter().filter(|u| u["username"] == "ghost").count(), 1);

    // The servers of someone else are only for admins
    let servers = async |asks: &User, member: &User| {
        let query = format!(
            r#"{{ servers(member: "{}") {{ nodes {{ id }} }} }}"#,
            member.id
        );
        let found = api.run(asks, &query).await.unwrap();
        found["servers"]["nodes"].as_array().unwrap().len()
    };
    assert_eq!(servers(&admin, &owner).await, 1);
    assert_eq!(servers(&admin, &admin).await, 0);
    let stranger = api.user("stranger").await;
    assert_eq!(servers(&stranger, &owner).await, 0);

    // How much someone does is private
    let query = format!(
        r#"{{ projects(ids: ["{}"]) {{ nodes {{ assignees {{ user {{ work {{ projects }} lastActive }} }} }} }} }}"#,
        project.id
    );
    let found = api.run(&owner, &query).await.unwrap();
    let person = &found["projects"]["nodes"][0]["assignees"][0]["user"];
    assert_eq!(*person, json!({ "work": null, "lastActive": null }));
    let query = format!(
        r#"{{ users(ids: ["{}"]) {{ nodes {{ work {{ servers projects }} hasPassword passkeys {{ id }} email apiKey {{ id }} }} }} }}"#,
        owner.id
    );
    let found = api.run(&admin, &query).await.unwrap();
    let work = json!({ "servers": 1, "projects": 0 });
    let expected = json!({
        "work": work, "hasPassword": false, "passkeys": [], "email": null, "apiKey": null
    });
    assert_eq!(found["users"]["nodes"][0], expected);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_release_can_have_a_link(db: DatabaseShared) {
    let api = Api::new(db);
    let [(owner, project), (_, other)] = api.collaboration().await;
    let run = async |item: &str| api.run(&owner, &set_progress(&project, item)).await;
    let link = async |project| api.reload(project).await.progress[0].release_url.clone();

    // Nothing to find yet
    let url = r#"releaseUrl: " https://example.com/a b\n""#;
    run(&format!("number: 1, {url}")).await.unwrap();
    assert_eq!(link(&project).await, None);

    run(&format!("number: 1, finished: true, {url}"))
        .await
        .unwrap();
    let saved = Some("https://example.com/a%20b".to_string());
    assert_eq!(link(&project).await, saved);
    assert_eq!(link(&other).await, saved);
    assert_eq!(api.changes(&project).await[0]["url"], json!(saved));

    for bad in ["javascript:alert(1)", "example.com", "magnet:?xt=a"] {
        // Refused while reading the input, before there is an error code
        let query = set_progress(&project, &format!(r#"number: 1, releaseUrl: "{bad}""#));
        let response = api.schema.execute(Request::new(query)).await;
        assert!(
            response.errors[0].message.contains("http or https"),
            "{bad}"
        );
    }
    assert_eq!(link(&project).await, saved);
    run(r#"number: 1, releaseUrl: """#).await.unwrap();
    assert_eq!(link(&project).await, None);

    run(&format!("number: 1, {url}")).await.unwrap();
    run("number: 1, finished: false").await.unwrap();
    assert_eq!(link(&project).await, None);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_log_of_a_server_shows_nothing_of_others(db: DatabaseShared) {
    let api = Api::new(db);
    let [(owner, project), (other_owner, other)] = api.collaboration().await;
    let log = |server: showtimes_shared::ulid::Ulid| {
        format!(
            r#"{{ serverEvents(id: "{server}") {{
                nodes {{ kind byOutsider actor actorUser {{ id }} server {{ id }} project {{ id }} partners data }}
                pageInfo {{ total nextCursor }}
            }} }}"#
        )
    };

    // Shared, so this changes the project of the other server too
    let done = set_progress(&project, "number: 1, finished: true");
    api.run(&owner, &done).await.unwrap();
    // Belongs to no server
    let rename = r#"mutation { updateUser(input: { username: "renamed" }) { id } }"#;
    api.run(&owner, rename).await.unwrap();

    let own = api.run(&owner, &log(project.creator)).await.unwrap();
    let own = own["serverEvents"]["nodes"].as_array().unwrap().clone();
    let kinds: Vec<_> = own.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["PROJECT_CHANGED", "COLLABORATION_CREATED"]);
    for event in &own {
        assert_eq!(event["byOutsider"], false);
        assert_eq!(event["actorUser"]["id"], owner.id.to_string());
    }

    let theirs = api.run(&other_owner, &log(other.creator)).await.unwrap();
    assert_eq!(theirs["serverEvents"]["pageInfo"]["total"], 2);
    let nodes = theirs["serverEvents"]["nodes"].as_array().unwrap();
    // The other one did this, but nobody here may know who
    assert_eq!(nodes[0]["kind"], "PROJECT_CHANGED");
    assert_eq!(nodes[0]["byOutsider"], true);
    assert_eq!(nodes[0]["actor"], Value::Null);
    assert_eq!(nodes[0]["actorUser"], Value::Null);
    assert_eq!(nodes[1]["kind"], "COLLABORATION_ACCEPTED");
    assert_eq!(nodes[1]["actor"], other_owner.id.to_string());
    // Only the name of the other server
    assert_eq!(nodes[1]["partners"], json!(["A server"]));
    assert_eq!(own[1]["partners"], json!(["A server"]));
    // Nothing in the whole answer belongs to someone else
    for (events, server, project) in [
        (&own, &project.creator, &project),
        (nodes, &other.creator, &other),
    ] {
        for event in events {
            assert_eq!(event["server"]["id"], server.to_string());
            assert_eq!(event["project"]["id"], project.id.to_string());
        }
    }
    let answer = theirs.to_string();
    for id in [owner.id, project.id, project.creator] {
        assert!(!answer.contains(&id.to_string()));
    }

    // The names of who was added, and of who was removed since then
    let person = api.user("person").await;
    for change in [
        "setServerMember(privilege: MANAGER, ",
        "removeServerMember(",
    ] {
        let change = format!(
            r#"mutation {{ {change}id: "{}", userId: "{}") {{ id }} }}"#,
            project.creator, person.id
        );
        api.run(&owner, &change).await.unwrap();
        let query = format!(
            r#"{{ serverEvents(id: "{}") {{ nodes {{ people {{ id username }} }} }} }}"#,
            project.creator
        );
        let found = api.run(&owner, &query).await.unwrap();
        let mut names: Vec<_> = found["serverEvents"]["nodes"][0]["people"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["username"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        assert_eq!(names, ["person", "renamed"]);
    }

    // Staff is shared too. Someone of the other server is only named as long as they have a role here
    let staff = |id: &str| {
        format!(
            r#"mutation {{ updateProject(id: "{}", input: {{ assignees: [{{ role: "TL", id: {id} }}] }}) {{ id }} }}"#,
            project.id
        )
    };
    let person_id = person.id.to_string();
    api.run(&owner, &staff(&format!("\"{person_id}\"")))
        .await
        .unwrap();
    let staffed = log(other.creator).replace("data }", "data people { username } }");
    let shown = api.run(&other_owner, &staffed).await.unwrap();
    let newest = &shown["serverEvents"]["nodes"][0];
    assert_eq!(newest["people"], json!([{ "username": "person" }]));
    assert_eq!(newest["data"]["new_user"], person_id);
    api.run(&owner, &staff("null")).await.unwrap();
    let hidden = api.run(&other_owner, &staffed).await.unwrap();
    let nodes = hidden["serverEvents"]["nodes"].as_array().unwrap();
    assert_eq!(nodes[0]["data"]["old_user"], "hidden");
    assert_eq!(nodes[1]["data"]["new_user"], "hidden");
    assert!(!hidden.to_string().contains(&person_id));
    assert!(!hidden.to_string().contains("\"person\""));

    let theirs = api.run(&other_owner, &log(other.creator)).await.unwrap();
    // An event of another server as the cursor does not open its log
    let foreign: uuid::Uuid = sqlx::query_scalar("SELECT id FROM events ORDER BY id DESC LIMIT 1")
        .fetch_one(&api.db)
        .await
        .unwrap();
    let from = format!(
        r#"serverEvents(cursor: "{}", "#,
        showtimes_shared::uuid_to_ulid(foreign)
    );
    let query = log(other.creator).replace("serverEvents(", &from);
    let page = api.run(&other_owner, &query).await.unwrap();
    assert_eq!(
        page["serverEvents"]["nodes"],
        theirs["serverEvents"]["nodes"]
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_log_tells_who_did_it_and_if_the_bot_was_used(db: DatabaseShared) {
    let api = Api::new(db);
    let mut owner = api.user("owner").await;
    owner.kind = UserKind::Owner;
    let server = api.server(&owner).await;
    let rename = |name: &str| {
        format!(
            r#"mutation {{ updateServer(id: "{}", input: {{ name: "{name}" }}) {{ id }} }}"#,
            server.id
        )
    };
    api.run(&owner, &rename("First")).await.unwrap();
    api.run_as_bot(&owner, &rename("Second")).await.unwrap();
    let bot = User::stub_owner();
    api.run_as_bot(&bot, &rename("Third")).await.unwrap();

    let log = "{ events { log { nodes { actor orchestrated actorUser { username } } } } }";
    let shown = api.run(&owner, log).await.unwrap();
    assert_eq!(
        shown["events"]["log"]["nodes"],
        json!([
            { "actor": null, "orchestrated": true, "actorUser": null },
            { "actor": owner.id.to_string(), "orchestrated": true, "actorUser": { "username": "owner" } },
            { "actor": owner.id.to_string(), "orchestrated": false, "actorUser": { "username": "owner" } },
        ])
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn only_admins_of_a_server_can_read_its_log(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let other_owner = api.user("other owner").await;
    api.server(&other_owner).await;
    let mut server = api.server(&owner).await;
    let mut members = vec![];
    for (name, privilege, allowed) in [
        ("admin", UserPrivilege::Admin, true),
        ("manager", UserPrivilege::Manager, false),
        ("project manager", UserPrivilege::ProjectManager, false),
    ] {
        let user = api.user(name).await;
        server.owners.push(ServerUser::new(user.id, privilege));
        members.push((user, allowed));
    }
    api.save_server(&mut server).await;
    members.extend([
        (owner, true),
        (User::stub_owner(), true),
        (other_owner, false),
        (api.user("stranger").await, false),
    ]);

    let query = format!(
        r#"{{ serverEvents(id: "{}") {{ nodes {{ id }} }} }}"#,
        server.id
    );
    for (user, allowed) in &members {
        let answer = api.run(user, &query).await;
        assert_eq!(answer.is_ok(), *allowed, "{}", user.username);
        if !allowed {
            assert_eq!(answer, Err(1005), "{}", user.username);
        }
        // Being an admin of a server does not open the log of everything
        let all = api.run(user, "{ events { log { nodes { id } } } }").await;
        assert_eq!(all.is_ok(), user.kind == UserKind::Owner);
    }
    let response = api.schema.execute(Request::new(query)).await;
    assert!(!response.errors.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_deleted_server_takes_everything_with_it(db: DatabaseShared) {
    let api = Api::new(db);
    let [(owner, project), (_, other)] = api.collaboration().await;

    let delete = format!(
        r#"mutation {{ deleteServer(id: "{}") {{ success }} }}"#,
        project.creator
    );
    api.run(&owner, &delete).await.unwrap();

    assert!(
        projects::find_by_ids(&api.db, &[project.id])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        collabs::find_syncs_by_projects(&api.db, &[other.id])
            .await
            .unwrap()
            .is_empty()
    );
    api.reload(&other).await;
    let events = api.events().await;
    assert_eq!(
        events[events.len() - 3..],
        ["collaboration_deleted", "project_deleted", "server_deleted"]
    );
    let deleted: Value =
        sqlx::query_scalar("SELECT data FROM events WHERE kind = 'project_deleted'")
            .fetch_one(&api.db)
            .await
            .unwrap();
    assert_eq!(
        deleted,
        json!({
            "id": project.id.to_string(),
            "server": project.creator.to_string(),
            "title": "A project",
            "integrations": [],
            "shared": false
        })
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn users_cannot_reach_other_accounts(db: DatabaseShared) {
    let api = Api::new(db);
    let user = api.user("user").await;
    let other = api.user("other").await;

    let session = format!(
        r#"mutation {{ createSession(id: "{}") {{ token }} }}"#,
        other.id
    );
    assert_eq!(api.run(&user, &session).await, Err(1005));
    let key = format!(
        r#"mutation {{ createAPIKey(id: "{}", name: "x") {{ apiKey }} }}"#,
        other.id
    );
    assert_eq!(api.run(&user, &key).await, Err(1004));
    let promote = "mutation { updateUser(input: { kind: ADMIN }) { id } }";
    assert_eq!(api.run(&user, promote).await, Err(1005));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn api_keys_work_within_their_limits_and_stay_secret(db: DatabaseShared) {
    let api = Api::new(db);
    let user = api.user("user").await;

    let created = api
        .run(
            &user,
            r#"mutation { createAPIKey(name: " My bot ", input: [QUERY_SERVERS]) { apiKey } }"#,
        )
        .await
        .unwrap();
    let key = created["createAPIKey"]["apiKey"].as_str().unwrap();

    let parsed = showtimes_shared::APIKey::from_string(key).unwrap();
    let found = users::find_by_api_keys(&api.db, &[parsed]).await.unwrap();
    assert_eq!(found[0].id, user.id);

    let claims = ShowtimesUserClaims::new_api(key.to_string(), ShowtimesAudience::APIKey);
    let session = || ShowtimesUserSession::new("", claims.clone());
    let servers = "{ servers { nodes { id } } }";
    api.run_as(&found[0], session(), servers).await.unwrap();
    let projects = "{ projects { nodes { id } } }";
    assert_eq!(api.run_as(&found[0], session(), projects).await, Err(133));

    // A key cannot make a stronger one, or remove others
    let id = found[0].api_key[0].id;
    let create = r#"mutation { createAPIKey(name: "x", input: [MANAGE_USERS]) { id } }"#;
    let delete = |user: &User| {
        format!(
            r#"mutation {{ deleteAPIKey(id: "{id}", userId: "{}") {{ success }} }}"#,
            user.id
        )
    };
    for query in [create, &delete(&user)] {
        assert_eq!(api.run_as(&found[0], session(), query).await, Err(134));
    }
    let other = api.user("other").await;
    assert_eq!(api.run(&other, &delete(&user)).await, Err(1004));
    assert_eq!(api.run(&other, &delete(&other)).await, Err(132));

    let events: Vec<String> = sqlx::query_scalar("SELECT data::text FROM events")
        .fetch_all(&api.db)
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert!(!events[0].contains(key));

    // Admins do not even see the hash, and their API keys cannot read the log
    let log = "{ events { log { nodes { user { id } data } } } }";
    let shown = api.run(&User::stub_owner(), log).await.unwrap();
    let shown = &shown["events"]["log"]["nodes"][0];
    assert_eq!(shown["user"]["id"], user.id.to_string());
    assert_eq!(shown["data"]["after"]["api_key"][0]["name"], "My bot");
    assert_eq!(shown["data"]["after"]["api_key"][0].get("key"), None);
    let mut admin = found[0].clone();
    admin.kind = UserKind::Admin;
    assert_eq!(api.run_as(&admin, session(), log).await, Err(134));

    let user = found.into_iter().next().unwrap();
    let list = "{ current { user { apiKey { id name apiKey capabilities } } } }";
    let listed = api.run(&user, list).await.unwrap();
    let expected = json!([{ "id": id.to_string(), "name": "My bot", "apiKey": null, "capabilities": ["QUERY_SERVERS"] }]);
    assert_eq!(listed["current"]["user"]["apiKey"], expected);
    api.run(&user, &delete(&user)).await.unwrap();
    let found = users::find_by_api_keys(&api.db, &[parsed]).await.unwrap();
    assert!(found.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn premium_decides_how_many_feeds_are_enabled(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let mut admin = api.user("admin").await;
    admin.kind = UserKind::Admin;
    let server = api.server(&owner).await;

    let mut feeds = vec![];
    for number in 0..3 {
        let url = format!("https://example.com/{number}").parse().unwrap();
        let mut feed = RSSFeed::new(url, server.id);
        feed.enabled = number < 2;
        let mut conn = api.db.acquire().await.unwrap();
        rss::save(&mut conn, &mut feed).await.unwrap();
        feeds.push(feed);
    }
    let enable = format!(
        r#"mutation {{ updateRssFeed(id: "{}", input: {{ enable: true }}) {{ id }} }}"#,
        feeds[2].id
    );
    assert_eq!(api.run(&owner, &enable).await, Err(7024));
    // An empty message sends only the embed
    let silence = format!(
        r#"mutation {{ updateRssFeed(id: "{}", input: {{ display: {{ message: "" }} }}) {{
            display {{ message }}
        }} }}"#,
        feeds[2].id
    );
    let silenced = api.run(&owner, &silence).await.unwrap();
    assert_eq!(silenced["updateRssFeed"]["display"]["message"], json!(null));

    let give = |seconds: i64| {
        format!(
            r#"mutation {{ addServerPremium(id: "{}", seconds: {seconds}) {{ id }} }}"#,
            server.id
        )
    };
    let ends_at = async || {
        let premiums = premiums::find_by_servers(&api.db, &[server.id]).await;
        let [premium] = <[ServerPremium; 1]>::try_from(premiums.unwrap()).unwrap();
        premium.ends_at
    };
    assert_eq!(api.run(&owner, &give(86_400)).await, Err(1005));
    let premium = api.run(&admin, &give(86_400)).await.unwrap();
    let first_end = ends_at().await;
    // More time goes on top of what is left
    api.run(&admin, &give(86_400)).await.unwrap();
    assert_eq!(
        ends_at().await,
        first_end + jiff::SignedDuration::from_hours(24)
    );
    api.run(&admin, &give(1_000_000_000_000)).await.unwrap();
    assert_eq!(ends_at().await.to_string(), "9999-12-30T22:00:00.999999Z");
    api.run(&owner, &enable).await.unwrap();

    let take = format!(
        "mutation {{ deleteServerPremium(id: {}) {{ success }} }}",
        premium["addServerPremium"]["id"]
    );
    api.run(&admin, &take).await.unwrap();
    let feeds = rss::find_by_servers(&api.db, &[server.id]).await.unwrap();
    let enabled: Vec<bool> = feeds.iter().map(|f| f.enabled).collect();
    assert_eq!(enabled, [true, true, false]);
    // The log says that it was turned off together with the premium time
    let off: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT data->>'id' FROM events
        WHERE kind = 'feed_updated' AND data->'after' = '{\"enabled\": false}' AND server_id = $1",
    )
    .bind(showtimes_shared::ulid_to_uuid(server.id))
    .fetch_all(&api.db)
    .await
    .unwrap();
    assert_eq!(off, [Some(feeds[2].id.to_string())]);

    let log: Vec<(Option<String>, Option<i64>)> = sqlx::query_as(
        "SELECT actor, (data->>'added_seconds')::bigint FROM events
        WHERE kind = 'server_premium_changed' ORDER BY id",
    )
    .fetch_all(&api.db)
    .await
    .unwrap();
    let admin = Some(admin.id.to_string());
    let expected = [Some(86_400), Some(86_400), Some(1_000_000_000_000), None];
    assert_eq!(log, expected.map(|seconds| (admin.clone(), seconds)));
}

/// The address of a feed that works, on this machine
async fn working_feed() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let _ = stream.read(&mut [0; 1024]).await;
            let feed = r#"<rss version="2.0"><channel><title>A</title></channel></rss>"#;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{feed}",
                feed.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    format!("http://127.0.0.1:{port}/rss")
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_log_has_changes_of_feeds_without_their_keys(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let feed = working_feed().await;

    let create = format!(
        r#"mutation {{ createRssFeed(input: {{ server: "{}", url: "{feed}?passkey=secret" }}) {{ id }} }}"#,
        server.id
    );
    let created = api.run(&owner, &create).await.unwrap();
    let id = created["createRssFeed"]["id"].as_str().unwrap();
    let update = |input: &str| {
        format!(r#"mutation {{ updateRssFeed(id: "{id}", input: {{ {input} }}) {{ id }} }}"#)
    };
    api.run(&owner, &update("enable: false")).await.unwrap();
    // Nothing is different after this one
    api.run(&owner, &update("enable: false")).await.unwrap();
    let new_url = format!(r#"url: "{feed}?passkey=another-secret""#);
    api.run(&owner, &update(&new_url)).await.unwrap();
    let delete = format!(r#"mutation {{ deleteRssFeed(id: "{id}") {{ success }} }}"#);
    api.run(&owner, &delete).await.unwrap();

    let log = format!(
        r#"{{ serverEvents(id: "{}") {{ nodes {{ kind data }} }} }}"#,
        server.id
    );
    let log = api.run(&owner, &log).await.unwrap();
    let url = format!("{feed}?…");
    let about = json!({ "id": id, "url": url });
    let disabled = json!({
        "id": id, "url": url, "before": { "enabled": true }, "after": { "enabled": false },
    });
    assert_eq!(
        log["serverEvents"]["nodes"],
        json!([
            { "kind": "FEED_DELETED", "data": about },
            { "kind": "FEED_UPDATED", "data": about },
            { "kind": "FEED_UPDATED", "data": disabled },
            { "kind": "FEED_CREATED", "data": about },
        ])
    );
}

/// Everything the staff editor can do, and moving a release
#[sqlx::test(migrator = "MIGRATOR")]
async fn the_log_has_every_change_of_roles(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    // Runs a change, and returns the data of its events without what is the same in all of them
    let change = async |input: &str| {
        let (id, input) = (project.id, input);
        let update =
            format!(r#"mutation {{ updateProject(id: "{id}", input: {{ {input} }}) {{ id }} }}"#);
        sqlx::query("DELETE FROM events")
            .execute(&api.db)
            .await
            .unwrap();
        api.run(&owner, &update).await.unwrap();
        let data: Vec<Value> = sqlx::query_scalar(
            "SELECT data - 'project' - 'server' - 'batch' - 'silent' FROM events ORDER BY id",
        )
        .fetch_all(&api.db)
        .await
        .unwrap();
        data
    };

    let translate = |list: &str| {
        format!(
            r#"roles: [{{ action: UPDATE, role: {{ key: "TL", name: "Translator", order: 0, translations: [{list}] }} }}]"#
        )
    };
    change(&translate("")).await;
    let id = r#"{ locale: "id", name: "Penerjemah" }"#;
    assert_eq!(
        change(&translate(id)).await,
        [json!({
            "type": "role_translated", "role": "TL", "old_translations": [],
            "new_translations": [{ "locale": "id", "name": "Penerjemah" }],
        })]
    );
    assert!(change(&translate(id)).await.is_empty());

    let assign = format!(r#"assignees: [{{ role: "TL", id: "{}" }}]"#, owner.id);
    let owner_id = owner.id.to_string();
    assert_eq!(
        change(&assign).await,
        [json!({ "type": "staff_changed", "role": "TL", "old_user": null, "new_user": owner_id })]
    );

    let last = project.roles.iter().max().unwrap();
    let first = format!(
        r#"roles: [{{ action: UPDATE, role: {{ key: "{}", name: "{}", order: -1 }} }}]"#,
        last.key(),
        last.name()
    );
    let moved = change(&first).await;
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0]["type"], "roles_reordered");
    assert_eq!(moved[0]["old_order"][0], "TL");
    assert_eq!(moved[0]["new_order"][0], last.key());
    assert_eq!(moved[0]["new_order"][1], "TL");

    // The others stay in their order, so this is only one change
    let remove = r#"roles: [{ action: REMOVE, role: { key: "TL", name: "Translator" } }]"#;
    assert_eq!(
        change(remove).await,
        [json!({ "type": "role_removed", "key": "TL", "name": "Translator", "user": owner_id })]
    );

    let link =
        |url: &str| format!(r#"progress: [{{ number: 1, finished: true, releaseUrl: "{url}" }}]"#);
    let released = change(&link("https://example.com/1")).await;
    assert_eq!(released.len(), 1);
    assert_eq!(released[0]["type"], "progress_release_changed");
    assert_eq!(
        change(&link("https://example.com/2")).await,
        [json!({
            "type": "progress_link_changed", "number": 1,
            "old_url": "https://example.com/1", "new_url": "https://example.com/2",
        })]
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_feed_that_was_given_up_can_be_fixed(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let working = working_feed().await;

    // Returns if it is enabled after the change, and how many failures are left
    let update = async |failures: i32, others: usize, input: String| {
        sqlx::query("DELETE FROM rss_feeds")
            .execute(&api.db)
            .await
            .unwrap();
        let mut conn = api.db.acquire().await.unwrap();
        for number in 0..others {
            let url = format!("https://example.com/{number}").parse().unwrap();
            let mut other = RSSFeed::new(url, server.id);
            rss::save(&mut conn, &mut other).await.unwrap();
        }
        let mut feed = RSSFeed::new("https://example.com/gone".parse().unwrap(), server.id);
        feed.enabled = false;
        feed.failures = failures;
        rss::save(&mut conn, &mut feed).await.unwrap();

        let query = format!(
            r#"mutation {{ updateRssFeed(id: "{}", input: {{ {input} }}) {{ id }} }}"#,
            feed.id
        );
        api.run(&owner, &query).await.unwrap();
        let feed = rss::find_by_ids(&api.db, &[feed.id]).await.unwrap();
        (feed[0].enabled, feed[0].failures)
    };
    let new_url = format!(r#"url: "{working}""#);

    assert_eq!(update(9, 0, new_url.clone()).await, (true, 0));
    assert_eq!(update(9, 0, "enable: true".to_string()).await, (true, 0));
    // Other changes do not fix it
    let message = r#"display: { message: "A" }"#.to_string();
    assert_eq!(update(9, 0, message).await, (false, 9));
    // Someone disabled this one on purpose
    assert_eq!(update(0, 0, new_url.clone()).await, (false, 0));
    // The limit still counts
    assert_eq!(update(9, 2, new_url).await, (false, 0));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn staff_can_only_do_their_own_part(db: DatabaseShared) {
    let api = Api::new(db);
    let [owner, translator, checker] = [
        api.user("owner").await,
        api.user("translator").await,
        api.user("checker").await,
    ];
    let server = api.server(&owner).await;
    let mut project = api.project(&server).await;
    let other_project = api.project(&server).await;
    for assignee in &mut project.assignees {
        match assignee.key() {
            "TL" => assignee.set_actor(Some(translator.id)),
            "QC" => assignee.set_actor(Some(checker.id)),
            _ => {}
        }
    }
    let mut conn = api.db.acquire().await.unwrap();
    projects::save(&mut conn, &mut project).await.unwrap();
    drop(conn);

    let translated = r#"number: 1, statuses: [{ role: "TL", finished: true }]"#;
    let checked = r#"number: 1, finished: true, statuses: [{ role: "QC", finished: true }]"#;
    api.run(&translator, &set_progress(&project, translated))
        .await
        .unwrap();
    api.run(&checker, &set_progress(&project, checked))
        .await
        .unwrap();
    assert!(api.reload(&project).await.progress[0].is_finished());
    let delayed = r#"number: 2, delayReason: "Busy", silent: true"#;
    api.run(&checker, &set_progress(&project, delayed))
        .await
        .unwrap();

    for (user, item) in [
        // Not their role, also not hidden next to their own
        (&translator, checked),
        (&translator, "number: 1, finished: false"),
        (
            &translator,
            r#"number: 1, statuses: [{ role: "TL", finished: false }, { role: "ED", finished: true }]"#,
        ),
        (&checker, translated),
        (&translator, r#"number: 1, delayReason: "Busy""#),
        (&translator, "number: 1, unsetDelay: true"),
        (
            &translator,
            r#"number: 1, releaseUrl: "https://example.com""#,
        ),
        // Nothing else of the item
        (
            &checker,
            r#"number: 1, scheduledAt: "2026-01-01T00:00:00Z""#,
        ),
        (&checker, r#"number: 1, title: "Mine""#),
    ] {
        let query = set_progress(&project, item);
        assert_eq!(api.run(user, &query).await, Err(1005), "{item}");
    }
    // Nothing else of the project, and no other project
    let query = format!(
        r#"mutation {{ updateProject(id: "{}", input: {{
            title: "Mine", progress: [{{ {translated} }}]
        }}) {{ id }} }}"#,
        project.id
    );
    assert_eq!(api.run(&translator, &query).await, Err(1005));
    let query = set_progress(&other_project, translated);
    assert_eq!(api.run(&translator, &query).await, Err(1005));
    let saved = api.reload(&project).await;
    assert_eq!(saved.title, "A project");
    assert!(saved.progress[0].is_finished());

    // They see the project, but not the rest of the server
    let seen = api.run(&translator, "{ projects { nodes { id } } }").await;
    let expected = json!([{ "id": project.id.to_string() }]);
    assert_eq!(seen.unwrap()["projects"]["nodes"], expected);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn members_are_managed_from_above(db: DatabaseShared) {
    let api = Api::new(db);
    let [owner, admin, manager, outsider] = [
        api.user("owner").await,
        api.user("admin").await,
        api.user("manager").await,
        api.user("outsider").await,
    ];
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    let elsewhere = api.project(&api.server(&outsider).await).await;
    let set = |user: &User, privilege: &str, projects: &str| {
        format!(
            r#"mutation {{ setServerMember(
                id: "{}", userId: "{}", privilege: {privilege}, projectIds: [{projects}]
            ) {{ owners {{ user {{ id }} privilege }} }} }}"#,
            server.id, user.id
        )
    };
    let remove = |user: &User| {
        format!(
            r#"mutation {{ removeServerMember(id: "{}", userId: "{}") {{ id }} }}"#,
            server.id, user.id
        )
    };

    assert_eq!(
        api.run(&outsider, &set(&outsider, "ADMIN", "")).await,
        Err(1005)
    );
    api.run(&owner, &set(&admin, "ADMIN", "")).await.unwrap();
    let projects = format!(r#""{}""#, project.id);
    let result = api
        .run(&admin, &set(&manager, "PROJECT_MANAGER", &projects))
        .await
        .unwrap();
    assert_eq!(
        result["setServerMember"]["owners"][2],
        json!({
            "user": { "id": manager.id.to_string() }, "privilege": "PROJECT_MANAGER"
        })
    );

    let found = servers::find_by_ids(&api.db, &[server.id]).await.unwrap();
    assert_eq!(found[0].owners[2].extras, [project.id]);

    // Not above or beside, and not higher than yourself
    for (user, query) in [
        (&admin, set(&owner, "MANAGER", "")),
        (&admin, set(&admin, "OWNER", "")),
        (&admin, set(&manager, "ADMIN", "")),
        (&admin, remove(&owner)),
        (&manager, set(&outsider, "PROJECT_MANAGER", "")),
        (&manager, remove(&admin)),
        (&outsider, remove(&outsider)),
    ] {
        assert_eq!(api.run(user, &query).await, Err(1005), "{query}");
    }
    // Only projects of this server, and only for project managers
    let projects = format!(r#""{}""#, elsewhere.id);
    let query = set(&manager, "PROJECT_MANAGER", &projects);
    assert_eq!(api.run(&owner, &query).await, Err(3001));
    let projects = format!(r#""{}""#, project.id);
    let query = set(&manager, "MANAGER", &projects);
    assert_eq!(api.run(&owner, &query).await, Err(102));
    let nobody = User::stub();
    let query = set(&nobody, "MANAGER", "");
    assert_eq!(api.run(&owner, &query).await, Err(1001));

    // Leaving is fine, but someone has to own the server
    api.run(&manager, &remove(&manager)).await.unwrap();
    assert_eq!(api.run(&owner, &remove(&owner)).await, Err(102));
    api.run(&owner, &set(&admin, "OWNER", "")).await.unwrap();
    let found = servers::find_by_ids(&api.db, &[server.id]).await.unwrap();
    let members: Vec<_> = found[0]
        .owners
        .iter()
        .map(|o| (o.id, o.privilege))
        .collect();
    assert_eq!(
        members,
        [
            (owner.id, UserPrivilege::Admin),
            (admin.id, UserPrivilege::Owner)
        ]
    );
    api.run(&owner, &remove(&owner)).await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_bot_finds_servers_and_people_by_discord_id(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    api.server(&owner).await;
    let guild = IntegrationId::new("42".to_string(), IntegrationType::DiscordGuild);
    let member = ServerUser::new(owner.id, UserPrivilege::Owner);
    let mut server = Server::new("On Discord", vec![member]).with_integration(guild);
    api.save_server(&mut server).await;
    let bot = User::stub_owner();

    let find = |id: &str| {
        format!(
            r#"{{ servers(integration: {{ id: "{id}", kind: DISCORD_GUILD }}) {{ nodes {{ name }} }} }}"#
        )
    };
    let found = api.run(&bot, &find("42")).await.unwrap();
    assert_eq!(found["servers"]["nodes"], json!([{ "name": "On Discord" }]));
    let found = api.run(&bot, &find("4")).await.unwrap();
    assert_eq!(found["servers"]["nodes"], json!([]));
    // It is no way around the permissions
    let outsider = api.user("outsider").await;
    let found = api.run(&outsider, &find("42")).await.unwrap();
    assert_eq!(found["servers"]["nodes"], json!([]));

    let ensure = |id: &str| {
        format!(
            r#"mutation {{ ensureDiscordUser(id: "{id}", username: "someone") {{ id registered }} }}"#
        )
    };
    assert_eq!(api.run(&owner, &ensure("1")).await, Err(1005));
    assert_eq!(api.run(&bot, &ensure("not an id")).await, Err(102));
    let (first, second) = (ensure("1"), ensure("1"));
    let (first, second) = tokio::join!(api.run(&bot, &first), api.run(&bot, &second));
    let first = first.unwrap();
    assert_eq!(first["ensureDiscordUser"]["registered"], json!(false));
    assert_eq!(first, second.unwrap());
    assert_eq!(api.events().await, ["user_created"]);

    // The bot knows who owns a Discord server, so it can add one for them
    let create = |guild: &str, name: &str| {
        format!(
            r#"mutation {{ createServer(input: {{ name: "{name}", owner: {}, integrations: [
                {{ id: "{guild}", kind: DISCORD_GUILD, action: ADD }}
            ] }}) {{ id owners {{ user {{ id }} }} }} }}"#,
            first["ensureDiscordUser"]["id"]
        )
    };
    // Discord allows names from 2 to 100 characters
    let long_name = "名".repeat(100);
    assert_eq!(api.run(&bot, &create("42", "AB")).await, Err(2002));
    let created = api.run(&bot, &create("43", &long_name)).await.unwrap();
    assert_eq!(
        created["createServer"]["owners"][0]["user"]["id"],
        first["ensureDiscordUser"]["id"]
    );

    // It also knows people by their Discord ID, other members do not see it
    let member = api.user("member").await;
    let add = format!(
        r#"mutation {{ setServerMember(id: {}, userId: "{}", privilege: MANAGER) {{ id }} }}"#,
        created["createServer"]["id"], member.id
    );
    api.run(&bot, &add).await.unwrap();
    let query = format!(
        "{{ servers(ids: [{}]) {{ nodes {{ owners {{ user {{ discord {{ id }} }} }} }} }} }}",
        created["createServer"]["id"]
    );
    for (user, expected) in [(&bot, json!({ "id": "1" })), (&member, json!(null))] {
        let found = api.run(user, &query).await.unwrap();
        assert_eq!(
            found["servers"]["nodes"][0]["owners"][0]["user"]["discord"],
            expected
        );
    }
}

/// The bot has the rights to change all of FansubDB
#[sqlx::test(migrator = "MIGRATOR")]
async fn only_the_bot_links_to_fansubdb(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    let link = |action: &str| {
        format!(
            r#"mutation {{ updateProject(id: "{}", input: {{ integrations: [
                {{ id: "7", kind: FANSUBDB_PROJECT_ID, action: {action} }}
            ] }}) {{ id }} }}"#,
            project.id
        )
    };
    assert_eq!(api.run(&owner, &link("ADD")).await, Err(1005));
    api.run(&User::stub_owner(), &link("ADD")).await.unwrap();
    assert_eq!(api.reload(&project).await.integrations.len(), 1);
    api.run(&owner, &link("REMOVE")).await.unwrap();
    assert_eq!(api.reload(&project).await.integrations.len(), 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn feeds_and_invites_are_only_for_who_manages_them(db: DatabaseShared) {
    let api = Api::new(db);
    let [owner, other, manager, outsider] = [
        api.user("owner").await,
        api.user("other").await,
        api.user("manager").await,
        api.user("outsider").await,
    ];
    let mut server = api.server(&owner).await;
    server
        .owners
        .push(ServerUser::new(manager.id, UserPrivilege::Manager));
    api.save_server(&mut server).await;
    let project = api.project(&server).await;
    let target = api.server(&other).await;
    let mut feed = RSSFeed::new("https://example.com/rss".parse().unwrap(), server.id);
    let mut conn = api.db.acquire().await.unwrap();
    rss::save(&mut conn, &mut feed).await.unwrap();
    let invite = format!(
        r#"mutation {{ collaborateProjects(input: {{ project: "{}", targetServer: "{}" }}) {{
            id
        }} }}"#,
        project.id, target.id
    );
    api.run(&owner, &invite).await.unwrap();

    let feeds = r#"{ servers { nodes { rssFeeds { url } } } }"#;
    let found = api.run(&owner, feeds).await.unwrap();
    assert_eq!(
        found["servers"]["nodes"][0]["rssFeeds"],
        json!([{ "url": "https://example.com/rss" }])
    );
    assert_eq!(api.run(&manager, feeds).await, Err(1005));
    // The server would fetch the address, so not for everyone either
    let preview = |url: &str| {
        format!(
            r#"mutation {{ previewRssUrl(server: "{}", url: "{url}") {{ fields {{ key }} }} }}"#,
            server.id
        )
    };
    let address = preview("http://127.0.0.1:1/rss");
    assert_eq!(api.run(&manager, &address).await, Err(1005));
    assert_eq!(api.run(&outsider, &address).await, Err(1005));
    assert_eq!(api.run(&owner, &address).await, Err(7021));
    assert_eq!(api.run(&owner, &preview("rss")).await, Err(7023));

    // Both sides see the invite
    let invites = r#"{ servers { nodes { collaborationInvites { source { project { id } } } } } }"#;
    for user in [&owner, &manager, &other] {
        let found = api.run(user, invites).await.unwrap();
        assert_eq!(
            found["servers"]["nodes"][0]["collaborationInvites"],
            json!([{ "source": { "project": { "id": project.id.to_string() } } }])
        );
    }

    // A server can also be reached through a project someone may see
    let found = api.run(&outsider, invites).await.unwrap();
    assert_eq!(found["servers"]["nodes"], json!([]));
    let through_invite = r#"{ servers { nodes { collaborationInvites {
        source { server { rssFeeds { url } } }
    } } } }"#;
    assert_eq!(api.run(&other, through_invite).await, Err(1005));
    let through_invite = through_invite.replace("rssFeeds { url }", "collaboratingProjects { id }");
    assert_eq!(api.run(&other, &through_invite).await, Err(1005));
}

/// Someone who never signs up, and only uses the bot
#[sqlx::test(migrator = "MIGRATOR")]
async fn a_ghost_can_mark_their_part_as_done(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    let translated = r#"number: 1, statuses: [{ role: "TL", finished: true }]"#;

    let ensure = r#"mutation { ensureDiscordUser(id: "42", username: "ghost") { id } }"#;
    let ghost = api.run(&User::stub_owner(), ensure).await.unwrap();
    let assign = format!(
        r#"mutation {{ updateProject(id: "{}", input: {{
            assignees: [{{ role: "TL", id: {} }}]
        }}) {{ id }} }}"#,
        project.id, ghost["ensureDiscordUser"]["id"]
    );
    api.run(&owner, &assign).await.unwrap();

    // This is who `X-Orchestrator: Discord 42` makes the request as
    let ids = ["42".to_string()];
    let mut found = users::find_by_discord_ids(&api.db, &ids).await.unwrap();
    let ghost = found.pop().unwrap();
    api.run(&ghost, &set_progress(&project, translated))
        .await
        .unwrap();
    let saved = api.reload(&project).await;
    assert!(saved.progress[0].statuses.iter().any(|s| s.finished()));
    let actor: Option<String> =
        sqlx::query_scalar("SELECT actor FROM events WHERE change_type = 'progress_role_changed'")
            .fetch_one(&api.db)
            .await
            .unwrap();
    assert_eq!(actor, Some(ghost.id.to_string()));
    let release = set_progress(&project, "number: 1, finished: true");
    assert_eq!(api.run(&ghost, &release).await, Err(1005));

    // Not telling anyone is fine, explaining a delay is up to the QC
    let quiet = r#"number: 2, silent: true, statuses: [{ role: "TL", finished: true }]"#;
    api.run(&ghost, &set_progress(&project, quiet))
        .await
        .unwrap();
    let delay = set_progress(&project, r#"number: 1, delayReason: "Sick""#);
    assert_eq!(api.run(&ghost, &delay).await, Err(1005));

    // They are still not registered
    let found = users::find_by_ids(&api.db, &[ghost.id]).await.unwrap();
    assert!(!found[0].registered);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_progress_item_can_have_a_title(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;

    for (title, saved) in [
        ("  Prologue ", Some("Prologue")),
        ("Prologue", Some("Prologue")),
        (" ", None),
    ] {
        let query = set_progress(&project, &format!(r#"number: 1, title: "{title}""#));
        api.run(&owner, &query).await.unwrap();
        let now = api.reload(&project).await.progress[0].title.clone();
        assert_eq!(now.as_deref(), saved);
    }
    // Setting the same title again changed nothing
    let changes = only_changes(&api.changes(&project).await);
    assert_eq!(
        changes,
        [
            json!({ "type": "progress_renamed", "number": 1, "old_title": null, "new_title": "Prologue" }),
            json!({ "type": "progress_renamed", "number": 1, "old_title": "Prologue", "new_title": null }),
        ]
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn roles_can_be_reordered(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;

    let first = project.roles[0].clone();
    let second = project.roles[1].clone();
    let query = format!(
        r#"mutation {{ updateProject(id: "{}", input: {{ roles: [
            {{ action: UPDATE, role: {{ key: "{}", name: "{}", order: 1 }} }},
            {{ action: UPDATE, role: {{ key: "{}", name: "{}", order: 0 }} }}
        ] }}) {{ assignees {{ role {{ key order }} }} }} }}"#,
        project.id,
        first.key(),
        first.name(),
        second.key(),
        second.name(),
    );
    let data = api.run(&owner, &query).await.unwrap();
    let assignees = data["updateProject"]["assignees"].as_array().unwrap();
    assert_eq!(assignees[0]["role"]["key"], second.key());
    assert_eq!(assignees[0]["role"]["order"], 0);
    assert_eq!(assignees[1]["role"]["key"], first.key());
    assert_eq!(assignees[1]["role"]["order"], 1);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_role_can_only_be_added_once(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    let add = |key: &str| {
        format!(
            r#"mutation {{ updateProject(id: "{}", input: {{
                roles: [{{ action: ADD, role: {{ key: "{key}", name: "New" }} }}],
                assignees: [{{ id: "{}", role: "{key}" }}]
            }}) {{ assignees {{ role {{ key }} user {{ id }} }} }} }}"#,
            project.id, owner.id
        )
    };
    let added = api.run(&owner, &add("NEW")).await.unwrap();
    let assignees = added["updateProject"]["assignees"].as_array().unwrap();
    let person = json!({ "role": { "key": "NEW" }, "user": { "id": owner.id.to_string() } });
    assert!(assignees.contains(&person));
    assert_eq!(api.run(&owner, &add("NEW")).await, Err(3007));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn people_of_a_server_and_search(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("Owner").await;
    let manager = api.user("bob").await;
    let staff = api.user("carol").await;
    api.user("dave").await;
    let mut server = api.server(&owner).await;
    server.add_owner(ServerUser::new(manager.id, UserPrivilege::ProjectManager));
    api.save_server(&mut server).await;
    let project = api.project(&server).await;
    let assign = format!(
        r#"mutation {{ updateProject(id: "{}", input: {{ assignees: [{{ id: "{}", role: "TL" }}] }}) {{ id }} }}"#,
        project.id, staff.id
    );
    api.run(&owner, &assign).await.unwrap();

    let people = format!(
        r#"{{ servers(ids: ["{}"]) {{ nodes {{ people {{ username }} }} }} }}"#,
        server.id
    );
    let result = api.run(&owner, &people).await.unwrap();
    let names = result.pointer("/servers/nodes/0/people").unwrap();
    let expected = json!([{ "username": "bob" }, { "username": "carol" }, { "username": "Owner" }]);
    assert_eq!(names, &expected);
    assert!(api.run(&manager, &people).await.is_ok());

    let search =
        |text: &str| format!(r#"{{ users(search: "{text}") {{ pageInfo {{ total }} }} }}"#);
    let admin = User::stub_owner();
    let total = |n: i64| Ok(json!({ "users": { "pageInfo": { "total": n } } }));
    assert_eq!(api.run(&admin, &search("ARO")).await, total(1));
    assert_eq!(api.run(&admin, &search("%")).await, total(0));
    assert_eq!(api.run(&admin, &search(" ")).await, total(4));
    // The Discord ID, which is the same as the name here
    assert_eq!(api.run(&admin, &search("dave")).await, total(1));
    assert_eq!(api.run(&owner, &search("dave")).await, Err(1005));
}

/// Runs a mutation with a picture as its `$image`
async fn upload_cover(api: &Api, user: &User, query: &str) -> Value {
    let image = "../../showtimes_metadata/tests/images/cover.png";
    let claims = ShowtimesUserClaims::new_api(user.id.to_string(), ShowtimesAudience::User);
    let mut request = Request::new(query)
        .variables(Variables::from_json(json!({ "image": null })))
        .data(user.clone())
        .data(ShowtimesUserSession::new("", claims));
    request.set_upload(
        "variables.image",
        UploadValue {
            filename: "cover.png".into(),
            content_type: None,
            content: std::fs::File::open(image).unwrap(),
        },
    );
    let response = api.schema.execute(request).await;
    assert!(response.is_ok(), "{:?}", response.errors);
    response.data.into_json().unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_new_poster_has_its_own_color(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let project = api.project(&server).await;
    let query = |more: &str| {
        format!(
            r#"mutation($image: Upload) {{ updateProject(id: "{}", input: {{ poster: $image {more} }}) {{ poster {{ color }} }} }}"#,
            project.id
        )
    };

    let image = std::fs::read("../../showtimes_metadata/tests/images/cover.png").unwrap();
    let color = showtimes_metadata::image::get_dominant_colors(&image).unwrap()[0];
    let color_of = |data: Value| data["updateProject"]["poster"]["color"].clone();
    // A chosen color wins, but only for that poster
    let chosen = upload_cover(&api, &owner, &query(", posterColor: 1")).await;
    assert_eq!(color_of(chosen), json!(1));
    let calculated = upload_cover(&api, &owner, &query("")).await;
    assert_eq!(color_of(calculated), json!(color));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_new_picture_has_a_new_address(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let query = format!(
        r#"mutation($image: Upload) {{ updateServer(id: "{}", input: {{ avatar: $image }}) {{ avatar {{ url }} }} }}"#,
        server.id
    );

    let mut urls = HashSet::new();
    for _ in 0..2 {
        let data = upload_cover(&api, &owner, &query).await;
        urls.insert(data["updateServer"]["avatar"]["url"].to_string());
    }
    // Browsers keep images for days
    assert_eq!(urls.len(), 2);
}

/// Acts like Anilist, Discord, and where both have their pictures
async fn fake_picture_sites() -> String {
    use axum::{Json, Router, http::StatusCode, routing};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let url = address.clone();
    // It does not know 2, and the cover of 3 is gone
    let anilist = |Json(request): Json<Value>| async move {
        assert_eq!(request["variables"]["ids"].as_array().unwrap().len(), 3);
        let media = |id: i32, name: &str| json!({ "id": id, "coverImage": { "medium": null, "large": format!("{url}/{name}"), "extraLarge": null } });
        Json(
            json!({ "data": { "Page": { "media": [media(1, "cover.png"), media(3, "gone.png")] } } }),
        )
    };
    let image =
        || async { std::fs::read("../../showtimes_metadata/tests/images/cover.png").unwrap() };
    let guild = |id: &'static str, icon: Option<&'static str>| {
        routing::get(move || async move { Json(json!({ "id": id, "icon": icon })) })
    };
    // Discord asks to wait once
    let has_waited = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let user = || async move {
        if has_waited.swap(true, std::sync::atomic::Ordering::SeqCst) {
            Ok(Json(json!({ "id": "200", "avatar": "abc" })))
        } else {
            Err((StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")]))
        }
    };
    let app = Router::new()
        .route("/", routing::post(anilist))
        .route("/users/200", routing::get(user))
        .route("/users/201", guild("201", None))
        .route("/avatars/200/abc.png", routing::get(image))
        .route("/cover.png", routing::get(image))
        .route("/icons/100/abc.png", routing::get(image))
        .route("/guilds/100", guild("100", Some("abc")))
        .route("/guilds/101", guild("101", None))
        .route(
            "/guilds/102",
            routing::get(|| async { StatusCode::BAD_GATEWAY }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await });
    address
}

/// Go through everything. Returns how many were checked and updated, and why others were not
async fn refresh(
    api: &Api,
    user: &User,
    name: &str,
    bot_token: Option<&str>,
    url: &str,
) -> Result<(u64, u64, Vec<(String, String)>), i64> {
    let anilist = Arc::new(showtimes_metadata::AnilistProvider::new().with_url(url));
    let discord = showtimes_session::oauth2::discord::DiscordClient::new("id", "secret")
        .with_bot_token(bot_token.map(str::to_string))
        .with_base_url(url);
    let discord = Arc::new(discord);
    let (mut checked, mut updated, mut failed) = (0, 0, Vec::new());
    let mut cursor = "null".to_string();
    loop {
        let claims = ShowtimesUserClaims::new_api(user.id.to_string(), ShowtimesAudience::User);
        let query = format!(
            "mutation {{ {name}(cursor: {cursor}) {{
                checked updated nextCursor failed {{ id reason }}
            }} }}"
        );
        let request = Request::new(query)
            .data(user.clone())
            .data(ShowtimesUserSession::new("", claims))
            .data(anilist.clone())
            .data(discord.clone());
        let response = serde_json::to_value(api.schema.execute(request).await).unwrap();
        if let Some(code) = response.pointer("/errors/0/extensions/code") {
            return Err(code.as_i64().unwrap());
        }
        let result = &response["data"][name];
        checked += result["checked"].as_u64().unwrap();
        updated += result["updated"].as_u64().unwrap();
        for failure in result["failed"].as_array().unwrap() {
            let text = |key: &str| failure[key].as_str().unwrap().to_string();
            failed.push((text("id"), text("reason")));
        }
        if result["nextCursor"].is_null() {
            return Ok((checked, updated, failed));
        }
        cursor = result["nextCursor"].to_string();
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn missing_covers_come_from_anilist(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let server = api.server(&owner).await;
    let url = fake_picture_sites().await;

    // The ones with a link are the oldest, so they are in the first request
    let mut projects = Vec::new();
    for number in 1..=12_u64 {
        let mut project = Project::new("A project", ProjectType::Series, server.id).unwrap();
        project.id = showtimes_shared::ulid::Ulid::from_parts(number, 0);
        if number <= 3 {
            let link = IntegrationId::new(number.to_string(), IntegrationType::ProviderAnilist);
            project.integrations.push(link);
        }
        let mut conn = api.db.acquire().await.unwrap();
        projects::save(&mut conn, &mut project).await.unwrap();
        projects.push(project);
    }
    let upload = format!(
        r#"mutation($image: Upload) {{ updateProject(id: "{}", input: {{ poster: $image }}) {{ id }} }}"#,
        projects[3].id
    );
    upload_cover(&api, &owner, &upload).await;
    let uploaded = api.reload(&projects[3]).await;

    let run = async |user: &User| refresh(&api, user, "refreshCovers", None, &url).await;
    assert_eq!(run(&owner).await, Err(1005));
    let admin = User::stub_owner();
    let (checked, updated, failed) = run(&admin).await.unwrap();
    assert_eq!((checked, updated), (12, 1));
    let reason = |project: &Project| {
        let id = project.id.to_string();
        let found = failed.iter().find(|(failed, _)| *failed == id);
        found.map(|(_, reason)| reason.as_str())
    };
    assert_eq!(reason(&projects[0]), None);
    assert_eq!(reason(&projects[1]), Some("NOT_FOUND"));
    assert_eq!(reason(&projects[2]), Some("FAILED"));
    assert_eq!(reason(&projects[3]), None);
    assert!(
        projects[4..]
            .iter()
            .all(|p| reason(p) == Some("NOT_LINKED"))
    );

    let fixed = api.reload(&projects[0]).await;
    assert!(fixed.poster.image.filename.starts_with("cover-"));
    assert!(fixed.poster.color.is_some());
    // It is no news about the project
    let changes = api.changes(&projects[0]).await;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["silent"], json!(true));
    assert_eq!(
        fixed.updated.as_microsecond(),
        projects[0].updated.as_microsecond()
    );
    let kept = api.reload(&projects[3]).await;
    assert_eq!(kept.poster.image.filename, uploaded.poster.image.filename);

    // Someone was faster, and theirs stays
    let old = &projects[0].poster.image;
    let set = projects::set_poster(&api.db, fixed.id, old, &Poster::default()).await;
    assert!(!set.unwrap());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn missing_server_pictures_come_from_discord(db: DatabaseShared) {
    let api = Api::new(db);
    let owner = api.user("owner").await;
    let url = fake_picture_sites().await;
    let mut servers = Vec::new();
    // The bot is not in the last one
    for guild in [None, Some("100"), Some("101"), Some("102"), Some("103")] {
        let mut server = api.server(&owner).await;
        let link = guild.map(|id| IntegrationId::new(id, IntegrationType::DiscordGuild));
        server.integrations.extend(link);
        api.save_server(&mut server).await;
        servers.push(server);
    }

    let name = "refreshServerAvatars";
    let admin = User::stub_owner();
    assert_eq!(
        refresh(&api, &owner, name, Some("token"), &url).await,
        Err(1005)
    );
    assert_eq!(refresh(&api, &admin, name, None, &url).await, Err(102));
    let run = async || refresh(&api, &admin, name, Some("token"), &url).await;
    let (checked, updated, mut failed) = run().await.unwrap();
    assert_eq!((checked, updated), (5, 1));
    let mut expected: Vec<(String, String)> = [
        (0, "NOT_LINKED"),
        (2, "NOT_FOUND"),
        (3, "FAILED"),
        (4, "NOT_FOUND"),
    ]
    .map(|(index, reason): (usize, &str)| (servers[index].id.to_string(), reason.to_string()))
    .into();
    failed.sort();
    expected.sort();
    assert_eq!(failed, expected);

    let found = servers::find_by_ids(&api.db, &[servers[1].id]).await;
    let avatar = found.unwrap().remove(0).avatar.unwrap();
    assert!(avatar.filename.starts_with("avatar-"));
    // Now it has one
    assert_eq!(run().await.unwrap().1, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn missing_user_pictures_come_from_discord(db: DatabaseShared) {
    let api = Api::new(db);
    let mut nobody = api.user("nobody").await;
    nobody.discord_meta = None;
    let mut conn = api.db.acquire().await.unwrap();
    users::save(&mut conn, &mut nobody).await.unwrap();
    let mut linked = Vec::new();
    for id in ["200", "201"] {
        let mut user = User::new(id.into(), Some(DiscordUser::new(id, id)));
        users::save(&mut conn, &mut user).await.unwrap();
        linked.push(user);
    }

    let url = fake_picture_sites().await;
    let name = "refreshUserAvatars";
    let admin = User::stub_owner();
    assert_eq!(
        refresh(&api, &nobody, name, Some("token"), &url).await,
        Err(1005)
    );
    assert_eq!(refresh(&api, &admin, name, None, &url).await, Err(102));
    let result = refresh(&api, &admin, name, Some("token"), &url).await;
    let (checked, updated, mut failed) = result.unwrap();
    assert_eq!((checked, updated), (3, 1));
    let mut expected = vec![
        (nobody.id.to_string(), "NOT_LINKED".to_string()),
        (linked[1].id.to_string(), "NOT_FOUND".to_string()),
    ];
    failed.sort();
    expected.sort();
    assert_eq!(failed, expected);
    let found = users::find_by_ids(&api.db, &[linked[0].id]).await;
    assert!(found.unwrap().remove(0).avatar.is_some());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn only_admins_write_news(db: DatabaseShared) {
    let api = Api::new(db);
    let user = api.user("user").await;
    let mut admin = api.user("admin").await;
    admin.kind = UserKind::Admin;
    let create = |input: &str| {
        format!("mutation {{ createNews(input: {{ {input} }}) {{ id title body link }} }}")
    };

    let news = create(r#"title: " New ", body: "**Bold** ", link: "https://example.com/new""#);
    let made = api.run(&admin, &news).await.unwrap()["createNews"].clone();
    assert_eq!(
        (&made["title"], &made["body"]),
        (&json!("New"), &json!("**Bold**"))
    );
    let id = made["id"].as_str().unwrap();
    let update = format!(
        r#"mutation {{ updateNews(id: "{id}", input: {{ title: "Newer" }}) {{ title body link }} }}"#
    );
    let delete = format!(r#"mutation {{ deleteNews(id: "{id}") {{ success }} }}"#);
    for refused in [&news, &update, &delete] {
        assert_eq!(api.run(&user, refused).await, Err(1005));
    }
    assert_eq!(api.run(&admin, &create(r#"title: "  ""#)).await, Err(8003));
    let script = create(r#"title: "Script", link: "javascript:alert(1)""#);
    let response = api.schema.execute(Request::new(script)).await;
    assert!(response.errors[0].message.contains("http or https"));

    let changed = api.run(&admin, &update).await.unwrap();
    let expected = json!({ "title": "Newer", "body": "", "link": null });
    assert_eq!(changed["updateNews"], expected);

    // Nobody else learns about it before its date, also not by asking for it
    let later = create(r#"title: "Later", publishedAt: "9999-01-01T00:00:00Z""#);
    api.run(&admin, &later).await.unwrap();
    let (list, all) = ("{ news { title } }", "{ news(upcoming: true) { title } }");
    let released = json!({ "news": [{ "title": "Newer" }] });
    for (who, query) in [(&user, list), (&user, all), (&admin, list)] {
        assert_eq!(api.run(who, query).await.unwrap(), released);
    }
    let found = api.run(&admin, all).await.unwrap();
    assert_eq!(
        found,
        json!({ "news": [{ "title": "Later" }, { "title": "Newer" }] })
    );

    // Nothing is different the second time
    api.run(&admin, &update).await.unwrap();
    api.run(&admin, &delete).await.unwrap();
    let log = "{ events { log { nodes { kind actor data } } } }";
    assert_eq!(api.run(&user, log).await, Err(1005));
    let log = api.run(&admin, log).await.unwrap();
    let log = log["events"]["log"]["nodes"].as_array().unwrap();
    let kinds: Vec<_> = log.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "NEWS_DELETED",
            "NEWS_CREATED",
            "NEWS_UPDATED",
            "NEWS_CREATED"
        ]
    );
    assert!(log.iter().all(|e| e["actor"] == admin.id.to_string()));
    assert_eq!(log[0]["data"], json!({ "id": id, "title": "Newer" }));
    assert_eq!(
        log[2]["data"],
        json!({
            "id": id, "title": "Newer",
            "before": { "title": "New", "body": "**Bold**", "link": "https://example.com/new" },
            "after": { "title": "Newer", "body": "", "link": null },
        })
    );
    assert_eq!(api.run(&user, list).await.unwrap(), json!({ "news": [] }));
    assert_eq!(api.run(&admin, &delete).await, Err(8001));
    assert_eq!(api.run(&admin, &update).await, Err(8001));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn stats_count_what_the_user_can_see(db: DatabaseShared) {
    let api = Api::new(db);
    let (owner, other) = (api.user("owner").await, api.user("other").await);
    let server = api.server(&owner).await;
    api.project(&server).await;
    let theirs = api.server(&other).await;
    api.project(&theirs).await;
    let mut admin = api.user("admin").await;
    admin.kind = UserKind::Admin;

    let all = "{ projectStats { total ongoing waitingItems } }";
    let one = json!({ "projectStats": { "total": 1, "ongoing": 1, "waitingItems": 1 } });
    assert_eq!(api.run(&owner, all).await, Ok(one));
    let of = format!(
        r#"{{ projectStats(serverIds: ["{}"]) {{ total }} }}"#,
        theirs.id
    );
    let total = |n: u8| Ok(json!({ "projectStats": { "total": n } }));
    assert_eq!(api.run(&owner, &of).await, total(0));
    assert_eq!(api.run(&other, &of).await, total(1));
    assert_eq!(
        api.run(&admin, "{ projectStats { total } }").await,
        total(2)
    );
}
