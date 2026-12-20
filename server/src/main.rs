//! Kentcord server: accounts, friends, DMs, private servers (≤10 members), voice relay.
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Path, Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use rand::{distributions::Alphanumeric, Rng};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{postgres::PgPoolOptions, PgPool, Row};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use tokio::sync::{mpsc, RwLock};

const MAX_UPLOAD: usize = 10 * 1024 * 1024;
/// Keep attachments under this total so the free 1 GB Neon database never fills up.
const STORAGE_HIGH: i64 = 750 * 1024 * 1024;
const STORAGE_LOW: i64 = 600 * 1024 * 1024;
const MAX_SERVER_MEMBERS: i64 = 10;

#[derive(Clone)]
struct AppState {
    db: PgPool,
    hub: Arc<RwLock<Hub>>,
    invite: Option<String>,
    giphy_key: Option<String>,
    http: reqwest::Client,
}

#[derive(Default)]
struct Hub {
    conns: HashMap<u64, Conn>,
    next_id: u64,
}

struct Conn {
    user_id: i64,
    username: String,
    avatar: Option<i64>,
    tx: mpsc::Sender<Message>,
    voice: Option<i64>,
}

impl Hub {
    fn broadcast(&self, msg: &str) {
        for c in self.conns.values() {
            let _ = c.tx.try_send(Message::Text(msg.to_owned().into()));
        }
    }
    fn send_to(&self, users: &[i64], msg: &str) {
        for c in self.conns.values() {
            if users.contains(&c.user_id) {
                let _ = c.tx.try_send(Message::Text(msg.to_owned().into()));
            }
        }
    }
    fn online(&self) -> Vec<Value> {
        let mut seen = HashSet::new();
        self.conns
            .values()
            .filter(|c| seen.insert(c.user_id))
            .map(|c| json!({"id": c.user_id, "username": c.username, "avatar": c.avatar}))
            .collect()
    }
    fn voice_map(&self) -> HashMap<String, Vec<i64>> {
        let mut m: HashMap<String, Vec<i64>> = HashMap::new();
        for c in self.conns.values() {
            if let Some(ch) = c.voice {
                let v = m.entry(ch.to_string()).or_default();
                if !v.contains(&c.user_id) {
                    v.push(c.user_id);
                }
            }
        }
        m
    }
    fn voice_state_msg(&self) -> String {
        json!({"t": "voice_state", "voice": self.voice_map()}).to_string()
    }
}

// ---------- errors ----------
struct ApiErr(StatusCode, String);
impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}
impl From<sqlx::Error> for ApiErr {
    fn from(e: sqlx::Error) -> Self {
        eprintln!("db error: {e}");
        ApiErr(StatusCode::INTERNAL_SERVER_ERROR, "ошибка базы".into())
    }
}
fn bad(msg: &str) -> ApiErr {
    ApiErr(StatusCode::BAD_REQUEST, msg.into())
}
fn forbidden(msg: &str) -> ApiErr {
    ApiErr(StatusCode::FORBIDDEN, msg.into())
}
type R<T> = Result<T, ApiErr>;
type J = R<Json<Value>>;

// ---------- main ----------
#[tokio::main]
async fn main() {
    let db_url = std::env::var("DATABASE_URL").expect("DATABASE_URL не задан");
    let db = PgPoolOptions::new()
        .max_connections(5)
        // close idle connections so Neon can scale to zero (saves free CU-hours)
        .min_connections(0)
        .idle_timeout(std::time::Duration::from_secs(60))
        .acquire_timeout(std::time::Duration::from_secs(20))
        .connect(&db_url)
        .await
        .expect("не удалось подключиться к базе");
    migrate(&db).await;

    let state = AppState {
        db,
        hub: Arc::new(RwLock::new(Hub::default())),
        invite: std::env::var("INVITE_CODE").ok().filter(|s| !s.is_empty()),
        giphy_key: std::env::var("GIPHY_API_KEY").ok().filter(|s| !s.is_empty()),
        http: reqwest::Client::new(),
    };

    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/api/register", post(register))
        .route("/api/login", post(login))
        .route("/api/state", get(get_state))
        .route("/api/users/search", get(search_users))
        .route("/api/users/{id}", get(get_user))
        .route("/api/me/profile", post(update_profile))
        .route("/api/friends/request", post(friend_request))
        .route("/api/friends/accept", post(friend_accept))
        .route("/api/friends/remove", post(friend_remove))
        .route("/api/dms", post(open_dm))
        .route("/api/servers", post(create_server))
        .route("/api/servers/{id}", get(get_server).delete(delete_server))
        .route("/api/servers/{id}/members", post(add_member))
        .route("/api/servers/{id}/members/{uid}", delete(remove_member))
        .route("/api/servers/{id}/channels", post(create_channel))
        .route("/api/channels/{id}/messages", get(list_messages))
        .route(
            "/api/attachments",
            post(upload).layer(DefaultBodyLimit::max(MAX_UPLOAD + 1024)),
        )
        .route("/api/attachments/{id}", get(download))
        .route("/api/gifs", get(gifs))
        .route("/ws", get(ws_upgrade))
        .with_state(state);

    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}")).await.unwrap();
    println!("kentcord server on :{port}");
    axum::serve(listener, app).await.unwrap();
}

