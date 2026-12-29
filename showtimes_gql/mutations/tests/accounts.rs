//! Tests for logging in and connecting Discord, with a stand-in for Discord and the mail server.
//!
//! These need Valkey too, at `VALKEY_URL` or the default port.

use std::{collections::HashMap, sync::Arc, time::Duration};

use async_graphql::{EmptySubscription, Request, Schema, Variables};
use aws_lc_rs::{
    digest::{SHA256, digest},
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair},
};
use axum::{Form, Json, Router, extract::Query, http::HeaderMap, routing};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as BASE64};
use redis::AsyncCommands;
use serde_json::{Value, json};
use showtimes_db::{DatabaseShared, MIGRATOR, encryption::Cipher, m::*, projects, servers, users};
use showtimes_fs::{FsPool, local::LocalFs};
use showtimes_gql_common::{ClientIp, cookies::LoginCookies, data_loader::*};
use showtimes_gql_mutations::MutationRoot;
use showtimes_gql_queries::QueryRoot;
use showtimes_session::{
    Algorithm, ShowtimesUserSession,
    mail::Mailer,
    manager::{SessionKind, SessionManager, SharedSessionManager},
    oauth2::discord::DiscordClient,
    passkey::Passkeys,
    signer::Signer,
    turnstile::Turnstile,
};
use showtimes_shared::{Config, config::Email, ulid::Ulid};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::{Mutex, mpsc},
};

const PASSWORD: &str = "correct horse";
const SITE: &str = "https://ui.example.com";

struct Api {
    db: DatabaseShared,
    schema: Schema<QueryRoot, MutationRoot, EmptySubscription>,
    sessions: SharedSessionManager,
    mails: Mutex<mpsc::UnboundedReceiver<String>>,
    /// Valkey is shared by all tests, so attempts are counted for this name
    name: String,
}

/// The code is `<Discord ID>` or `<Discord ID>,<verified email>`, and becomes the access token
async fn fake_discord() -> String {
    let token = |Form(form): Form<HashMap<String, String>>| async move {
        Json(json!({
            "access_token": form["code"], "token_type": "Bearer", "expires_in": 3600,
            "scope": "identify email guilds guilds.members.read"
        }))
    };
    let me = |headers: HeaderMap| async move {
        let token = headers["authorization"].to_str().unwrap();
        let mut parts = token.trim_start_matches("Bearer ").split(',');
        let id = parts.next().unwrap();
        let email = parts.next();
        Json(json!({
            "id": id, "username": format!("discord {id}"), "discriminator": "0",
            "email": email, "verified": email.is_some(),
            "avatar": match id { "31" => Some("abc"), "32" => Some("gone"), _ => None },
        }))
    };
    // Everyone owns the server that is called like them, and is only in server 1
    let guilds = |headers: HeaderMap| async move {
        let token = headers["authorization"].to_str().unwrap();
        let id = token.trim_start_matches("Bearer ").to_string();
        let guild = |id: &str, owner: bool| json!({ "id": id, "name": id, "owner": owner, "permissions": "8", "features": [] });
        Json(json!([guild(&id, true), guild("1", false)]))
    };
    // As the bot, which is only in server 100
    let channels = |headers: HeaderMap| async move {
        assert_eq!(headers["authorization"], "Bot bot-token");
        let channel = |id: &str, kind: u8, position: u8, parent: Option<&str>| json!({ "id": id, "type": kind, "name": format!("n{id}"), "position": position, "parent_id": parent });
        Json(json!([
            channel("1", 4, 1, None),
            channel("2", 0, 0, Some("1")),
            channel("3", 2, 0, None),
            channel("4", 5, 7, None),
        ]))
    };
    let role = |Json(role): Json<Value>| async move {
        assert_eq!(role["permissions"], "0");
        Json(json!({ "id": "777", "name": role["name"] }))
    };
    // Every name in there starts with "n"
    let members = |headers: HeaderMap, Query(query): Query<HashMap<String, String>>| async move {
        assert_eq!(headers["authorization"], "Bot bot-token");
        let member = |id: &str, nick: Value, bot: bool| json!({ "nick": nick, "user": { "id": id, "username": format!("n{id}"), "global_name": format!("N{id}"), "avatar": null, "bot": bot } });
        Json(match query["query"].as_str() {
            "n &limit=1" => json!([
                member("5", json!("Nick"), false),
                member("6", Value::Null, false),
                member("7", Value::Null, true)
            ]),
            _ => json!([]),
        })
    };
    let app = Router::new()
        .route("/guilds/100/channels", routing::get(channels))
        .route("/guilds/100/members/search", routing::get(members))
        .route("/guilds/100/roles", routing::post(role))
        .route(
            "/avatars/31/abc.png",
            routing::get(|| async {
                std::fs::read("../../showtimes_metadata/tests/images/cover.png").unwrap()
            }),
        )
        .route("/oauth2/token", routing::post(token))
        .route("/users/@me/guilds", routing::get(guilds))
        .route("/users/@me", routing::get(me));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    address
}

/// Accepts every email, and passes on the token in it
async fn fake_mail_server(tokens: mpsc::UnboundedSender<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("smtp://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (read, mut write) = stream.split();
            let mut lines = BufReader::new(read).lines();
            write.write_all(b"220 test\r\n").await.unwrap();
            let mut body = None::<String>;
            while let Ok(Some(line)) = lines.next_line().await {
                let answer: &[u8] = match line.as_str() {
                    "DATA" => {
                        body = Some(String::new());
                        b"354 go on\r\n"
                    }
                    "." => {
                        // Long lines are sent as quoted-printable
                        let body = body.take().unwrap().replace("=\n", "").replace("=3D", "=");
                        let (_, token) = body.split_once("?token=").unwrap();
                        let token = token.lines().next().unwrap().to_string();
                        tokens.send(token).unwrap();
                        b"250 ok\r\n"
                    }
                    text => match &mut body {
                        Some(body) => {
                            *body += text;
                            *body += "\n";
                            continue;
                        }
                        None => b"250 ok\r\n",
                    },
                };
                if write.write_all(answer).await.is_err() {
                    break;
                }
            }
        }
    });
    address
}

fn valkey() -> redis::Client {
    let url = std::env::var("VALKEY_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".to_string());
    redis::Client::open(url).unwrap()
}

impl Api {
    async fn new(db: DatabaseShared) -> Self {
        let config: Config = toml::from_str(include_str!("../../../config.toml.example")).unwrap();
        let cipher = Cipher::new(&config.encryption_key).unwrap();
        let client = Arc::new(valkey());
        let signer = Arc::new(Signer::from_secret(Algorithm::HS256, b"test").unwrap());
        let sessions = SessionManager::new(&client, &signer)
            .await
            .expect("the tests need Valkey, set VALKEY_URL");
        let sessions = Arc::new(sessions);
        let discord = DiscordClient::new("id", "secret")
            .with_bot_token(Some("bot-token".to_string()))
            .with_base_url(fake_discord().await);
        let (sender, mails) = mpsc::unbounded_channel();
        let email = Email {
            smtp_url: fake_mail_server(sender).await,
            from: "Test <test@example.com>".into(),
        };
        let mailer = Mailer::new(&email, SITE).unwrap();

        let schema = Schema::build(QueryRoot, MutationRoot, EmptySubscription)
            .data(db.clone())
            .data(Arc::new(config))
            .data(sessions.clone())
            .data(Arc::new(discord))
            .data(mailer)
            .data(Passkeys::new(SITE).unwrap())
            .data(cipher)
            .data(Arc::new(FsPool::LocalFs(LocalFs::new(
                std::env::temp_dir().join("showtimes-test-accounts"),
            ))))
            .data(start(UserDataLoader::new(&db)))
            .data(start(ServerDataLoader::new(&db)))
            .data(start(ProjectDataLoader::new(&db)))
            .finish();
        Self {
            db,
            schema,
            sessions,
            mails: Mutex::new(mails),
            name: showtimes_shared::ulid_serializer::default().to_string(),
        }
    }

