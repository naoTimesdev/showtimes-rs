//! Tests for saving, publishing and watching events

use futures_util::{FutureExt, Stream, StreamExt};
use showtimes_db::{DatabaseShared, MIGRATOR};
use showtimes_events::{Events, m::*};
use showtimes_shared::ulid::Ulid;

/// The brokers are shared by all tests, so every test only looks at its own IDs
async fn push(db: &DatabaseShared, count: usize) -> Vec<Ulid> {
    let mut events = Events::new(Some("someone".to_string()));
    let ids: Vec<Ulid> = (0..count)
        .map(|_| showtimes_shared::ulid_serializer::default())
        .collect();
    for id in &ids {
        events.push(EventKind::ServerDeleted, ServerDeletedEvent::new(*id));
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
    events.push(kind, ServerDeletedEvent::new(id));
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