async fn migrate(db: &PgPool) {
    let stmts = [
        "CREATE TABLE IF NOT EXISTS users (
            id BIGSERIAL PRIMARY KEY,
            username TEXT UNIQUE NOT NULL,
            pass_hash TEXT NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE UNIQUE INDEX IF NOT EXISTS users_lower_name_idx ON users(lower(username))",
        "CREATE TABLE IF NOT EXISTS sessions (
            token TEXT PRIMARY KEY,
            user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE TABLE IF NOT EXISTS servers (
            id BIGSERIAL PRIMARY KEY,
            name TEXT NOT NULL,
            owner_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE TABLE IF NOT EXISTS server_members (
            server_id BIGINT NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
            user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            joined_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            PRIMARY KEY (server_id, user_id))",
        "CREATE INDEX IF NOT EXISTS server_members_user_idx ON server_members(user_id)",
        "CREATE TABLE IF NOT EXISTS channels (
            id BIGSERIAL PRIMARY KEY,
            name TEXT NOT NULL,
            kind TEXT NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "ALTER TABLE channels ADD COLUMN IF NOT EXISTS server_id BIGINT REFERENCES servers(id) ON DELETE CASCADE",
        "ALTER TABLE channels DROP CONSTRAINT IF EXISTS channels_kind_check",
        "ALTER TABLE channels ADD CONSTRAINT channels_kind_check CHECK (kind IN ('text','voice','dm'))",
        "CREATE TABLE IF NOT EXISTS dm_members (
            channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
            user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            PRIMARY KEY (channel_id, user_id))",
        "CREATE INDEX IF NOT EXISTS dm_members_user_idx ON dm_members(user_id)",
        "CREATE TABLE IF NOT EXISTS friendships (
            requester BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            addressee BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            status TEXT NOT NULL DEFAULT 'pending',
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            PRIMARY KEY (requester, addressee))",
        "CREATE TABLE IF NOT EXISTS attachments (
            id BIGSERIAL PRIMARY KEY,
            user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            mime TEXT NOT NULL,
            data BYTEA NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE TABLE IF NOT EXISTS messages (
            id BIGSERIAL PRIMARY KEY,
            channel_id BIGINT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
            user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            kind TEXT NOT NULL DEFAULT 'text',
            content TEXT NOT NULL DEFAULT '',
            attachment_id BIGINT REFERENCES attachments(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE INDEX IF NOT EXISTS messages_channel_idx ON messages(channel_id, id DESC)",
        "ALTER TABLE users ADD COLUMN IF NOT EXISTS avatar_id BIGINT REFERENCES attachments(id) ON DELETE SET NULL",
        "ALTER TABLE users ADD COLUMN IF NOT EXISTS bio TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE attachments ADD COLUMN IF NOT EXISTS name TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE attachments ADD COLUMN IF NOT EXISTS size BIGINT NOT NULL DEFAULT 0",
        "UPDATE attachments SET size = length(data) WHERE size = 0",
        // the old shared "everyone" server is gone
        "DELETE FROM channels WHERE server_id IS NULL AND kind <> 'dm'",
        "CREATE OR REPLACE FUNCTION can_access(ch BIGINT, uid BIGINT) RETURNS BOOLEAN AS $$
            SELECT EXISTS (SELECT 1 FROM channels c WHERE c.id = ch AND (
                (c.server_id IS NOT NULL AND EXISTS (SELECT 1 FROM server_members m WHERE m.server_id = c.server_id AND m.user_id = uid))
                OR (c.kind = 'dm' AND EXISTS (SELECT 1 FROM dm_members d WHERE d.channel_id = c.id AND d.user_id = uid))))
         $$ LANGUAGE sql STABLE",
    ];
    for s in stmts {
        sqlx::query(s).execute(db).await.unwrap_or_else(|e| panic!("миграция: {e}\n{s}"));
    }
}

// ---------- helpers ----------
struct User {
    id: i64,
    username: String,
    avatar: Option<i64>,
}

async fn user_by_token(db: &PgPool, token: &str) -> R<User> {
    let row = sqlx::query("SELECT u.id, u.username, u.avatar_id FROM sessions s JOIN users u ON u.id=s.user_id WHERE s.token=$1")
        .bind(token)
        .fetch_optional(db)
        .await?
        .ok_or(ApiErr(StatusCode::UNAUTHORIZED, "нужно войти".into()))?;
    Ok(User { id: row.get("id"), username: row.get("username"), avatar: row.get("avatar_id") })
}

async fn auth(db: &PgPool, h: &HeaderMap) -> R<User> {
    let t = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(ApiErr(StatusCode::UNAUTHORIZED, "нужно войти".into()))?;
    user_by_token(db, t).await
}

async fn can_access(db: &PgPool, uid: i64, channel: i64) -> R<bool> {
    Ok(sqlx::query_scalar("SELECT can_access($1, $2)").bind(channel).bind(uid).fetch_one(db).await?)
}

async fn channel_members(db: &PgPool, channel: i64) -> Vec<i64> {
    sqlx::query_scalar(
        "SELECT user_id FROM server_members WHERE server_id = (SELECT server_id FROM channels WHERE id=$1)
         UNION SELECT user_id FROM dm_members WHERE channel_id=$1",
    )
    .bind(channel)
    .fetch_all(db)
    .await
    .unwrap_or_default()
}

async fn server_member_ids(db: &PgPool, server: i64) -> Vec<i64> {
    sqlx::query_scalar("SELECT user_id FROM server_members WHERE server_id=$1")
        .bind(server)
        .fetch_all(db)
        .await
        .unwrap_or_default()
}

async fn is_member(db: &PgPool, server: i64, uid: i64) -> R<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM server_members WHERE server_id=$1 AND user_id=$2)")
        .bind(server)
        .bind(uid)
        .fetch_one(db)
        .await?)
}

async fn are_friends(db: &PgPool, a: i64, b: i64) -> R<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM friendships WHERE status='accepted'
         AND ((requester=$1 AND addressee=$2) OR (requester=$2 AND addressee=$1)))",
    )
    .bind(a)
    .bind(b)
    .fetch_one(db)
    .await?)
}