    fn email(&self, name: &str) -> String {
        format!("{name}@{}.example.com", self.name)
    }

    async fn session(&self, token: &str) -> Option<ShowtimesUserSession> {
        self.sessions
            .get_session(token, SessionKind::Bearer)
            .await
            .ok()
    }

    /// The first field of the answer, or the code of the first error (0 if it has none)
    async fn run(&self, token: Option<&str>, query: &str) -> Result<Value, i64> {
        self.run_with(token, query, json!({})).await
    }

    async fn run_with(
        &self,
        token: Option<&str>,
        query: &str,
        variables: Value,
    ) -> Result<Value, i64> {
        let mut request = Request::new(query)
            .variables(Variables::from_json(variables))
            .data(ClientIp(self.name.clone()));
        if let Some(token) = token {
            let session = self.session(token).await.expect("the session ended");
            let id = Ulid::from_string(session.get_claims().get_metadata()).unwrap();
            request = request.data(self.reload(id).await).data(session);
        }
        let response = serde_json::to_value(self.schema.execute(request).await).unwrap();
        match response.pointer("/errors/0") {
            None => Ok(response["data"]
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .clone()),
            Some(error) => Err(error
                .pointer("/extensions/code")
                .and_then(|code| code.as_i64())
                .unwrap_or_default()),
        }
    }

    async fn reload(&self, id: Ulid) -> User {
        users::find_by_ids(&self.db, &[id])
            .await
            .unwrap()
            .pop()
            .unwrap()
    }

    /// Create an account, returns the ID and the session token
    async fn register(&self, name: &str) -> (Ulid, String) {
        let query = format!(
            r#"mutation {{ registerUser(input: {{
                username: "{name}", email: "{}", password: "{PASSWORD}"
            }}) {{ token user {{ id }} }} }}"#,
            self.email(name)
        );
        login_result(self.run(None, &query).await.unwrap())
    }

    async fn login(&self, email: &str, password: &str) -> Result<Value, i64> {
        let query = format!(
            r#"mutation {{ loginWithPassword(email: "{email}", password: "{password}") {{
                token user {{ id email emailVerified hasPassword }}
            }} }}"#
        );
        self.run(None, &query).await
    }

    /// Run something like the UI does, returns the first field and the new value of each cookie
    async fn run_ui(&self, cookies: LoginCookies, query: String) -> (Value, Vec<String>) {
        let mut request = Request::new(query).data(ClientIp(self.name.clone()));
        if let Some(token) = &cookies.session {
            let session = self.session(token).await.expect("the session ended");
            let id = Ulid::from_string(session.get_claims().get_metadata()).unwrap();
            request = request.data(self.reload(id).await).data(session);
        }
        let response = self.schema.execute(request.data(cookies)).await;
        assert!(response.is_ok(), "{:?}", response.errors);
        let set = response.http_headers.get_all("set-cookie").iter();
        let value = |cookie: &str| cookie.split(['=', ';']).nth(1).unwrap().to_string();
        let set = set.map(|cookie| value(cookie.to_str().unwrap())).collect();
        let data = response.data.into_json().unwrap();
        (
            data.as_object().unwrap().values().next().unwrap().clone(),
            set,
        )
    }

    /// Log in on the UI, returns the session and the refresh token from its cookies
    async fn login_ui(&self, name: &str) -> (String, String) {
        let query = format!(
            r#"mutation {{ loginWithPassword(email: "{}", password: "{PASSWORD}") {{ token }} }}"#,
            self.email(name)
        );
        let (result, set) = self.run_ui(LoginCookies::new([], true), query).await;
        // A script on the page could read it here
        assert_eq!(result["token"], Value::Null);
        let [session, refresh] = set.try_into().unwrap();
        (session, refresh)
    }

    async fn login_discord(&self, code: &str) -> Result<(Ulid, String), i64> {
        let state = showtimes_session::create_discord_session_state("", self.sessions.get_signer())
            .unwrap();
        let query = format!(
            r#"mutation {{ auth(token: "{code}", state: "{state}") {{ token user {{ id }} }} }}"#
        );
        self.run(None, &query).await.map(login_result)
    }

    /// The state from the address that the user is sent to
    async fn connect_state(&self, token: &str) -> String {
        let url = self.run(Some(token), "mutation { discordConnectUrl }");
        let url = url.await.unwrap();
        let (_, state) = url.as_str().unwrap().split_once("&state=").unwrap();
        state.split('&').next().unwrap().to_string()
    }

    async fn connect(&self, token: &str, code: &str) -> Result<Value, i64> {
        let state = self.connect_state(token).await;
        self.connect_with(token, code, &state).await
    }

    async fn connect_with(&self, token: &str, code: &str, state: &str) -> Result<Value, i64> {
        let query = format!(
            r#"mutation {{ connectDiscord(token: "{code}", state: "{state}") {{
                user {{ discord {{ id }} }} merge {{ token user {{ id username }} }}
            }} }}"#
        );
        self.run(Some(token), &query).await
    }

    async fn confirm(&self, token: &str, merge: &str) -> Result<Value, i64> {
        let query = format!(
            r#"mutation {{ confirmAccountMerge(token: "{merge}") {{ discord {{ id }} }} }}"#
        );
        self.run(Some(token), &query).await
    }

    async fn exists(&self, id: Ulid) -> bool {
        let found = users::find_by_ids(&self.db, &[id]).await.unwrap();
        !found.is_empty()
    }

    /// The token in the next email
    async fn mail(&self) -> String {
        let mut mails = self.mails.lock().await;
        tokio::time::timeout(Duration::from_secs(5), mails.recv())
            .await
            .expect("no email was sent")
            .unwrap()
    }

    async fn no_mail(&self) {
        let mut mails = self.mails.lock().await;
        let mail = tokio::time::timeout(Duration::from_millis(500), mails.recv()).await;
        assert!(mail.is_err(), "an email was sent");
    }

    async fn verify_email(&self, token: &str) -> Result<Value, i64> {
        let query = format!(r#"mutation {{ verifyEmail(token: "{token}") {{ success }} }}"#);
        self.run(None, &query).await
    }

    async fn request_reset(&self, email: &str) {
        let query =
            format!(r#"mutation {{ requestPasswordReset(email: "{email}") {{ success }} }}"#);
        self.run(None, &query).await.unwrap();
    }

    async fn reset(&self, token: &str, password: &str) -> Result<Value, i64> {
        let query = format!(
            r#"mutation {{ resetPassword(token: "{token}", password: "{password}") {{ token }} }}"#
        );
        self.run(None, &query).await
    }

    async fn save(&self, user: &mut User) {
        let mut conn = self.db.acquire().await.unwrap();
        users::save(&mut conn, user).await.unwrap();
    }

    /// What the log says about how this user logs in, the oldest first
    async fn security(&self, id: Ulid) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT data - 'id' FROM events WHERE kind = 'user_security_changed'
            AND data->>'id' = $1 AND actor = $1 ORDER BY id",
        )
        .bind(id.to_string())
        .fetch_all(&self.db)
        .await
        .unwrap()
    }

    async fn server(&self, members: Vec<ServerUser>) -> Server {
        let mut server = Server::new("A server", members);
        let mut conn = self.db.acquire().await.unwrap();
        servers::save(&mut conn, &mut server).await.unwrap();
        server
    }
}

