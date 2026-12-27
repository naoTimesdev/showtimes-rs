//! These need Valkey too, at `VALKEY_URL` or the default port.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{Router, extract::Path as UrlPath, http::StatusCode, routing::get};
use showtimes_db::{
    MIGRATOR,
    m::{IntegrationId, IntegrationType, Poster, Project, ProjectType, UserKind, UserPrivilege},
    page::Page,
    projects::{self, ProjectFilter},
    rss as db_rss,
    servers::{self, ServerFilter},
    users::{self, UserFilter},
};
use showtimes_fs::local::LocalFs;
use showtimes_rss::{FeedEntry, FeedValue, manager::make_entry_key};

use super::*;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/legacy")
}

fn temporary_storage() -> (FsPool, PathBuf) {
    let id = showtimes_shared::ulid_serializer::default();
    let path = std::env::temp_dir().join(format!("showtimes-import-{id}"));
    std::fs::create_dir_all(&path).unwrap();
    (FsPool::LocalFs(LocalFs::new(path.clone())), path)
}

async fn manager() -> RSSManager {
    let url = std::env::var("VALKEY_URL").unwrap_or("redis://127.0.0.1:6379".to_string());
    let client = Arc::new(redis::Client::open(url).unwrap());
    RSSManager::new(&client).await.unwrap()
}

/// All projects, sorted by title and server
async fn all_projects(db: &DatabaseShared) -> Vec<Project> {
    let mut list = projects::list(db, &ProjectFilter::default(), &Page::default())
        .await
        .unwrap();
    list.sort_by_key(|project| (project.title.clone(), project.creator));
    list
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn legacy_data(db: DatabaseShared) {
    let (storage, path) = temporary_storage();
    let mut notes = Vec::new();
    import_legacy(
        &db,
        Some(&storage),
        &legacy::Dump::read(&fixtures(), None).unwrap(),
        false,
        &mut notes,
    )
    .await
    .unwrap();
    std::fs::remove_dir_all(path).unwrap();

    let people = users::list(&db, &UserFilter::default(), &Page::default())
        .await
        .unwrap();
    let person = |name: &str| people.iter().find(|user| user.username == name).unwrap();
    // The name in the UI is better than the one in a project
    let (alice, bob, carol) = (person("alice"), person("bob"), person("Carol"));
    assert_eq!(people.len(), 3);
    assert!(people.iter().all(|user| !user.registered));
    assert_eq!(carol.kind, UserKind::Admin);
    assert_eq!(alice.kind, UserKind::User);

    let list = servers::list(&db, &ServerFilter::default(), &Page::default())
        .await
        .unwrap();
    let [a, b, c] = &list[..] else {
        panic!("There should be 3 servers")
    };
    assert_eq!(a.name, "Fansub A");
    assert_eq!(a.created, "2020-01-01T00:00:00Z".parse().unwrap());
    let members: Vec<_> = a.owners.iter().map(|m| (m.id, m.privilege)).collect();
    assert_eq!(
        members,
        [
            (alice.id, UserPrivilege::Owner),
            (bob.id, UserPrivilege::Admin)
        ]
    );
    assert_eq!(b.name, "Server 200000000000000200");
    assert!(c.owners.is_empty());

    let all = all_projects(&db).await;
    let titles: Vec<_> = all.iter().map(|project| project.title.as_str()).collect();
    let frieren = "Sousou no Frieren";
    assert_eq!(
        titles,
        ["Another", "Kimi no Na wa.", frieren, frieren, frieren]
    );

    let project = &all[2];
    assert_eq!(project.creator, a.id);
    assert!(matches!(project.kind, ProjectType::Series));
    assert_eq!(project.updated.as_second(), 1_700_000_000);
    assert_eq!(project.poster.color, Some(1234));
    let assignee = |key: &str| {
        let mut list = project.assignees.iter();
        list.find(|a| a.key() == key).unwrap().actor()
    };
    assert_eq!(assignee("TL"), Some(alice.id));
    assert_eq!(assignee("ED"), Some(bob.id));
    assert_eq!(assignee("KFX"), Some(carol.id));
    assert_eq!(assignee("QC"), None);
    let [first, second] = &project.progress[..] else {
        panic!("There should be 2 episodes")
    };
    assert!(first.finished && first.statuses.iter().all(|status| status.finished()));
    assert_eq!(second.scheduled_at.unwrap().as_second(), 1_696_602_600);
    assert_eq!(second.delay_reason.as_deref(), Some("Sick"));
    let done = second.statuses.iter().filter(|status| status.finished());
    let mut done: Vec<_> = done.map(|status| status.key()).collect();
    done.sort();
    assert_eq!(done, ["KFX", "TL"]);
    for (id, kind) in [
        ("154587", IntegrationType::ProviderAnilist),
        ("52991", IntegrationType::ProviderAnilistMal),
        ("200000000000000300", IntegrationType::DiscordRole),
        ("12", IntegrationType::FansubDBProject),
        ("34", IntegrationType::FansubDBShows),
    ] {
        let integration = IntegrationId::new(id, kind);
        assert!(project.integrations.contains(&integration), "{id}");
    }

    let movie = &all[1];
    assert!(matches!(movie.kind, ProjectType::Movies));
    assert_eq!(movie.progress[0].scheduled_at, None);
    let anilist = IntegrationId::new("21519", IntegrationType::ProviderAnilist);
    assert_eq!(movie.integrations, [anilist]);

    // Only the two servers that share it with each other
    let ids: Vec<_> = all.iter().map(|project| project.id).collect();
    let syncs = showtimes_db::collabs::find_syncs_by_projects(&db, &ids)
        .await
        .unwrap();
    assert_eq!(syncs.len(), 1);
    let mut shared: Vec<_> = syncs[0].projects.iter().map(|p| p.server).collect();
    shared.sort();
    assert_eq!(shared, [a.id, b.id]);

    let invites = showtimes_db::collabs::find_invites_by_servers(&db, &[a.id])
        .await
        .unwrap();
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].source.project, all[0].id);
    assert_eq!(invites[0].target.server, a.id);

    let notes = notes.join("\n");
    for part in [
        "Carol (100000000000000003) is an admin",
        "1 logins with a server password",
        "Fansub A: member \"100000000000000001\" is there twice",
        "Fansub C has no owner",
        "QC is left empty, there is no Discord ID for \"Someone\"",
        "episode 2 is there twice, the first one is used",
        "1 roles have an ID that is not from Discord",
        "Server 200000000000000300 is there twice, an empty one is left out",
        "server 200000000000000129 is not shared with server 200000000000000300 anymore",
        "for project 404, which is gone",
        "No cover from http://127.0.0.1:1/medium/154587.jpg",
    ] {
        assert!(notes.contains(part), "{part}\n{notes}");
    }
    assert!(!notes.contains("TL is left empty"), "{notes}");
    assert!(!notes.contains("not-a-"), "{notes}");
}

