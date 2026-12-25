//! Tests with a server that acts like Anilist

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Router, http::StatusCode, routing};
use showtimes_metadata::AnilistProvider;
use tokio::time::Instant;

const EMPTY: &str = r#"{"data":{"Page":{"media":[],"pageInfo":{"total":0,"perPage":25,"currentPage":1,"hasNextPage":false}}}}"#;
const REFUSED: &str = r#"{"data":null,"errors":[{"message":"Too Many Requests.","status":429}]}"#;

#[derive(Default)]
struct Seen {
    running: AtomicUsize,
    most: AtomicUsize,
    total: AtomicUsize,
}

type Limit = (StatusCode, [(&'static str, &'static str); 2]);

/// Every answer takes a while, `limit` tells what each one says about the rate limit
async fn anilist(limit: fn(usize) -> Limit) -> (Arc<AnilistProvider>, Arc<Seen>) {
    let seen = Arc::new(Seen::default());
    let shared = seen.clone();
    let answer = move || async move {
        let running = shared.running.fetch_add(1, Ordering::SeqCst) + 1;
        shared.most.fetch_max(running, Ordering::SeqCst);
        let number = shared.total.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::time::sleep(Duration::from_millis(100)).await;
        shared.running.fetch_sub(1, Ordering::SeqCst);
        let (status, headers) = limit(number);
        let is_ok = status == StatusCode::OK;
        (status, headers, if is_ok { EMPTY } else { REFUSED })
    };
    let app = Router::new().route("/", routing::post(answer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (Arc::new(AnilistProvider::new().with_url(url)), seen)
}

async fn search(provider: &Arc<AnilistProvider>, count: usize) -> Vec<bool> {
    let tasks: Vec<_> = (0..count)
        .map(|_| {
            let provider = provider.clone();
            tokio::spawn(async move { provider.search("a").await.is_ok() })
        })
        .collect();
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    results
}

#[tokio::test]
async fn requests_run_at_the_same_time() {
    let left = |_| (StatusCode::OK, [("x-ratelimit-remaining", "9"), ("x", "")]);
    let (provider, seen) = anilist(left).await;
    assert_eq!(search(&provider, 12).await, [true; 12]);
    // More would look like a burst
    assert_eq!(seen.most.load(Ordering::SeqCst), 5);
}

#[tokio::test]
async fn a_refused_request_waits_for_everyone() {
    let refuse_first = |number| match number {
        1..=5 => (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-ratelimit-remaining", "0"), ("retry-after", "1")],
        ),
        _ => (StatusCode::OK, [("x-ratelimit-remaining", "9"), ("x", "")]),
    };
    let (provider, seen) = anilist(refuse_first).await;
    let start = Instant::now();
    // Nobody notices, it only takes longer
    assert_eq!(search(&provider, 6).await, [true; 6]);
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(seen.total.load(Ordering::SeqCst), 11);
}

#[tokio::test]
async fn nothing_is_sent_once_the_limit_is_used_up() {
    // Without the time that it lasts, like Anilist does
    let last = |_| (StatusCode::OK, [("x-ratelimit-remaining", "0"), ("x", "")]);
    let (provider, seen) = anilist(last).await;
    assert_eq!(search(&provider, 1).await, [true]);
    let next = tokio::time::timeout(Duration::from_millis(500), provider.search("a"));
    assert!(next.await.is_err());
    assert_eq!(seen.total.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn it_gives_up_after_a_second_refusal() {
    let refuse = |_| {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-ratelimit-remaining", "0"), ("retry-after", "0")],
        )
    };
    let (provider, seen) = anilist(refuse).await;
    assert_eq!(search(&provider, 1).await, [false]);
    assert_eq!(seen.total.load(Ordering::SeqCst), 2);
}