/// The part of a phone or computer that has the passkeys, written by hand after the specification
struct Device {
    id: [u8; 16],
    key: EcdsaKeyPair,
    counter: u32,
    site: &'static str,
    /// It checked who the user is, with a PIN or a fingerprint
    verified: bool,
}

impl Device {
    fn new() -> Self {
        Self {
            id: *uuid::Uuid::new_v4().as_bytes(),
            key: EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap(),
            counter: 0,
            site: SITE,
            verified: true,
        }
    }

    /// What the browser adds, the challenge comes from the options
    fn client_data(&self, kind: &str, options: &Value) -> Vec<u8> {
        let data = json!({
            "type": kind, "challenge": options["challenge"], "origin": self.site,
            "crossOrigin": false,
        });
        data.to_string().into_bytes()
    }

    fn auth_data(&mut self, flags: u8) -> Vec<u8> {
        self.counter += 1;
        let mut data = digest(&SHA256, b"ui.example.com").as_ref().to_vec();
        data.push(
            flags
                | if self.verified {
                    0b0000_0101
                } else {
                    0b0000_0001
                },
        );
        data.extend(self.counter.to_be_bytes());
        data
    }

    fn create(&mut self, options: &Value) -> Value {
        // There is a new key
        let mut auth_data = self.auth_data(0b0100_0000);
        auth_data.extend([0; 16]);
        auth_data.extend([0, 16]);
        auth_data.extend(self.id);
        // CBOR: an ES256 key, {1: 2, 3: -7, -1: 1, -2: x, -3: y}
        let (x, y) = self.key.public_key().as_ref()[1..].split_at(32);
        auth_data.extend(b"\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20");
        auth_data.extend(x);
        auth_data.extend(b"\x22\x58\x20");
        auth_data.extend(y);

        let id = BASE64.encode(self.id);
        json!({
            "id": id, "rawId": id, "type": "public-key", "clientExtensionResults": {},
            "authenticatorAttachment": "platform",
            "response": {
                "authenticatorData": BASE64.encode(auth_data),
                "clientDataJSON": BASE64.encode(self.client_data("webauthn.create", options)),
                "transports": ["internal"],
            },
        })
    }

    fn sign(&mut self, options: &Value) -> Value {
        let auth_data = self.auth_data(0);
        let client_data = self.client_data("webauthn.get", options);
        let mut message = auth_data.clone();
        message.extend(digest(&SHA256, &client_data).as_ref());
        let signature = self.key.sign(&SystemRandom::new(), &message).unwrap();

        let id = BASE64.encode(self.id);
        json!({
            "id": id, "rawId": id, "type": "public-key", "clientExtensionResults": {},
            "authenticatorAttachment": "platform",
            "response": {
                "authenticatorData": BASE64.encode(auth_data),
                "clientDataJSON": BASE64.encode(client_data),
                "signature": BASE64.encode(signature),
                "userHandle": null,
            },
        })
    }
}

impl Api {
    async fn start_passkey(&self, session: &str, password: &str) -> Result<Value, i64> {
        let query = format!(
            r#"mutation {{ startPasskeyRegistration(currentPassword: "{password}") {{
                token options
            }} }}"#
        );
        self.run(Some(session), &query).await
    }

    async fn finish_passkey(
        &self,
        session: &str,
        started: &Value,
        answer: Value,
    ) -> Result<Value, i64> {
        let query = "mutation($token: String!, $credential: JSON!) {
            finishPasskeyRegistration(token: $token, credential: $credential, name: \"Phone\") { id }
        }";
        let variables = json!({ "token": started["token"], "credential": answer });
        self.run_with(Some(session), query, variables).await
    }

    async fn add_passkey(&self, session: &str, device: &mut Device) -> Value {
        let started = self.start_passkey(session, PASSWORD).await.unwrap();
        let answer = device.create(&started["options"]);
        self.finish_passkey(session, &started, answer)
            .await
            .unwrap()
    }

    async fn login_passkey(&self, device: &mut Device) -> Result<(Ulid, String), i64> {
        let started = self.run(None, "mutation { startPasskeyLogin { token options } }");
        let started = started.await.unwrap();
        let answer = device.sign(&started["options"]);
        self.send_passkey(&started, answer).await
    }

    async fn send_passkey(&self, started: &Value, answer: Value) -> Result<(Ulid, String), i64> {
        let query = "mutation($token: String!, $credential: JSON!) {
            loginWithPasskey(token: $token, credential: $credential) { token user { id } }
        }";
        let variables = json!({ "token": started["token"], "credential": answer });
        self.run_with(None, query, variables)
            .await
            .map(login_result)
    }
}

fn login_result(result: Value) -> (Ulid, String) {
    let id = Ulid::from_string(result["user"]["id"].as_str().unwrap()).unwrap();
    (id, result["token"].as_str().unwrap().to_string())
}