#[test]
fn archives() {
    let folder = fixtures();
    let read = |name: &str| std::fs::read(folder.join(name)).unwrap();
    let archive = read("all.archive");
    let collections = bson::read_archive(&archive, "naotimesdb", &legacy::COLLECTIONS).unwrap();
    assert_eq!(collections.len(), 3);
    for (name, documents) in collections {
        let expected = bson::read_documents(&read(&format!("{name}.bson"))).unwrap();
        assert_eq!(documents, expected);
    }

    let path = folder.join("all.archive");
    legacy::Dump::read(&path, Some("naotimesdb")).unwrap();
    // It has no admins
    assert!(legacy::Dump::read(&path, Some("naotimesdb_dev")).is_err());
    assert!(legacy::Dump::read(&path, None).is_err());
    // Every way to cut it off is noticed
    for length in 0..archive.len() {
        let result = bson::read_archive(&archive[..length], "naotimesdb", &legacy::COLLECTIONS);
        let is_whole = result.is_ok_and(|c| c.values().map(Vec::len).sum::<usize>() == 7);
        assert!(!is_whole, "{length}");
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn again_and_dry_run(db: DatabaseShared) {
    let mut notes = Vec::new();
    let dump = legacy::Dump::read(&fixtures(), None).unwrap();
    import_legacy(&db, None, &dump, false, &mut notes)
        .await
        .unwrap();
    assert!(all_projects(&db).await.is_empty());

    let (storage, path) = temporary_storage();
    let storage = Some(&storage);
    import_legacy(&db, storage, &dump, false, &mut notes)
        .await
        .unwrap();
    let first = all_projects(&db).await;

    let refused = import_legacy(&db, storage, &dump, false, &mut notes).await;
    assert!(refused.unwrap_err().to_string().contains("--reset"));

    // Also a dry run must not delete anything
    import_legacy(&db, None, &dump, true, &mut notes)
        .await
        .unwrap();
    assert_eq!(all_projects(&db).await.len(), first.len());

    import_legacy(&db, storage, &dump, true, &mut notes)
        .await
        .unwrap();
    std::fs::remove_dir_all(path).unwrap();
    let ids = |projects: &[Project]| projects.iter().map(|p| p.id).collect::<Vec<_>>();
    assert_eq!(ids(&all_projects(&db).await), ids(&first));
}

#[tokio::test]
async fn covers_are_saved_once() {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let app = Router::new().route(
        "/{size}/{name}",
        get(
            async move |UrlPath((size, name)): UrlPath<(String, String)>| {
                counter.fetch_add(1, Ordering::Relaxed);
                match (size.as_str(), name.as_str()) {
                    ("medium", "a.jpg") => Ok(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec()),
                    ("large", "html.jpg") => Ok(b"<html>".to_vec()),
                    _ => Err(StatusCode::NOT_FOUND),
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let server = showtimes_shared::ulid_serializer::default();
    let project = |url: &str| legacy::NewProject {
        project: Project {
            poster: Poster::new(default_image("project")),
            ..Project::new("Title", ProjectType::Series, server).unwrap()
        },
        cover_url: format!("{base}{url}"),
    };
    let mut projects = [
        project("/small/a.jpg"),
        project("/small/a.jpg"),
        project("/large/html.jpg"),
        project("/large/gone.jpg"),
    ];
    let (storage, path) = temporary_storage();
    let mut notes = Vec::new();
    covers::store(&storage, &mut projects, &mut notes)
        .await
        .unwrap();
    let kinds: Vec<_> = projects
        .iter()
        .map(|p| &p.project.poster.image)
        .map(|image| (image.kind.as_str(), image.filename.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("images", "cover.png"),
            ("images", "cover.png"),
            ("invalids", "default.png"),
            ("invalids", "default.png")
        ]
    );
    assert_eq!(notes.len(), 2, "{notes:?}");
    // large and medium of the first two, the page, and all sizes of the one that is gone
    assert_eq!(requests.swap(0, Ordering::Relaxed), 6);

    covers::store(&storage, &mut projects[..2], &mut notes)
        .await
        .unwrap();
    assert_eq!(requests.load(Ordering::Relaxed), 0);
    std::fs::remove_dir_all(path).unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn rss_feeds(db: DatabaseShared) {
    let file = fixtures().join("fansubrss.txt");
    let manager = manager().await;
    let mut notes = Vec::new();
    let refused = rss::import(&db, Some(&manager), &file, false, &mut notes).await;
    assert!(refused.unwrap_err().to_string().contains("import-legacy"));

    import_legacy(
        &db,
        None,
        &legacy::Dump::read(&fixtures(), None).unwrap(),
        false,
        &mut notes,
    )
    .await
    .unwrap();
    let mut tx = db.begin().await.unwrap();
    let mut data = legacy::convert(
        &legacy::Dump::read(&fixtures(), None).unwrap(),
        &mut Vec::new(),
    )
    .unwrap();
    legacy::save(&mut tx, &mut data).await.unwrap();
    tx.commit().await.unwrap();

    let mut notes = Vec::new();
    rss::import(&db, None, &file, false, &mut notes)
        .await
        .unwrap();
    let counts = rss::import(&db, Some(&manager), &file, false, &mut Vec::new())
        .await
        .unwrap();
    let counts: Vec<_> = counts.iter().map(|c| (c.found, c.skipped)).collect();
    assert_eq!(counts, [(4, 1), (3, 1)]);

    let list = servers::list(&db, &ServerFilter::default(), &Page::default())
        .await
        .unwrap();
    let a = list.iter().find(|s| s.name == "Fansub A").unwrap();
    let added = list.iter().find(|s| s.name == "Server 200000000000000400");
    assert!(added.unwrap().owners.is_empty());

    let feeds = db_rss::find_by_servers(&db, &[a.id]).await.unwrap();
    let find = |url: &str| {
        feeds
            .iter()
            .find(|f| f.url.as_str().ends_with(url))
            .unwrap()
    };
    let (feed, new) = (find("/feed"), find("/new"));
    assert_eq!(
        feed.display.message.as_deref(),
        Some(":newspaper: | Rilisan Baru: **{title}**\n{link} {authors} {comments}")
    );
    let embed = feed.display.embed.as_ref().unwrap();
    assert_eq!(embed.description.as_deref(), Some("{summary}"));
    assert_eq!(embed.thumbnail.as_deref(), Some("{media_thumbnail}"));
    assert_eq!((embed.color, embed.timestamped), (Some(0x123456), true));
    assert_eq!(
        (&feed.etag, &feed.last_mod),
        (&Some("etag".to_string()), &None)
    );
    assert_eq!(embed.author.as_deref(), Some(""));
    // Without a message only the embed is sent
    assert_eq!(new.display.message.as_deref(), Some(""));
    // It has to fetch everything once
    assert_eq!((&new.etag, new.display.embed.is_none()), (&None, true));

    // The old bot remembered links, but the entries have an ID too
    let entry = |id: &str, link: &str| -> FeedEntry<'static> {
        [("id", id), ("link", link)]
            .map(|(key, value)| (key, FeedValue::from(value.to_string())))
            .into_iter()
            .collect()
    };
    let entries = [
        entry("post-1", "https://example.com/1"),
        entry("post-2", "https://example.com/2"),
    ];
    let known = manager.keys_exist(feed.id, &entries).await.unwrap();
    assert!(known[&make_entry_key(&entries[0])]);
    assert!(!known[&make_entry_key(&entries[1])]);
    assert!(manager.has_feed(feed.id).await.unwrap());
    assert!(!manager.has_feed(new.id).await.unwrap());
    for feed in &feeds {
        manager.flush_entries(feed.id).await.unwrap();
    }

    let notes = notes.join("\n");
    for part in [
        "there is no {comments} anymore",
        "nothing is left out",
        "https://example.com/new has no list of old posts",
        "200000000000000400 only has feeds",
    ] {
        assert!(notes.contains(part), "{part}\n{notes}");
    }
}