fn user_json(r: &sqlx::postgres::PgRow) -> Value {
    json!({"id": r.get::<i64,_>("id"), "username": r.get::<String,_>("username"), "avatar": r.get::<Option<i64>,_>("avatar_id")})
}

/// Tell clients to re-fetch /api/state (friends, servers, DMs changed).
async fn refresh(st: &AppState, users: &[i64]) {
    st.hub.read().await.send_to(users, r#"{"t":"refresh"}"#);
}
async fn server_changed(st: &AppState, users: &[i64], server: i64) {
    st.hub.read().await.send_to(users, &json!({"t":"server_changed","server_id":server}).to_string());
}

// ---------- auth ----------
#[derive(Deserialize)]
struct AuthReq {
    username: String,
    password: String,
    #[serde(default)]
    invite: String,
}

fn new_token() -> String {
    rand::thread_rng().sample_iter(&Alphanumeric).take(48).map(char::from).collect()
}

async fn make_session(db: &PgPool, user_id: i64, username: &str) -> J {
    let token = new_token();
    sqlx::query("INSERT INTO sessions (token, user_id) VALUES ($1,$2)")
        .bind(&token)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(Json(json!({"token": token, "user": {"id": user_id, "username": username}})))
}

async fn register(State(st): State<AppState>, Json(r): Json<AuthReq>) -> J {
    if let Some(inv) = &st.invite {
        if &r.invite != inv {
            return Err(forbidden("неверный инвайт-код"));
        }
    }
    let name = r.username.trim().to_string();
    let n = name.chars().count();
    if !(2..=24).contains(&n) {
        return Err(bad("ник: от 2 до 24 символов"));
    }
    if name.chars().any(|c| c.is_whitespace()) {
        return Err(bad("ник без пробелов"));
    }
    if r.password.len() < 6 {
        return Err(bad("пароль: минимум 6 символов"));
    }
    let salt = SaltString::generate(&mut rand::rngs::OsRng);
    let hash = Argon2::default()
        .hash_password(r.password.as_bytes(), &salt)
        .map_err(|_| bad("ошибка хеширования"))?
        .to_string();
    let row = sqlx::query("INSERT INTO users (username, pass_hash) VALUES ($1,$2) ON CONFLICT DO NOTHING RETURNING id")
        .bind(&name)
        .bind(&hash)
        .fetch_optional(&st.db)
        .await?;
    let Some(row) = row else {
        return Err(ApiErr(StatusCode::CONFLICT, "ник уже занят".into()));
    };
    make_session(&st.db, row.get("id"), &name).await
}

async fn login(State(st): State<AppState>, Json(r): Json<AuthReq>) -> J {
    let row = sqlx::query("SELECT id, username, pass_hash FROM users WHERE lower(username)=lower($1)")
        .bind(r.username.trim())
        .fetch_optional(&st.db)
        .await?;
    let err = || ApiErr(StatusCode::UNAUTHORIZED, "неверный ник или пароль".into());
    let row = row.ok_or_else(err)?;
    let hash: String = row.get("pass_hash");
    let parsed = PasswordHash::new(&hash).map_err(|_| err())?;
    Argon2::default().verify_password(r.password.as_bytes(), &parsed).map_err(|_| err())?;
    let name: String = row.get("username");
    make_session(&st.db, row.get("id"), &name).await
}

// ---------- state (home screen data) ----------
async fn get_state(State(st): State<AppState>, h: HeaderMap) -> J {
    let me = auth(&st.db, &h).await?;
    let servers: Vec<Value> = sqlx::query(
        "SELECT s.id, s.name, s.owner_id FROM servers s JOIN server_members m ON m.server_id=s.id
         WHERE m.user_id=$1 ORDER BY m.joined_at",
    )
    .bind(me.id)
    .fetch_all(&st.db)
    .await?
    .iter()
    .map(|r| json!({"id": r.get::<i64,_>("id"), "name": r.get::<String,_>("name"), "owner_id": r.get::<i64,_>("owner_id")}))
    .collect();

    let rows = sqlx::query(
        "SELECT u.id, u.username, u.avatar_id, f.status, f.requester FROM friendships f
         JOIN users u ON u.id = CASE WHEN f.requester=$1 THEN f.addressee ELSE f.requester END
         WHERE f.requester=$1 OR f.addressee=$1 ORDER BY lower(u.username)",
    )
    .bind(me.id)
    .fetch_all(&st.db)
    .await?;
    let (mut friends, mut incoming, mut outgoing) = (vec![], vec![], vec![]);
    for r in rows {
        let u = user_json(&r);
        let status: String = r.get("status");
        let requester: i64 = r.get("requester");
        if status == "accepted" {
            friends.push(u);
        } else if requester == me.id {
            outgoing.push(u);
        } else {
            incoming.push(u);
        }
    }

    let dms: Vec<Value> = sqlx::query(
        "SELECT c.id AS channel_id, u.id AS uid, u.username, u.avatar_id,
                (SELECT max(id) FROM messages WHERE channel_id=c.id) AS last
         FROM dm_members me JOIN channels c ON c.id=me.channel_id
         JOIN dm_members o ON o.channel_id=c.id AND o.user_id<>$1
         JOIN users u ON u.id=o.user_id
         WHERE me.user_id=$1 ORDER BY last DESC NULLS LAST",
    )
    .bind(me.id)
    .fetch_all(&st.db)
    .await?
    .iter()
    .map(|r| {
        json!({"channel_id": r.get::<i64,_>("channel_id"),
               "user": {"id": r.get::<i64,_>("uid"), "username": r.get::<String,_>("username"), "avatar": r.get::<Option<i64>,_>("avatar_id")},
               "last": r.get::<Option<i64>,_>("last")})
    })
    .collect();

    Ok(Json(json!({
        "user": {"id": me.id, "username": me.username, "avatar": me.avatar},
        "servers": servers, "friends": friends, "incoming": incoming, "outgoing": outgoing, "dms": dms
    })))
}

#[derive(Deserialize)]
struct SearchQ {
    q: String,
}

async fn search_users(State(st): State<AppState>, h: HeaderMap, Query(q): Query<SearchQ>) -> J {
    let me = auth(&st.db, &h).await?;
    let term: String = q.q.trim().chars().filter(|c| !matches!(c, '%' | '_' | '\\')).collect();
    if term.is_empty() {
        return Ok(Json(json!([])));
    }
    let rows = sqlx::query(
        "SELECT id, username, avatar_id FROM users WHERE username ILIKE $1 || '%' AND id<>$2
         ORDER BY length(username), lower(username) LIMIT 20",
    )
    .bind(&term)
    .bind(me.id)
    .fetch_all(&st.db)
    .await?;
    Ok(Json(json!(rows.iter().map(user_json).collect::<Vec<_>>())))
}

// ---------- profiles ----------
async fn get_user(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>) -> J {
    auth(&st.db, &h).await?;
    let r = sqlx::query("SELECT id, username, avatar_id, bio FROM users WHERE id=$1")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or(ApiErr(StatusCode::NOT_FOUND, "нет такого пользователя".into()))?;
    let mut v = user_json(&r);
    v["bio"] = json!(r.get::<String,_>("bio"));
    Ok(Json(v))
}

#[derive(Deserialize)]
struct ProfileReq {
    bio: Option<String>,
    /// Some(id) = new avatar, Some(0) = remove
    avatar_id: Option<i64>,
}

async fn update_profile(State(st): State<AppState>, h: HeaderMap, Json(p): Json<ProfileReq>) -> J {
    let me = auth(&st.db, &h).await?;
    if let Some(bio) = &p.bio {
        let bio: String = bio.trim().chars().take(190).collect();
        sqlx::query("UPDATE users SET bio=$1 WHERE id=$2").bind(bio).bind(me.id).execute(&st.db).await?;
    }
    if let Some(aid) = p.avatar_id {
        if aid == 0 {
            sqlx::query("UPDATE users SET avatar_id=NULL WHERE id=$1").bind(me.id).execute(&st.db).await?;
        } else {
            let ok: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM attachments WHERE id=$1 AND user_id=$2 AND mime LIKE 'image/%')")
                .bind(aid)
                .bind(me.id)
                .fetch_one(&st.db)
                .await?;
            if !ok {
                return Err(bad("аватарка должна быть картинкой"));
            }
            sqlx::query("UPDATE users SET avatar_id=$1 WHERE id=$2").bind(aid).bind(me.id).execute(&st.db).await?;
        }
    }
    let r = sqlx::query("SELECT id, username, avatar_id, bio FROM users WHERE id=$1").bind(me.id).fetch_one(&st.db).await?;
    let mut v = user_json(&r);
    v["bio"] = json!(r.get::<String,_>("bio"));
    let mut hub = st.hub.write().await;
    for c in hub.conns.values_mut() {
        if c.user_id == me.id {
            c.avatar = r.get("avatar_id");
        }
    }
    hub.broadcast(&json!({"t": "profile", "user": v}).to_string());
    Ok(Json(v))
}

