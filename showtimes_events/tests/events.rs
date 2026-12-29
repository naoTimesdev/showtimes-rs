//! Tests for saving, publishing and watching events

use futures_util::{FutureExt, Stream, StreamExt};
use showtimes_db::{DatabaseShared, MIGRATOR, m::User, page::Page};
use showtimes_events::{Events, m::*};
use showtimes_shared::ulid::Ulid;

/// The brokers are shared by all tests, so every test only looks at its own IDs
async fn push(db: &DatabaseShared, count: usize) -> Vec<Ulid> {
    let mut events = Events::new(Some("someone".to_string()));
    let ids: Vec<Ulid> = (0..count)
        .map(|_| showtimes_shared::ulid_serializer::default())
        .collect();
    for id in &ids {
        events.push(
            EventKind::ServerDeleted,
            ServerDeletedEvent::new(*id, "A server"),
        );
    }
    events.commit(db.begin().await.unwrap()).await.unwrap();
    ids
}

async fn next(
    stream: &mut (impl Stream<Item = SHEvent<ServerDeletedEvent>> + Unpin),
    wanted: &[Ulid],
) -> Vec<Ulid> {
    let mut found = Vec::new();
    while found.len() < wanted.len() {
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next());
        let id = next
            .await
            .expect("an event is missing")
            .unwrap()
            .data()
            .id();
        if wanted.contains(&id) {
            found.push(id);
        }
    }
    found
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn every_saved_event_can_be_read(db: DatabaseShared) {
    // More than two batches, with a partial last one
    let ids = push(&db, 230).await;
    let kind = EventKind::ServerDeleted;
    let all = showtimes_events::find_after::<ServerDeletedEvent>(&db, kind, Ulid::nil(), None)
        .await
        .unwrap();
    assert_eq!(all.iter().map(|e| e.data().id()).collect::<Vec<_>>(), ids);
    assert_eq!(all[0].actor(), Some("someone"));

    let rest = showtimes_events::find_after::<ServerDeletedEvent>(&db, kind, all[227].id(), None)
        .await
        .unwrap();
    assert_eq!(rest.len(), 2);

    let mut stream = Box::pin(showtimes_events::watch(&db, kind, Some(Ulid::nil())));
    assert_eq!(next(&mut stream, &ids).await, ids);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn watching_continues_after_catching_up_without_repeats(db: DatabaseShared) {
    let old = push(&db, 2).await;
    let kind = EventKind::ServerDeleted;
    let mut stream = Box::pin(showtimes_events::watch(&db, kind, Some(Ulid::nil())));
    // Saved after subscribing and before catching up, so it arrives both ways
    let both = push(&db, 1).await;
    let expected = [old, both.clone()].concat();
    assert_eq!(next(&mut stream, &expected).await, expected);

    let new = push(&db, 1).await;
    let wanted = [both, new.clone()].concat();
    let first = next(&mut stream, &wanted[..]).now_or_never();
    // Only the new one is left, so waiting for both cannot finish
    assert!(first.is_none());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_failed_change_publishes_nothing(db: DatabaseShared) {
    let kind = EventKind::ServerDeleted;
    let mut stream = Box::pin(showtimes_events::watch(&db, kind, None));
    let id = showtimes_shared::ulid_serializer::default();
    let mut events = Events::new(None);
    events.push(kind, ServerDeletedEvent::new(id, "A server"));
    let mut tx = db.begin().await.unwrap();
    // Breaks the transaction, like any failed query would
    assert!(sqlx::query("SELECT 1 / 0").execute(&mut *tx).await.is_err());
    assert!(events.commit(tx).await.is_err());

    assert!(next(&mut stream, &[id]).now_or_never().is_none());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM events")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_log_has_every_kind_and_starts_with_the_newest(db: DatabaseShared) {
    let mut ids = push(&db, 3).await;
    let deleted = User::new("gone".to_string(), None);
    let user = deleted.id;
    let mut events = Events::new(None);
    events.push(EventKind::UserDeleted, UserDeletedEvent::from(&deleted));
    // Nothing happened, so there is nothing to tell
    let same = || {
        let mut data = UserUpdatedDataEvent::default();
        data.set_name("gone");
        data
    };
    events.push(
        EventKind::UserUpdated,
        UserUpdatedEvent::new(user, same(), same()),
    );
    events.commit(db.begin().await.unwrap()).await.unwrap();
    ids.push(user);
    ids.reverse();

    let mut page = Page {
        limit: Some(3),
        ..Default::default()
    };
    let about = |entries: &[showtimes_events::LogEntry]| -> Vec<Ulid> {
        let id = |e: &showtimes_events::LogEntry| e.event.data()["id"].as_str()?.parse().ok();
        entries.iter().filter_map(id).collect()
    };

    let (first, total) = showtimes_events::log(&db, None, None, None, &page)
        .await
        .unwrap();
    assert_eq!((about(&first), total), (ids[..3].to_vec(), 4));
    assert_eq!(first[0].event.kind(), EventKind::UserDeleted);
    assert_eq!((first[0].event.actor(), first[0].server_id), (None, None));
    assert_eq!(first[1].server_id, Some(ids[1]));

    // The cursor is the first one of its page
    page.cursor = Some(first[2].event.id());
    let (rest, total) = showtimes_events::log(&db, None, None, None, &page)
        .await
        .unwrap();
    assert_eq!((about(&rest), total), (ids[2..].to_vec(), 4));

    page.cursor = None;
    let kind = Some(EventKind::UserDeleted);
    let (users, total) = showtimes_events::log(&db, None, None, kind, &page)
        .await
        .unwrap();
    assert_eq!((about(&users), total), (vec![user], 1));

    // What is about them, and what they did to others
    let mut events = Events::new(Some(user.to_string()));
    let other = User::new("other".to_string(), None);
    events.push(EventKind::UserDeleted, UserDeletedEvent::from(&other));
    events.commit(db.begin().await.unwrap()).await.unwrap();
    let (theirs, total) = showtimes_events::log(&db, None, Some(user), None, &page)
        .await
        .unwrap();
    assert_eq!((about(&theirs), total), (vec![other.id, user], 2));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_log_can_read_every_kind(db: DatabaseShared) {
    use EventKind::*;
    let kinds = [
        UserCreated,
        UserUpdated,
        UserDeleted,
        UserMerged,
        UserSecurityChanged,
        ServerCreated,
        ServerUpdated,
        ServerDeleted,
        ServerPremiumChanged,
        ProjectCreated,
        ProjectChanged,
        ProjectDeleted,
        FeedCreated,
        FeedUpdated,
        FeedDeleted,
        CollaborationCreated,
        CollaborationAccepted,
        CollaborationRejected,
        CollaborationDeleted,
        CollaborationRetracted,
        NewsCreated,
        NewsUpdated,
        NewsDeleted,
    ];
    let mut events = Events::new(None);
    for kind in kinds {
        events.push(kind, ());
    }
    events.commit(db.begin().await.unwrap()).await.unwrap();

    let (log, _) = showtimes_events::log(&db, None, None, None, &Page::default())
        .await
        .unwrap();
    assert_eq!(log.len(), kinds.len());
    assert!(
        kinds
            .iter()
            .all(|k| log.iter().any(|e| e.event.kind() == *k))
    );
}

/// Events from before something was added to them still have to work
#[sqlx::test(migrator = "MIGRATOR")]
async fn older_events_can_be_read(db: DatabaseShared) {
    let id = showtimes_shared::ulid_serializer::default();
    let mut events = Events::new(None);
    for kind in [
        EventKind::UserDeleted,
        EventKind::ServerDeleted,
        EventKind::CollaborationRejected,
    ] {
        events.push(kind, serde_json::json!({ "id": id.to_string() }));
    }
    events.commit(db.begin().await.unwrap()).await.unwrap();

    async fn read<T: serde::de::DeserializeOwned>(db: &DatabaseShared, kind: EventKind) -> T {
        let found = showtimes_events::find_after(db, kind, Ulid::nil(), None);
        let data: SHEvent<serde_json::Value> = found.await.unwrap().remove(0);
        serde_json::from_value(data.data().clone()).unwrap()
    }
    let user: UserDeletedEvent = read(&db, EventKind::UserDeleted).await;
    let server: ServerDeletedEvent = read(&db, EventKind::ServerDeleted).await;
    let invite: CollabRejectedEvent = read(&db, EventKind::CollaborationRejected).await;
    assert_eq!([user.id(), server.id(), invite.id()], [id; 3]);
}