/// Sessions know the second they started in, only older ones can be ended
async fn next_second() {
    tokio::time::sleep(Duration::from_millis(1100)).await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn register_and_log_in(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, _) = api.register("alice").await;
    let email = api.email("alice");

    let result = api.login(&email.to_uppercase(), PASSWORD).await.unwrap();
    let user = json!({
        "id": id.to_string(), "email": email, "emailVerified": false, "hasPassword": true
    });
    assert_eq!(result["user"], user);

    // A wrong password looks the same as no account
    assert_eq!(api.login(&email, "wrong horse").await, Err(1020));
    assert_eq!(api.login(&api.email("bob"), PASSWORD).await, Err(1020));

    let register = |email: &str, password: &str| {
        format!(
            r#"mutation {{ registerUser(input: {{
                username: "alice", email: "{email}", password: "{password}"
            }}) {{ token }} }}"#
        )
    };
    let taken = register(&email.to_uppercase(), PASSWORD);
    assert_eq!(api.run(None, &taken).await, Err(1002));
    let not_an_email = register("alice", PASSWORD);
    assert_eq!(api.run(None, &not_an_email).await, Err(102));
    let short = register(&api.email("carol"), "short");
    assert_eq!(api.run(None, &short).await, Err(0));

    // Someone who only uses Discord has no password that could be guessed
    let mut discord_only = User::new("dave".into(), Some(DiscordUser::new("1", "dave")));
    discord_only.email = Some(api.email("dave"));
    api.save(&mut discord_only).await;
    assert_eq!(api.login(&api.email("dave"), "").await, Err(1020));
    assert_eq!(
        api.login(&api.email("dave"), "no password").await,
        Err(1020)
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn others_do_not_see_the_login(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (alice, session) = api.register("alice").await;
    let (bob, _) = api.register("bob").await;
    let members = [alice, bob].map(|id| ServerUser::new(id, UserPrivilege::Admin));
    api.server(members.to_vec()).await;

    let query = "{ servers { nodes { owners { user {
        username email emailVerified hasPassword discord { id } passkeys { id }
    } } } } }";
    let seen = api.run(Some(&session), query).await.unwrap();
    let seen = &seen["nodes"][0]["owners"][1]["user"];
    let expected = json!({
        "username": "bob", "email": null, "emailVerified": null, "hasPassword": null,
        "discord": null, "passkeys": null
    });
    assert_eq!(seen, &expected);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn guessing_passwords_is_limited(db: DatabaseShared) {
    let api = Api::new(db).await;
    api.register("alice").await;
    let email = api.email("alice");
    for _ in 0..10 {
        assert_eq!(api.login(&email, "wrong horse").await, Err(1020));
    }
    // Not even the right one works now, also with another spelling
    assert_eq!(api.login(&email, PASSWORD).await, Err(105));
    assert_eq!(api.login(&email.to_uppercase(), PASSWORD).await, Err(105));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_ui_only_has_cookies(db: DatabaseShared) {
    let api = Api::new(db).await;
    api.register("alice").await;
    let (session, refresh) = api.login_ui("alice").await;
    assert!(api.session(&session).await.is_some());
    assert!(api.sessions.get_refresh_session(&refresh).await.is_ok());

    // Whoever reads Valkey must not be able to log in with what is there
    let mut valkey = valkey().get_multiplexed_async_connection().await.unwrap();
    for key in [
        "showtimes:session:hashed",
        "showtimes:session:refresh:hashed",
    ] {
        let saved: HashMap<String, String> = valkey.hgetall(key).await.unwrap();
        assert!(!saved.is_empty());
        let saved = format!("{saved:?}");
        assert!(!saved.contains(&session) && !saved.contains(&refresh));
    }

    let header = format!("__Host-naotimes-session={session}; __Host-naotimes-refresh={refresh}");
    let cookies = || LoginCookies::new([header.as_str()], true);
    let current = "{ current { token user { id } } }".to_string();
    let (result, set) = api.run_ui(cookies(), current).await;
    assert_eq!(result["token"], Value::Null);
    assert!(result["user"]["id"].is_string());
    assert!(set.is_empty());

    // Neither of them works after logging out, even if someone kept a copy
    let logout = "mutation { disconnect { success } }".to_string();
    let (_, set) = api.run_ui(cookies(), logout).await;
    assert_eq!(set, ["", ""]);
    assert!(api.session(&session).await.is_none());
    assert!(api.sessions.get_refresh_session(&refresh).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_new_password_ends_other_sessions(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, old) = api.register("alice").await;
    let (_, refresh) = api.login_ui("alice").await;
    next_second().await;

    let set = |current: &str| {
        format!(
            r#"mutation {{ setPassword(password: "another horse", currentPassword: "{current}") {{ token }} }}"#
        )
    };
    let without = r#"mutation { setPassword(password: "another horse") { token } }"#;
    assert_eq!(api.run(Some(&old), without).await, Err(1020));
    assert_eq!(api.run(Some(&old), &set("wrong horse")).await, Err(1020));
    assert_eq!(api.run(None, &set(PASSWORD)).await, Err(101));
    assert!(api.session(&old).await.is_some());

    let new = api.run(Some(&old), &set(PASSWORD)).await.unwrap();
    assert!(api.session(new["token"].as_str().unwrap()).await.is_some());
    assert!(api.session(&old).await.is_none());
    assert!(api.sessions.get_refresh_session(&refresh).await.is_err());
    api.login(&api.email("alice"), "another horse")
        .await
        .unwrap();
    assert_eq!(api.login(&api.email("alice"), PASSWORD).await, Err(1020));

    // A new address is told too, but not what it is
    let move_to = format!(
        r#"mutation {{ setPassword(password: "a third horse", currentPassword: "another horse", email: "{}") {{ token }} }}"#,
        api.email("alice2")
    );
    let session = new["token"].as_str().unwrap();
    api.run(Some(session), &move_to).await.unwrap();
    let changes = ["password_changed", "password_changed", "email_changed"];
    let expected = changes.map(|change| json!({ "type": change }));
    assert_eq!(api.security(id).await, expected);

    // An API key is not enough
    let mut user = api.reload(id).await;
    let key = showtimes_shared::APIKey::new();
    user.api_key
        .push(APIKey::new("key", key, APIKeyCapability::all().to_vec()));
    let session = api
        .sessions
        .get_session(key.to_string(), SessionKind::APIKey);
    let request = Request::new(set("another horse"))
        .data(session.await.unwrap())
        .data(user);
    assert!(api.schema.execute(request).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn emails_verify_and_reset(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, session) = api.register("alice").await;
    let email = api.email("alice");

    let verify = api.mail().await;
    assert_eq!(api.verify_email("nonsense").await, Err(130));
    assert_eq!(api.verify_email(&format!("{id}.00")).await, Err(130));
    api.verify_email(&verify).await.unwrap();
    assert!(api.reload(id).await.email_verified_at.is_some());
    assert_eq!(api.verify_email(&verify).await, Err(130));

    next_second().await;
    api.request_reset(&api.email("nobody")).await;
    api.no_mail().await;
    api.request_reset(&email).await;
    let reset = api.mail().await;
    // A token is only good for one thing
    assert_eq!(api.verify_email(&reset).await, Err(130));
    api.reset(&reset, "another horse").await.unwrap();
    assert_eq!(api.reset(&reset, "a third horse").await, Err(130));
    assert!(api.session(&session).await.is_none());
    api.login(&email, "another horse").await.unwrap();

    // Only what happened, and nothing that was refused
    let expected = json!([{ "type": "email_verified" }, { "type": "password_reset" }]);
    assert_eq!(json!(api.security(id).await), expected);
    let all: String = sqlx::query_scalar("SELECT string_agg(data::text, '') FROM events")
        .fetch_one(&api.db)
        .await
        .unwrap();
    for secret in [&email, "horse", "argon2"] {
        assert!(!all.contains(secret));
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn an_unverified_address_cannot_be_used_for_a_trap(db: DatabaseShared) {
    let api = Api::new(db).await;
    // Someone registers with the address of another person, and connects their own Discord
    let (_, session) = api.register("victim").await;
    api.mail().await;
    api.connect(&session, "666").await.unwrap();

    // The owner of the address must not end up in an account that others can use too
    let email = api.email("victim");
    api.request_reset(&email).await;
    api.no_mail().await;
    // but can log in with Discord, that ignores the address
    let (victim, _) = api.login_discord(&format!("1,{email}")).await.unwrap();
    assert_eq!(api.reload(victim).await.email, None);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn log_in_with_discord(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, _) = api.login_discord("1").await.unwrap();
    assert_eq!(api.login_discord("1").await.unwrap().0, id);
    // Logging in again changes nothing
    let events: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT kind, data->>'login' FROM events")
            .fetch_all(&api.db)
            .await
            .unwrap();
    let created = ("user_created".to_string(), Some("discord".to_string()));
    assert_eq!(events, [created]);

    // A placeholder becomes the account
    let placeholder = User::new("2".into(), Some(DiscordUser::new("2", "2")));
    let mut placeholder = placeholder.with_unregistered();
    api.save(&mut placeholder).await;
    let (id, _) = api.login_discord("2").await.unwrap();
    assert_eq!(id, placeholder.id);
    let user = api.reload(id).await;
    assert!(user.registered);
    assert_eq!(user.username, "discord 2");

    // The same verified address asks for the password instead of making a second account
    api.register("alice").await;
    let token = api.mail().await;
    api.verify_email(&token).await.unwrap();
    let code = format!("3,{}", api.email("alice"));
    assert_eq!(api.login_discord(&code).await, Err(1021));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn discord_fills_in_a_missing_email(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, _) = api.login_discord("1").await.unwrap();
    assert_eq!(api.reload(id).await.email, None);

    let email = api.email("alice");
    let (same_id, session) = api.login_discord(&format!("1,{email}")).await.unwrap();
    assert_eq!(same_id, id);
    let user = api.reload(id).await;
    assert_eq!(user.email.as_ref(), Some(&email));
    assert!(user.email_verified_at.is_some());

    // Only a missing one, also if it changed on Discord
    let other_email = api.email("other");
    api.login_discord(&format!("1,{other_email}"))
        .await
        .unwrap();
    assert_eq!(api.reload(id).await.email.as_ref(), Some(&email));

    // Another Discord with this address cannot be sent to a password that is not there
    let code = format!("2,{}", email.to_uppercase());
    let (second, _) = api.login_discord(&code).await.unwrap();
    assert_ne!(second, id);
    assert_eq!(api.reload(second).await.email, None);

    // There is still no password, so the account can be merged into one that has it
    let (_, bob) = api.register("bob").await;
    let result = api.connect(&bob, "1").await.unwrap();
    assert_eq!(result["merge"]["user"]["id"], json!(id.to_string()));

    // A password is enough now, and from then on it is an account of its own
    let password = format!(r#"mutation {{ setPassword(password: "{PASSWORD}") {{ token }} }}"#);
    api.run(Some(&session), &password).await.unwrap();
    api.login(&email, PASSWORD).await.unwrap();
    assert_eq!(api.connect(&bob, "1").await, Err(1023));
    assert_eq!(api.login_discord(&format!("3,{email}")).await, Err(1021));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn discord_fills_in_a_missing_picture(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, _) = api.login_discord("31").await.unwrap();
    let avatar = api.reload(id).await.avatar.unwrap();
    // Only a missing one
    api.login_discord("31").await.unwrap();
    let same = api.reload(id).await.avatar.unwrap();
    assert_eq!(same.filename, avatar.filename);

    // Not getting it does not stop the login
    let (without, _) = api.login_discord("32").await.unwrap();
    assert!(api.reload(without).await.avatar.is_none());

    // Accounts that connect it later get it too
    let mut user = api.reload(id).await;
    user.discord_meta = None;
    api.save(&mut user).await;
    let (id, session) = api.register("alice").await;
    api.connect(&session, "31").await.unwrap();
    assert!(api.reload(id).await.avatar.is_some());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn connect_and_disconnect_discord(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, session) = api.register("alice").await;

    let connected = json!({ "user": { "discord": { "id": "1" } }, "merge": null });
    assert_eq!(api.connect(&session, "1").await.unwrap(), connected);
    // Again only refreshes it
    assert_eq!(api.connect(&session, "1").await.unwrap(), connected);
    assert_eq!(api.login_discord("1").await.unwrap().0, id);
    assert_eq!(api.reload(id).await.username, "alice");

    // One at a time, and not the one of another account with a password
    assert_eq!(api.connect(&session, "2").await, Err(1022));
    let (_, other) = api.register("bob").await;
    assert_eq!(api.connect(&other, "1").await, Err(1023));

    let disconnect = "mutation { disconnectDiscord { discord { id } } }";
    let result = api.run(Some(&session), disconnect).await.unwrap();
    assert_eq!(result, json!({ "discord": null }));
    api.connect(&other, "1").await.unwrap();

    // Without a password there would be no way to log in
    let (_, discord_only) = api.login_discord("3").await.unwrap();
    assert_eq!(api.run(Some(&discord_only), disconnect).await, Err(103));
    let password = r#"mutation { setPassword(password: "correct horse") { token } }"#;
    assert_eq!(api.run(Some(&discord_only), password).await, Err(103));
    let password = format!(
        r#"mutation {{ setPassword(password: "{PASSWORD}", email: "{}") {{ token }} }}"#,
        api.email("carol")
    );
    let result = api.run(Some(&discord_only), &password).await.unwrap();
    let session = result["token"].as_str().unwrap();
    api.run(Some(session), disconnect).await.unwrap();
    api.login(&api.email("carol"), PASSWORD).await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_state_only_works_for_what_it_was_made_for(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (_, alice) = api.register("alice").await;
    let (bob_id, bob) = api.register("bob").await;

    // Alice makes Bob open the page that connects her Discord
    let state = api.connect_state(&alice).await;
    assert_eq!(api.connect_with(&bob, "1", &state).await, Err(1003));
    assert!(api.reload(bob_id).await.discord_meta.is_none());

    let login =
        showtimes_session::create_discord_session_state("", api.sessions.get_signer()).unwrap();
    assert!(api.connect_with(&bob, "1", &login).await.is_err());
    let auth = format!(r#"mutation {{ auth(token: "1", state: "{state}") {{ token }} }}"#);
    assert!(api.run(None, &auth).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_placeholder_is_merged_right_away(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, session) = api.register("alice").await;
    let placeholder = User::new("1".into(), Some(DiscordUser::new("1", "1")));
    let mut placeholder = placeholder.with_unregistered();
    let key = showtimes_shared::APIKey::new();
    placeholder.api_key.push(APIKey::new(
        "key",
        key,
        APIKeyCapability::queries().to_vec(),
    ));
    placeholder.kind = UserKind::Admin;
    api.save(&mut placeholder).await;

    // Both are in the first server, only the placeholder is in the second
    let both = api
        .server(vec![
            ServerUser::new(id, UserPrivilege::ProjectManager),
            ServerUser::new(placeholder.id, UserPrivilege::Admin),
        ])
        .await;
    let only = api
        .server(vec![ServerUser::new(placeholder.id, UserPrivilege::Owner)])
        .await;
    let make_project = async |server_id, title: &str| {
        let kind = ProjectType::Series;
        let roles = kind.kind().default_roles();
        let mut p =
            Project::new_with_poster_roles(title, kind, server_id, Poster::default(), roles)
                .unwrap();
        let mut conn = api.db.acquire().await.unwrap();
        projects::save(&mut conn, &mut p).await.unwrap();
        p
    };
    let first_project = make_project(both.id, "First").await.id;
    let second_project = make_project(both.id, "Second").await.id;
    let mut both = both;
    both.owners[0].extras = vec![first_project];
    both.owners[1].extras = vec![first_project, second_project];
    let mut conn = api.db.acquire().await.unwrap();
    servers::save(&mut conn, &mut both).await.unwrap();
    let kind = ProjectType::Series;
    let roles = kind.kind().default_roles();
    let mut project =
        Project::new_with_poster_roles("A project", kind, only.id, Poster::default(), roles)
            .unwrap();
    project.assignees[0].set_actor(Some(placeholder.id));
    projects::save(&mut conn, &mut project).await.unwrap();
    drop(conn);

    let result = api.connect(&session, "1").await.unwrap();
    assert_eq!(result["merge"], Value::Null);

    let user = api.reload(id).await;
    assert_eq!(user.username, "alice");
    assert_eq!(user.kind, UserKind::Admin);
    assert_eq!(user.discord_meta.unwrap().id, "1");
    let by_key = users::find_by_api_keys(&api.db, &[key]).await.unwrap();
    assert_eq!(by_key[0].id, id);
    let gone = users::find_by_ids(&api.db, &[placeholder.id]).await;
    assert!(gone.unwrap().is_empty());

    let ids = [both.id, only.id];
    for server in servers::find_by_ids(&api.db, &ids).await.unwrap() {
        let [member] = server.owners.as_slice() else {
            panic!("{:?}", server.owners);
        };
        assert_eq!(member.id, id);
        if server.id == both.id {
            assert_eq!(member.privilege, UserPrivilege::Admin);
            let mut extras = member.extras.clone();
            extras.sort_unstable();
            let mut expected = [first_project, second_project];
            expected.sort_unstable();
            assert_eq!(extras, expected);
        } else {
            assert_eq!(member.privilege, UserPrivilege::Owner);
        }
    }
    let saved = projects::find_by_ids(&api.db, &[project.id]).await.unwrap();
    assert_eq!(saved[0].assignees[0].actor(), Some(id));

    let (kind, data): (String, Value) =
        sqlx::query_as("SELECT kind, data FROM events WHERE kind = 'user_merged'")
            .fetch_one(&api.db)
            .await
            .unwrap();
    assert_eq!(kind, "user_merged");
    let expected = json!({ "id": id.to_string(), "merged": placeholder.id.to_string(), "merged_username": "1" });
    assert_eq!(data, expected);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_real_account_is_merged_after_confirming(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (other_id, other) = api.login_discord("1").await.unwrap();
    let server = api
        .server(vec![ServerUser::new(other_id, UserPrivilege::Owner)])
        .await;
    let (id, session) = api.register("alice").await;
    let (_, bob) = api.register("bob").await;

    let result = api.connect(&session, "1").await.unwrap();
    assert_eq!(result["user"]["discord"], Value::Null);
    assert_eq!(result["merge"]["user"]["id"], json!(other_id.to_string()));
    let token = result["merge"]["token"].as_str().unwrap();
    // Nothing happened yet
    assert!(api.reload(other_id).await.discord_meta.is_some());

    // The token is for this user only, and trying it uses it up
    assert_eq!(api.confirm(&bob, token).await, Err(130));
    assert_eq!(api.confirm(&session, token).await, Err(130));

    let result = api.connect(&session, "1").await.unwrap();
    let token = result["merge"]["token"].as_str().unwrap();
    let merged = api.confirm(&session, token).await.unwrap();
    assert_eq!(merged["discord"]["id"], json!("1"));
    let servers = servers::find_by_ids(&api.db, &[server.id]).await.unwrap();
    assert_eq!(servers[0].owners[0].id, id);
    assert_eq!(api.login_discord("1").await.unwrap().0, id);
    // Their old session is for an account that is gone
    let session = api.session(&other).await;
    if let Some(session) = session {
        let id = Ulid::from_string(session.get_claims().get_metadata()).unwrap();
        assert!(users::find_by_ids(&api.db, &[id]).await.unwrap().is_empty());
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_merge_is_checked_again_when_confirmed(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (_, other) = api.login_discord("1").await.unwrap();
    let (_, session) = api.register("alice").await;
    let result = api.connect(&session, "1").await.unwrap();
    let token = result["merge"]["token"].as_str().unwrap();

    // The other account gets a password in the meantime
    let password = format!(
        r#"mutation {{ setPassword(password: "{PASSWORD}", email: "{}") {{ token }} }}"#,
        api.email("other")
    );
    api.run(Some(&other), &password).await.unwrap();
    assert_eq!(api.confirm(&session, token).await, Err(1023));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn log_in_with_a_passkey(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (id, session) = api.register("alice").await;
    let (_, other) = api.register("bob").await;
    let mut device = Device::new();

    // Whoever has only the session cannot add one
    assert_eq!(api.start_passkey(&session, "wrong").await, Err(1020));
    let started = api.start_passkey(&session, PASSWORD).await.unwrap();
    let selection = &started["options"]["authenticatorSelection"];
    assert_eq!(selection["residentKey"], json!("required"));
    assert_eq!(selection["userVerification"], json!("required"));
    let answer = device.create(&started["options"]);
    assert_eq!(api.finish_passkey(&other, &started, answer).await, Err(130));
    let passkey = api.add_passkey(&session, &mut device).await;

    assert_eq!(api.login_passkey(&mut device).await.unwrap().0, id);
    let (_, session) = api.login_passkey(&mut device).await.unwrap();
    let query = "{ current { user { passkeys { id name lastUsed } } } }";
    let current = api.run(Some(&session), query).await.unwrap();
    let listed = &current["user"]["passkeys"][0];
    assert_eq!(listed["id"], passkey["id"]);
    assert_eq!(listed["name"], json!("Phone"));
    assert!(listed["lastUsed"].is_string());

    let id = passkey["id"].as_str().unwrap();
    let remove = format!(r#"mutation {{ removePasskey(id: "{id}") {{ success }} }}"#);
    assert_eq!(api.run(Some(&other), &remove).await, Err(1026));
    api.run(Some(&session), &remove).await.unwrap();
    assert_eq!(api.login_passkey(&mut device).await, Err(1026));
}

/// Only knows the token "person", and is broken for "broken"
async fn fake_turnstile() -> Turnstile {
    let verify = |Form(form): Form<HashMap<String, String>>| async move {
        assert_eq!(form["secret"], "secret");
        Json(match form["response"].as_str() {
            "person" => json!({ "success": true, "error-codes": [] }),
            "broken" => json!({ "success": false, "error-codes": ["invalid-input-secret"] }),
            _ => json!({ "success": false, "error-codes": ["invalid-input-response"] }),
        })
    };
    let app = Router::new().route("/", routing::post(verify));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let config = showtimes_shared::config::Turnstile {
        site_key: "site".into(),
        secret_key: "secret".into(),
    };
    Turnstile::new(&config).with_url(&url)
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn bots_are_refused(db: DatabaseShared) {
    let api = Api::new(db).await;
    let turnstile = fake_turnstile().await;
    let run = async |query: &str| {
        // Not the limit for each address, this is not about that
        let request = Request::new(query)
            .data(ClientIp(
                showtimes_shared::ulid_serializer::default().to_string(),
            ))
            .data(turnstile.clone());
        let response = api.schema.execute(request).await;
        let response = serde_json::to_value(response).unwrap();
        let code = response.pointer("/errors/0/extensions/code");
        code.map_or(Ok(()), |code| Err(code.as_i64().unwrap()))
    };

    let account = |email: &str, captcha: &str| {
        format!(
            r#"mutation {{ registerUser(input: {{ username: "alice", email: "{}", password: "{PASSWORD}" {captcha} }}) {{ token }} }}"#,
            api.email(email)
        )
    };
    let passkey = |captcha: &str| {
        format!(
            r#"mutation {{ startPasskeySignup(input: {{ username: "alice" {captcha} }}) {{ token }} }}"#
        )
    };
    let reset = |captcha: &str| {
        format!(
            r#"mutation {{ requestPasswordReset(email: "{}" {captcha}) {{ success }} }}"#,
            api.email("alice")
        )
    };
    let refused = [
        ("", 106),
        (r#", captcha: """#, 106),
        (r#", captcha: "bot""#, 106),
        (r#", captcha: "broken""#, 107),
    ];
    for (captcha, code) in refused {
        assert_eq!(run(&account("alice", captcha)).await, Err(code));
        assert_eq!(run(&passkey(captcha)).await, Err(code));
        assert_eq!(run(&reset(captcha)).await, Err(code));
    }

    let person = r#", captcha: "person""#;
    assert_eq!(run(&account("alice", person)).await, Ok(()));
    api.mail().await;
    assert_eq!(run(&passkey(person)).await, Ok(()));
    // The refused ones did not count for this address, which has 3 in an hour
    assert_eq!(run(&reset(person)).await, Ok(()));
    api.mail().await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn passkey_only_signup_works_and_prevents_lockout(db: DatabaseShared) {
    let api = Api::new(db).await;
    let mut device = Device::new();

    let start = r#"mutation { startPasskeySignup(input: { username: "passkey-user", email: "pk@example.com", locale: "en" }) { token options } }"#;
    let started = api.run(None, start).await.unwrap();
    let answer = device.create(&started["options"]);
    let finish = "mutation($token: String!, $credential: JSON!) {
        finishPasskeySignup(token: $token, credential: $credential, name: \"Laptop\") {
            token user { id username email hasPassword passkeys { id name } }
        }
    }";
    let created = api
        .run_with(
            None,
            finish,
            json!({ "token": started["token"], "credential": answer }),
        )
        .await
        .unwrap();
    let (user_id, session) = login_result(created.clone());
    assert_eq!(created["user"]["username"], json!("passkey-user"));
    assert_eq!(created["user"]["email"], json!("pk@example.com"));
    assert_eq!(created["user"]["hasPassword"], json!(false));
    let passkey_id = created["user"]["passkeys"][0]["id"].as_str().unwrap();

    // Can log in with the new passkey
    assert_eq!(api.login_passkey(&mut device).await.unwrap().0, user_id);

    // Cannot remove the last passkey when there is no password or Discord
    let remove = format!(r#"mutation {{ removePasskey(id: "{passkey_id}") {{ success }} }}"#);
    assert_eq!(api.run(Some(&session), &remove).await, Err(103));

    // Adding a second passkey lets the first one be removed
    let mut second_device = Device::new();
    let second = api.add_passkey(&session, &mut second_device).await;
    assert_ne!(second["id"], json!(passkey_id));
    api.run(Some(&session), &remove).await.unwrap();
    // It is gone, so nothing happens
    assert!(api.run(Some(&session), &remove).await.is_err());
    let expected = [
        json!({ "type": "passkey_added", "name": "Phone" }),
        json!({ "type": "passkey_removed", "name": "Laptop" }),
    ];
    assert_eq!(api.security(user_id).await, expected);
    let login: String =
        sqlx::query_scalar("SELECT data->>'login' FROM events WHERE kind = 'user_created'")
            .fetch_one(&api.db)
            .await
            .unwrap();
    assert_eq!(login, "passkey");

    // Duplicate email is refused when starting passkey signup
    assert_eq!(api.run(None, start).await, Err(1002));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_wrong_passkey_is_refused(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (_, session) = api.register("alice").await;
    let mut device = Device::new();
    api.add_passkey(&session, &mut device).await;

    // Someone who knows the ID, but not the key
    let mut forged = Device::new();
    forged.id = device.id;
    forged.counter = 10;
    assert_eq!(api.login_passkey(&mut forged).await, Err(1026));
    // An unknown one
    assert_eq!(api.login_passkey(&mut Device::new()).await, Err(1026));
    // Signed on another site that passed on our challenge
    device.site = "https://ui.example.com.evil.example";
    assert_eq!(api.login_passkey(&mut device).await, Err(1026));
    device.site = SITE;
    // Someone found the device, but cannot unlock it
    device.verified = false;
    assert_eq!(api.login_passkey(&mut device).await, Err(1026));
    device.verified = true;
    // Not even an answer
    let started = api.run(None, "mutation { startPasskeyLogin { token options } }");
    let started = started.await.unwrap();
    let nothing = json!({ "rawId": "", "response": {} });
    assert_eq!(api.send_passkey(&started, nothing).await, Err(1026));

    // An answer works once, and not for another challenge
    let start = "mutation { startPasskeyLogin { token options } }";
    let first = api.run(None, start).await.unwrap();
    let second = api.run(None, start).await.unwrap();
    let answer = device.sign(&first["options"]);
    api.send_passkey(&first, answer.clone()).await.unwrap();
    assert_eq!(api.send_passkey(&first, answer.clone()).await, Err(130));
    assert_eq!(api.send_passkey(&second, answer).await, Err(1026));

    // A copy of the key is behind the original
    device.counter -= 1;
    assert_eq!(api.login_passkey(&mut device).await, Err(1026));
    api.login_passkey(&mut device).await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn passkeys_move_with_a_merge(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (_, other) = api.login_discord("1").await.unwrap();
    let mut device = Device::new();
    api.add_passkey(&other, &mut device).await;

    let (id, session) = api.register("alice").await;
    let result = api.connect(&session, "1").await.unwrap();
    let token = result["merge"]["token"].as_str().unwrap();
    api.confirm(&session, token).await.unwrap();
    assert_eq!(api.login_passkey(&mut device).await.unwrap().0, id);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_passkey_cannot_be_part_of_a_trap(db: DatabaseShared) {
    let api = Api::new(db).await;
    // Someone else's address, see `an_unverified_address_cannot_be_used_for_a_trap`
    let (_, session) = api.register("victim").await;
    api.mail().await;
    api.add_passkey(&session, &mut Device::new()).await;
    api.request_reset(&api.email("victim")).await;
    api.no_mail().await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn only_the_owner_of_a_discord_server_can_link_it(db: DatabaseShared) {
    let api = Api::new(db).await;
    let create = |guild: &str| {
        format!(
            r#"mutation {{ createServer(input: {{ name: "A server", integrations: [
                {{ id: "{guild}", kind: DISCORD_GUILD, action: ADD }}
            ] }}) {{ id }} }}"#
        )
    };
    let (_, on_discord) = api.login_discord("100").await.unwrap();
    assert_eq!(api.run(Some(&on_discord), &create("1")).await, Err(1028));
    assert_eq!(api.run(Some(&on_discord), &create("999")).await, Err(1028));
    let guilds = |registered: bool| Ok(json!([{ "id": "100", "registered": registered }]));
    let list = "{ discordGuilds { id registered } }";
    assert_eq!(api.run(Some(&on_discord), list).await, guilds(false));
    let server = api.run(Some(&on_discord), &create("100")).await.unwrap();
    // Every Discord server has one server here
    assert_eq!(api.run(Some(&on_discord), &create("100")).await, Err(2002));
    assert_eq!(api.run(Some(&on_discord), list).await, guilds(true));

    // Its admins can choose from the channels that the bot sees
    let channels = "{ servers { nodes { discordChannels { id name category } } } }";
    let expected = json!([
        { "id": "4", "name": "n4", "category": null },
        { "id": "2", "name": "n2", "category": "n1" },
    ]);
    let found = api.run(Some(&on_discord), channels).await.unwrap();
    assert_eq!(found["nodes"][0]["discordChannels"], expected);
    let (id, manager) = api.register("manager").await;
    sqlx::query("INSERT INTO server_members (server_id, user_id, privilege, position) SELECT id, $1, 'manager', 9 FROM servers")
        .bind(showtimes_shared::ulid_to_uuid(id))
        .execute(&api.db)
        .await
        .unwrap();
    assert_eq!(api.run(Some(&manager), channels).await, Err(1005));

    // Everyone who works there can find people to add, what they type stays one value
    let members = r#"{ servers { nodes { discordMembers(search: "n &limit=1 ") { id username nickname } } } }"#;
    let expected = json!([
        { "id": "5", "username": "n5", "nickname": "Nick" },
        { "id": "6", "username": "n6", "nickname": "N6" },
    ]);
    let found = api.run(Some(&manager), members).await.unwrap();
    assert_eq!(found["nodes"][0]["discordMembers"], expected);

    // The same goes for a server that is there already
    let update = format!(
        r#"mutation {{ updateServer(id: {}, input: {{ integrations: [
            {{ id: "1", originalId: "100", kind: DISCORD_GUILD, action: UPDATE }}
        ] }}) {{ id }} }}"#,
        server["id"]
    );
    assert_eq!(api.run(Some(&on_discord), &update).await, Err(1028));

    // The token is not readable in the database, and with another key signing in again helps
    let tokens = "SELECT count(*) FROM users WHERE discord_access_token LIKE 'enc:v1:%'";
    let count: i64 = sqlx::query_scalar(tokens).fetch_one(&api.db).await.unwrap();
    assert_eq!(count, 1);
    sqlx::query("UPDATE users SET discord_access_token = 'enc:v1:AAAA' WHERE discord_id = '100'")
        .execute(&api.db)
        .await
        .unwrap();
    assert_eq!(api.run(Some(&on_discord), list).await, Err(1027));

    // Someone who allowed less than we ask for now has to connect again
    let reconnect = "{ current { user { discord { reconnect } } } }";
    let needed = |needed: bool| Ok(json!({ "user": { "discord": { "reconnect": needed } } }));
    let less = "UPDATE users SET discord_scopes = '{identify,email}' WHERE discord_id = '100'";
    sqlx::query(less).execute(&api.db).await.unwrap();
    let asked = api.run(Some(&on_discord), reconnect).await;
    assert_eq!(asked, needed(true));
    let (_, on_discord) = api.login_discord("100").await.unwrap();
    let asked = api.run(Some(&on_discord), reconnect).await;
    assert_eq!(asked, needed(false));
    assert_eq!(api.run(Some(&on_discord), list).await, guilds(true));

    // Without Discord there is nobody to ask
    let (_, with_email) = api.register("someone").await;
    assert_eq!(api.run(Some(&with_email), &create("5")).await, Err(1027));
    assert_eq!(api.run(Some(&with_email), list).await, Err(1027));
    assert_eq!(api.run(None, list).await, Err(101));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn delete_an_account(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (alice_id, alice) = api.register("alice").await;
    let (bob_id, bob) = api.register("bob").await;
    let mut server = api
        .server(vec![
            ServerUser::new(alice_id, UserPrivilege::Owner),
            ServerUser::new(bob_id, UserPrivilege::Admin),
        ])
        .await;
    let delete = |arguments: String| format!("mutation {{ deleteUser{arguments} {{ success }} }}");
    let with_password = delete(format!(r#"(currentPassword: "{PASSWORD}")"#));

    // Not someone else, not without the password, and not while a server needs them
    assert_eq!(api.run(None, &with_password).await, Err(101));
    let other = delete(format!(
        r#"(id: "{bob_id}", currentPassword: "{PASSWORD}")"#
    ));
    assert_eq!(api.run(Some(&alice), &other).await, Err(1005));
    assert_eq!(api.run(Some(&bob), &delete(String::new())).await, Err(1020));
    assert_eq!(api.run(Some(&alice), &with_password).await, Err(1029));

    api.run(Some(&bob), &with_password).await.unwrap();
    assert!(!api.exists(bob_id).await);
    assert_eq!(api.login(&api.email("bob"), PASSWORD).await, Err(1020));
    server = servers::find_by_ids(&api.db, &[server.id])
        .await
        .unwrap()
        .remove(0);
    assert_eq!(server.owners.len(), 1);

    // An admin can delete others, but no other admin
    let (carol_id, _) = api.register("carol").await;
    let mut admin = api.reload(alice_id).await;
    admin.kind = UserKind::Admin;
    api.save(&mut admin).await;
    let carol = delete(format!(r#"(id: "{carol_id}")"#));
    let mut target = api.reload(carol_id).await;
    target.kind = UserKind::Admin;
    api.save(&mut target).await;
    assert_eq!(api.run(Some(&alice), &carol).await, Err(1005));
    target.kind = UserKind::User;
    api.save(&mut target).await;
    api.run(Some(&alice), &carol).await.unwrap();
    assert!(!api.exists(carol_id).await);

    // The log still has their names
    let gone: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT data->>'username', actor FROM events WHERE kind = 'user_deleted' ORDER BY id",
    )
    .fetch_all(&api.db)
    .await
    .unwrap();
    let by = |name: &str, actor: Ulid| (name.to_string(), Some(actor.to_string()));
    assert_eq!(gone, [by("bob", bob_id), by("carol", alice_id)]);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn members_can_add_people_by_discord_id(db: DatabaseShared) {
    let api = Api::new(db).await;
    let (alice_id, alice) = api.register("alice").await;
    let (_, bob) = api.register("bob").await;
    let server = api
        .server(vec![ServerUser::new(
            alice_id,
            UserPrivilege::ProjectManager,
        )])
        .await;
    let ensure = |server: String| {
        format!(
            r#"mutation {{ ensureDiscordUser(id: "42", username: "ghost"{server}) {{ username registered }} }}"#
        )
    };
    let here = ensure(format!(r#", serverId: "{}""#, server.id));
    assert_eq!(
        api.run(Some(&alice), &ensure(String::new())).await,
        Err(1005)
    );
    assert_eq!(api.run(Some(&bob), &here).await, Err(1005));
    let ghost = json!({ "username": "ghost", "registered": false });
    assert_eq!(api.run(Some(&alice), &here).await, Ok(ghost.clone()));
    // Someone who is known keeps the name
    let renamed = here.replace("\"ghost\"", "\"other\"");
    assert_eq!(api.run(Some(&alice), &renamed).await, Ok(ghost));
}

#[tokio::test]
async fn the_bot_only_reaches_guilds() {
    let client = DiscordClient::new("id", "secret").with_base_url(fake_discord().await);
    assert_eq!(client.get_text_channels("100").await.unwrap(), None);
    let client = client.with_bot_token(Some("bot-token".to_string()));
    let role = client.create_role("100", "A project", 0).await.unwrap();
    assert_eq!(role.as_deref(), Some("777"));
    // The bot is not in there
    assert!(client.get_text_channels("5").await.is_err());
    // This is not an ID, so it must not get into an address
    let other = client.get_text_channels("100/../../users/@me?").await;
    assert_eq!(other.unwrap(), None);
}