// ---------- friends ----------
#[derive(Deserialize)]
struct FriendReq {
    username: Option<String>,
    user_id: Option<i64>,
}

async fn friend_request(State(st): State<AppState>, h: HeaderMap, Json(f): Json<FriendReq>) -> J {
    let me = auth(&st.db, &h).await?;
    let target: Option<(i64, String)> = if let Some(id) = f.user_id {
        sqlx::query("SELECT id, username FROM users WHERE id=$1").bind(id).fetch_optional(&st.db).await?
    } else {
        let name = f.username.unwrap_or_default();
        sqlx::query("SELECT id, username FROM users WHERE lower(username)=lower($1)")
            .bind(name.trim())
            .fetch_optional(&st.db)
            .await?
    }
    .map(|r| (r.get("id"), r.get("username")));
    let Some((tid, tname)) = target else {
        return Err(ApiErr(StatusCode::NOT_FOUND, "такого ника нет".into()));
    };
    if tid == me.id {
        return Err(bad("нельзя добавить себя"));
    }
    let existing = sqlx::query(
        "SELECT requester, status FROM friendships WHERE (requester=$1 AND addressee=$2) OR (requester=$2 AND addressee=$1)",
    )
    .bind(me.id)
    .bind(tid)
    .fetch_optional(&st.db)
    .await?;
    if let Some(r) = existing {
        let status: String = r.get("status");
        let requester: i64 = r.get("requester");
        if status == "accepted" {
            return Err(bad("вы уже друзья"));
        }
        if requester == me.id {
            return Err(bad("заявка уже отправлена"));
        }
        // they already asked us -> accept
        sqlx::query("UPDATE friendships SET status='accepted' WHERE requester=$1 AND addressee=$2")
            .bind(tid)
            .bind(me.id)
            .execute(&st.db)
            .await?;
        refresh(&st, &[me.id, tid]).await;
        return Ok(Json(json!({"ok": true, "accepted": true, "username": tname})));
    }
    sqlx::query("INSERT INTO friendships (requester, addressee) VALUES ($1,$2)")
        .bind(me.id)
        .bind(tid)
        .execute(&st.db)
        .await?;
    refresh(&st, &[me.id, tid]).await;
    Ok(Json(json!({"ok": true, "accepted": false, "username": tname})))
}

