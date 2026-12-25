//! Tests that go through the GraphQL API, each one gets its own empty database

use std::sync::Arc;

use async_graphql::{EmptySubscription, Request, Schema, dataloader::DataLoader};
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
                schema = schema.data(DataLoader::new($loader::new(&db), tokio::spawn));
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
        project.add_episode_with_number_and_airing(1, jiff::Timestamp::from_second(1000).unwrap());
        project.add_episode_with_number(2);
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

fn set_progress(project: &Project, episode: &str) -> String {
    format!(
        r#"mutation {{ updateProject(id: "{}", input: {{ progress: [{{ {episode} }}] }}) {{ id }} }}"#,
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
    assert_eq!(saved.progress[0].aired, project.progress[0].aired);
    assert!(!saved.progress[1].statuses.iter().any(|s| s.finished()));
    assert_eq!(api.events().await, ["project_updated", "project_episodes"]);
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
        r#"mutation {{ createAPIKey(id: "{}") {{ apiKey }} }}"#,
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
            "mutation { createAPIKey(input: [QUERY_SERVERS]) { apiKey } }",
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

    let events: Vec<String> = sqlx::query_scalar("SELECT data::text FROM events")
        .fetch_all(&api.db)
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert!(!events[0].contains(key));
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
        rss::save(&api.db, &mut feed).await.unwrap();
        feeds.push(feed);
    }
    let enable = format!(
        r#"mutation {{ updateRssFeed(id: "{}", input: {{ enable: true }}) {{ id }} }}"#,
        feeds[2].id
    );
    assert_eq!(api.run(&owner, &enable).await, Err(7024));

    let give = format!(
        r#"mutation {{ createOrUpdateServerPremium(id: "{}", endsAt: "{}") {{ id }} }}"#,
        server.id,
        jiff::Timestamp::now() + jiff::SignedDuration::from_hours(24)
    );
    assert_eq!(api.run(&owner, &give).await, Err(1005));
    let premium = api.run(&admin, &give).await.unwrap();
    // The same date again adds time instead of a second premium
    api.run(&admin, &give).await.unwrap();
    assert_eq!(
        premiums::find_by_servers(&api.db, &[server.id])
            .await
            .unwrap()
            .len(),
        1
    );
    api.run(&owner, &enable).await.unwrap();

    let take = format!(
        "mutation {{ deleteServerPremium(id: {}) {{ success }} }}",
        premium["createOrUpdateServerPremium"]["id"]
    );
    api.run(&admin, &take).await.unwrap();
    let feeds = rss::find_by_servers(&api.db, &[server.id]).await.unwrap();
    let enabled: Vec<bool> = feeds.iter().map(|f| f.enabled).collect();
    assert_eq!(enabled, [true, true, false]);
}