#[derive(Deserialize)]
struct UserIdReq {
    user_id: i64,
}

async fn friend_accept(State(st): State<AppState>, h: HeaderMap, Json(f): Json<UserIdReq>) -> J {
    let me = auth(&st.db, &h).await?;
    let n = sqlx::query("UPDATE friendships SET status='accepted' WHERE requester=$1 AND addressee=$2 AND status='pending'")
        .bind(f.user_id)
        .bind(me.id)
        .execute(&st.db)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(bad("заявка не найдена"));
    }
    refresh(&st, &[me.id, f.user_id]).await;
    Ok(Json(json!({"ok": true})))
}

/// Decline an incoming request, cancel an outgoing one, or unfriend.
async fn friend_remove(State(st): State<AppState>, h: HeaderMap, Json(f): Json<UserIdReq>) -> J {
    let me = auth(&st.db, &h).await?;
    sqlx::query("DELETE FROM friendships WHERE (requester=$1 AND addressee=$2) OR (requester=$2 AND addressee=$1)")
        .bind(me.id)
        .bind(f.user_id)
        .execute(&st.db)
        .await?;
    refresh(&st, &[me.id, f.user_id]).await;
    Ok(Json(json!({"ok": true})))
}

// ---------- DMs ----------
async fn open_dm(State(st): State<AppState>, h: HeaderMap, Json(f): Json<UserIdReq>) -> J {
    let me = auth(&st.db, &h).await?;
    if !are_friends(&st.db, me.id, f.user_id).await? {
        return Err(forbidden("писать в ЛС можно только друзьям"));
    }
    let existing: Option<i64> = sqlx::query_scalar(
        "SELECT c.id FROM channels c
         JOIN dm_members a ON a.channel_id=c.id AND a.user_id=$1
         JOIN dm_members b ON b.channel_id=c.id AND b.user_id=$2
         WHERE c.kind='dm' LIMIT 1",
    )
    .bind(me.id)
    .bind(f.user_id)
    .fetch_optional(&st.db)
    .await?;
    if let Some(id) = existing {
        return Ok(Json(json!({"channel_id": id})));
    }
    let mut tx = st.db.begin().await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO channels (name, kind) VALUES ('', 'dm') RETURNING id")
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO dm_members (channel_id, user_id) VALUES ($1,$2), ($1,$3)")
        .bind(id)
        .bind(me.id)
        .bind(f.user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    refresh(&st, &[me.id, f.user_id]).await;
    Ok(Json(json!({"channel_id": id})))
}

// ---------- servers ----------
#[derive(Deserialize)]
struct NameReq {
    name: String,
}

async fn create_server(State(st): State<AppState>, h: HeaderMap, Json(r): Json<NameReq>) -> J {
    let me = auth(&st.db, &h).await?;
    let name = r.name.trim();
    if name.is_empty() || name.chars().count() > 32 {
        return Err(bad("название: от 1 до 32 символов"));
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM servers WHERE owner_id=$1").bind(me.id).fetch_one(&st.db).await?;
    if count >= 20 {
        return Err(bad("максимум 20 своих серверов"));
    }
    let mut tx = st.db.begin().await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO servers (name, owner_id) VALUES ($1,$2) RETURNING id")
        .bind(name)
        .bind(me.id)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO server_members (server_id, user_id) VALUES ($1,$2)")
        .bind(id)
        .bind(me.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO channels (name, kind, server_id) VALUES ('общий','text',$1), ('Войс','voice',$1)")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    refresh(&st, &[me.id]).await;
    Ok(Json(json!({"id": id, "name": name, "owner_id": me.id})))
}

async fn get_server(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>) -> J {
    let me = auth(&st.db, &h).await?;
    if !is_member(&st.db, id, me.id).await? {
        return Err(forbidden("ты не участник этого сервера"));
    }
    let s = sqlx::query("SELECT id, name, owner_id FROM servers WHERE id=$1").bind(id).fetch_one(&st.db).await?;
    let channels: Vec<Value> = sqlx::query("SELECT id, name, kind FROM channels WHERE server_id=$1 ORDER BY kind DESC, id")
        .bind(id)
        .fetch_all(&st.db)
        .await?
        .iter()
        .map(|r| json!({"id": r.get::<i64,_>("id"), "name": r.get::<String,_>("name"), "kind": r.get::<String,_>("kind"), "server_id": id}))
        .collect();
    let members: Vec<Value> = sqlx::query(
        "SELECT u.id, u.username, u.avatar_id FROM server_members m JOIN users u ON u.id=m.user_id WHERE m.server_id=$1 ORDER BY m.joined_at",
    )
    .bind(id)
    .fetch_all(&st.db)
    .await?
    .iter()
    .map(user_json)
    .collect();
    Ok(Json(json!({
        "id": s.get::<i64,_>("id"), "name": s.get::<String,_>("name"), "owner_id": s.get::<i64,_>("owner_id"),
        "channels": channels, "members": members, "max_members": MAX_SERVER_MEMBERS
    })))
}

async fn delete_server(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>) -> J {
    let me = auth(&st.db, &h).await?;
    let owner: Option<i64> = sqlx::query_scalar("SELECT owner_id FROM servers WHERE id=$1").bind(id).fetch_optional(&st.db).await?;
    if owner != Some(me.id) {
        return Err(forbidden("удалить сервер может только владелец"));
    }
    let members = server_member_ids(&st.db, id).await;
    sqlx::query("DELETE FROM servers WHERE id=$1").bind(id).execute(&st.db).await?;
    refresh(&st, &members).await;
    Ok(Json(json!({"ok": true})))
}

async fn add_member(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>, Json(f): Json<UserIdReq>) -> J {
    let me = auth(&st.db, &h).await?;
    if !is_member(&st.db, id, me.id).await? {
        return Err(forbidden("ты не участник этого сервера"));
    }
    if !are_friends(&st.db, me.id, f.user_id).await? {
        return Err(forbidden("пригласить можно только друга"));
    }
    if is_member(&st.db, id, f.user_id).await? {
        return Err(bad("он уже на сервере"));
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM server_members WHERE server_id=$1").bind(id).fetch_one(&st.db).await?;
    if count >= MAX_SERVER_MEMBERS {
        return Err(bad("на сервере максимум 10 человек"));
    }
    sqlx::query("INSERT INTO server_members (server_id, user_id) VALUES ($1,$2) ON CONFLICT DO NOTHING")
        .bind(id)
        .bind(f.user_id)
        .execute(&st.db)
        .await?;
    let members = server_member_ids(&st.db, id).await;
    refresh(&st, &[f.user_id]).await;
    server_changed(&st, &members, id).await;
    Ok(Json(json!({"ok": true})))
}

/// Leave (uid == me) or kick (owner only).
async fn remove_member(State(st): State<AppState>, h: HeaderMap, Path((id, uid)): Path<(i64, i64)>) -> J {
    let me = auth(&st.db, &h).await?;
    let owner: Option<i64> = sqlx::query_scalar("SELECT owner_id FROM servers WHERE id=$1").bind(id).fetch_optional(&st.db).await?;
    let Some(owner) = owner else {
        return Err(ApiErr(StatusCode::NOT_FOUND, "сервер не найден".into()));
    };
    if uid == owner {
        return Err(bad("владелец не может выйти — удали сервер"));
    }
    if uid != me.id && me.id != owner {
        return Err(forbidden("кикать может только владелец"));
    }
    let before = server_member_ids(&st.db, id).await;
    sqlx::query("DELETE FROM server_members WHERE server_id=$1 AND user_id=$2")
        .bind(id)
        .bind(uid)
        .execute(&st.db)
        .await?;
    refresh(&st, &[uid]).await;
    server_changed(&st, &before, id).await;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct NewChannel {
    name: String,
    kind: String,
}

async fn create_channel(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>, Json(c): Json<NewChannel>) -> J {
    let me = auth(&st.db, &h).await?;
    if !is_member(&st.db, id, me.id).await? {
        return Err(forbidden("ты не участник этого сервера"));
    }
    let name = c.name.trim();
    if name.is_empty() || name.chars().count() > 32 || !(c.kind == "text" || c.kind == "voice") {
        return Err(bad("неверное имя или тип канала"));
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM channels WHERE server_id=$1").bind(id).fetch_one(&st.db).await?;
    if count >= 50 {
        return Err(bad("максимум 50 каналов"));
    }
    let cid: i64 = sqlx::query_scalar("INSERT INTO channels (name, kind, server_id) VALUES ($1,$2,$3) RETURNING id")
        .bind(name)
        .bind(&c.kind)
        .bind(id)
        .fetch_one(&st.db)
        .await?;
    let members = server_member_ids(&st.db, id).await;
    server_changed(&st, &members, id).await;
    Ok(Json(json!({"id": cid, "name": name, "kind": c.kind, "server_id": id})))
}

// ---------- messages ----------
#[derive(Deserialize)]
struct Page {
    before: Option<i64>,
    limit: Option<i64>,
}

const MSG_SELECT: &str = "SELECT m.id, m.channel_id, m.user_id, u.username, u.avatar_id, m.kind, m.content, m.attachment_id,
    a.name AS file_name, a.size AS file_size, a.mime AS mime,
    extract(epoch from m.created_at)::bigint AS ts FROM messages m JOIN users u ON u.id=m.user_id
    LEFT JOIN attachments a ON a.id=m.attachment_id";

fn msg_json(r: &sqlx::postgres::PgRow) -> Value {
    json!({
        "id": r.get::<i64,_>("id"),
        "channel_id": r.get::<i64,_>("channel_id"),
        "user_id": r.get::<i64,_>("user_id"),
        "username": r.get::<String,_>("username"),
        "kind": r.get::<String,_>("kind"),
        "content": r.get::<String,_>("content"),
        "attachment_id": r.get::<Option<i64>,_>("attachment_id"),
        "avatar": r.get::<Option<i64>,_>("avatar_id"),
        "file_name": r.get::<Option<String>,_>("file_name"),
        "file_size": r.get::<Option<i64>,_>("file_size"),
        "mime": r.get::<Option<String>,_>("mime"),
        "ts": r.get::<i64,_>("ts"),
    })
}

async fn list_messages(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>, Query(p): Query<Page>) -> J {
    let me = auth(&st.db, &h).await?;
    if !can_access(&st.db, me.id, id).await? {
        return Err(forbidden("нет доступа к каналу"));
    }
    let limit = p.limit.unwrap_or(50).clamp(1, 100);
    let rows = sqlx::query(&format!(
        "{MSG_SELECT} WHERE m.channel_id=$1 AND ($2::bigint IS NULL OR m.id < $2) ORDER BY m.id DESC LIMIT $3"
    ))
    .bind(id)
    .bind(p.before)
    .bind(limit)
    .fetch_all(&st.db)
    .await?;
    let mut v: Vec<_> = rows.iter().map(msg_json).collect();
    v.reverse();
    Ok(Json(json!(v)))
}

// ---------- attachments ----------
#[derive(Deserialize)]
struct UploadQ {
    #[serde(default)]
    name: String,
}

fn guess_mime(body: &[u8], name: &str) -> String {
    match body.get(..4) {
        Some([0xFF, 0xD8, 0xFF, _]) => return "image/jpeg".into(),
        Some([0x89, b'P', b'N', b'G']) => return "image/png".into(),
        Some([b'G', b'I', b'F', b'8']) => return "image/gif".into(),
        _ => {}
    }
    if body.len() > 12 && &body[..4] == b"RIFF" && &body[8..12] == b"WEBP" {
        return "image/webp".into();
    }
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "3gp" => "video/3gpp",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        "apk" => "application/vnd.android.package-archive",
        _ => "application/octet-stream",
    }
    .into()
}

async fn upload(State(st): State<AppState>, h: HeaderMap, Query(q): Query<UploadQ>, body: Bytes) -> J {
    let u = auth(&st.db, &h).await?;
    if body.is_empty() || body.len() > MAX_UPLOAD {
        return Err(bad("файл больше 10 МБ"));
    }
    let name: String = q.name.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').take(120).collect();
    let mime = guess_mime(&body, &name);
    let id: i64 = sqlx::query_scalar("INSERT INTO attachments (user_id, mime, data, name, size) VALUES ($1,$2,$3,$4,$5) RETURNING id")
        .bind(u.id)
        .bind(&mime)
        .bind(body.as_ref())
        .bind(&name)
        .bind(body.len() as i64)
        .fetch_one(&st.db)
        .await?;
    trim_storage(&st.db, id).await;
    Ok(Json(json!({"id": id, "mime": mime})))
}

/// If attachments take too much space, delete the oldest (never avatars or the newest upload).
async fn trim_storage(db: &PgPool, keep: i64) {
    let total: i64 = sqlx::query_scalar("SELECT COALESCE(sum(size),0)::bigint FROM attachments").fetch_one(db).await.unwrap_or(0);
    if total <= STORAGE_HIGH {
        return;
    }
    let to_free = total - STORAGE_LOW;
    let res = sqlx::query(
        "DELETE FROM attachments WHERE id IN (
            SELECT id FROM (
                SELECT id, size, sum(size) OVER (ORDER BY id) AS running FROM attachments
                WHERE id <> $1 AND id NOT IN (SELECT avatar_id FROM users WHERE avatar_id IS NOT NULL)
            ) t WHERE running - size < $2)",
    )
    .bind(keep)
    .bind(to_free)
    .execute(db)
    .await;
    if let Ok(r) = res {
        eprintln!("storage trimmed: {} old files removed", r.rows_affected());
    }
}

async fn download(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>) -> R<Response> {
    let me = auth(&st.db, &h).await?;
    let row = sqlx::query(
        "SELECT a.mime, a.data, a.name FROM attachments a WHERE a.id=$1 AND (a.user_id=$2
            OR EXISTS (SELECT 1 FROM users u WHERE u.avatar_id=a.id)
            OR EXISTS (SELECT 1 FROM messages m WHERE m.attachment_id=a.id AND can_access(m.channel_id, $2)))",
    )
    .bind(id)
    .bind(me.id)
    .fetch_optional(&st.db)
    .await?
    .ok_or(ApiErr(StatusCode::NOT_FOUND, "нет такого файла".into()))?;
    let mime: String = row.get("mime");
    let data: Vec<u8> = row.get("data");
    Ok(([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "private, max-age=31536000".into())], data).into_response())
}

// ---------- GIFs ----------
#[derive(Deserialize)]
struct GifQ {
    q: Option<String>,
}

async fn gifs(State(st): State<AppState>, h: HeaderMap, Query(q): Query<GifQ>) -> J {
    auth(&st.db, &h).await?;
    let Some(key) = &st.giphy_key else {
        return Err(bad("на сервере не задан GIPHY_API_KEY"));
    };
    let query = q.q.unwrap_or_default();
    let (url, mut params): (&str, Vec<(&str, String)>) = if query.trim().is_empty() {
        ("https://api.giphy.com/v1/gifs/trending", vec![])
    } else {
        ("https://api.giphy.com/v1/gifs/search", vec![("q", query)])
    };
    params.push(("api_key", key.clone()));
    params.push(("limit", "24".into()));
    params.push(("rating", "pg-13".into()));
    let resp: Value = st
        .http
        .get(url)
        .query(&params)
        .send()
        .await
        .map_err(|_| bad("GIPHY недоступен"))?
        .json()
        .await
        .map_err(|_| bad("GIPHY вернул ерунду"))?;
    let out: Vec<_> = resp["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|g| {
                    let small = g["images"]["fixed_width_small"]["url"].as_str()?;
                    let chat = g["images"]["fixed_width"]["url"].as_str().unwrap_or(small);
                    Some(json!({"preview": small, "url": chat}))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Json(json!(out)))
}

// ---------- websocket ----------
#[derive(Deserialize)]
struct WsQ {
    token: String,
}

async fn ws_upgrade(State(st): State<AppState>, Query(q): Query<WsQ>, ws: WebSocketUpgrade) -> R<Response> {
    let user = user_by_token(&st.db, &q.token).await?;
    Ok(ws.on_upgrade(move |sock| ws_conn(st, user, sock)))
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum ClientMsg {
    Send {
        channel_id: i64,
        #[serde(default)]
        content: String,
        #[serde(default = "default_kind")]
        kind: String,
        attachment_id: Option<i64>,
    },
    VoiceJoin {
        channel_id: i64,
    },
    VoiceLeave,
    CallDecline {
        channel_id: i64,
    },
    Speaking {
        on: bool,
    },
    Ping,
}
fn default_kind() -> String {
    "text".into()
}

async fn ws_conn(st: AppState, user: User, sock: WebSocket) {
    let (mut sink, mut stream) = sock.split();
    let (tx, mut rx) = mpsc::channel::<Message>(256);

    let conn_id = {
        let mut hub = st.hub.write().await;
        hub.next_id += 1;
        let id = hub.next_id;
        let was_online = hub.conns.values().any(|c| c.user_id == user.id);
        hub.conns.insert(id, Conn { user_id: user.id, username: user.username.clone(), avatar: user.avatar, tx: tx.clone(), voice: None });
        let ready = json!({
            "t": "ready",
            "user": {"id": user.id, "username": user.username, "avatar": user.avatar},
            "online": hub.online(),
            "voice": hub.voice_map(),
        });
        let _ = tx.try_send(Message::Text(ready.to_string().into()));
        if !was_online {
            hub.broadcast(&json!({"t":"presence","user":{"id":user.id,"username":user.username,"avatar":user.avatar},"online":true}).to_string());
        }
        id
    };

    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(m).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            Message::Text(t) => {
                let Ok(cm) = serde_json::from_str::<ClientMsg>(&t) else { continue };
                handle_client_msg(&st, &user, conn_id, cm).await;
            }
            Message::Binary(b) => {
                if b.len() > 1500 {
                    continue;
                }
                let hub = st.hub.read().await;
                let Some(ch) = hub.conns.get(&conn_id).and_then(|c| c.voice) else { continue };
                let mut out = Vec::with_capacity(8 + b.len());
                out.extend_from_slice(&user.id.to_le_bytes());
                out.extend_from_slice(&b);
                let out = Bytes::from(out);
                for (id, c) in hub.conns.iter() {
                    if *id != conn_id && c.voice == Some(ch) && c.user_id != user.id {
                        let _ = c.tx.try_send(Message::Binary(out.clone()));
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    let mut hub = st.hub.write().await;
    let had_voice = hub.conns.remove(&conn_id).and_then(|c| c.voice).is_some();
    if !hub.conns.values().any(|c| c.user_id == user.id) {
        hub.broadcast(&json!({"t":"presence","user":{"id":user.id,"username":user.username},"online":false}).to_string());
    }
    if had_voice {
        let m = hub.voice_state_msg();
        hub.broadcast(&m);
    }
    drop(hub);
    writer.abort();
}

async fn handle_client_msg(st: &AppState, user: &User, conn_id: u64, cm: ClientMsg) {
    match cm {
        ClientMsg::Send { channel_id, content, kind, attachment_id } => {
            if !can_access(&st.db, user.id, channel_id).await.unwrap_or(false) {
                return;
            }
            let content = content.trim().to_string();
            let kind = match kind.as_str() {
                "gif" if content.starts_with("https://") && content.contains("giphy.com/") => "gif",
                "image" if attachment_id.is_some() => "image",
                "file" if attachment_id.is_some() => "file",
                _ => "text",
            };
            if kind == "text" && (content.is_empty() || content.chars().count() > 2000) {
                return;
            }
            let res = sqlx::query(&format!(
                "WITH ins AS (INSERT INTO messages (channel_id, user_id, kind, content, attachment_id)
                 VALUES ($1,$2,$3,$4,$5) RETURNING *) {}",
                MSG_SELECT.replace("FROM messages m", "FROM ins m")
            ))
            .bind(channel_id)
            .bind(user.id)
            .bind(kind)
            .bind(&content)
            .bind(attachment_id)
            .fetch_one(&st.db)
            .await;
            match res {
                Ok(row) => {
                    let members = channel_members(&st.db, channel_id).await;
                    let m = json!({"t": "message", "message": msg_json(&row)}).to_string();
                    st.hub.read().await.send_to(&members, &m);
                }
                Err(e) => eprintln!("send failed: {e}"),
            }
        }
        ClientMsg::VoiceJoin { channel_id } => {
            let ok: Option<bool> = sqlx::query_scalar("SELECT kind IN ('voice','dm') AND can_access(id, $2) FROM channels WHERE id=$1")
                .bind(channel_id)
                .bind(user.id)
                .fetch_optional(&st.db)
                .await
                .ok()
                .flatten();
            if ok != Some(true) {
                return;
            }
            let mut hub = st.hub.write().await;
            if let Some(c) = hub.conns.get_mut(&conn_id) {
                c.voice = Some(channel_id);
            }
            let m = hub.voice_state_msg();
            hub.broadcast(&m);
        }
        ClientMsg::CallDecline { channel_id } => {
            if !can_access(&st.db, user.id, channel_id).await.unwrap_or(false) {
                return;
            }
            let members = channel_members(&st.db, channel_id).await;
            let others: Vec<i64> = members.into_iter().filter(|m| *m != user.id).collect();
            let m = json!({"t":"call_declined","channel_id":channel_id,"user_id":user.id}).to_string();
            st.hub.read().await.send_to(&others, &m);
        }
        ClientMsg::VoiceLeave => {
            let mut hub = st.hub.write().await;
            if let Some(c) = hub.conns.get_mut(&conn_id) {
                c.voice = None;
            }
            let m = hub.voice_state_msg();
            hub.broadcast(&m);
        }
        ClientMsg::Speaking { on } => {
            let hub = st.hub.read().await;
            let Some(ch) = hub.conns.get(&conn_id).and_then(|c| c.voice) else { return };
            let m = json!({"t":"speaking","user_id":user.id,"on":on}).to_string();
            for c in hub.conns.values() {
                if c.voice == Some(ch) {
                    let _ = c.tx.try_send(Message::Text(m.clone().into()));
                }
            }
        }
        ClientMsg::Ping => {
            if let Some(c) = st.hub.read().await.conns.get(&conn_id) {
                let _ = c.tx.try_send(Message::Text(r#"{"t":"pong"}"#.into()));
            }
        }
    }
}
