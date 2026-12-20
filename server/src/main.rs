//! Kentcord server: auth, channels, messages, screenshots, GIF search, voice relay.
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
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, PgPool, Row};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use tokio::sync::{mpsc, RwLock};

const MAX_UPLOAD: usize = 5 * 1024 * 1024;

#[derive(Clone)]
struct AppState {
    db: PgPool,
    hub: Arc<RwLock<Hub>>,
    invite: Option<String>,
    giphy_key: Option<String>,
    http: reqwest::Client,
}

/// Live connections. One user may have several connections (e.g. two PCs).
#[derive(Default)]
struct Hub {
    conns: HashMap<u64, Conn>, // conn_id -> conn
    next_id: u64,
}

struct Conn {
    user_id: i64,
    username: String,
    tx: mpsc::Sender<Message>,
    voice: Option<i64>, // voice channel id
}

impl Hub {
    fn broadcast(&self, msg: &str) {
        for c in self.conns.values() {
            let _ = c.tx.try_send(Message::Text(msg.to_owned().into()));
        }
    }
    fn online(&self) -> Vec<serde_json::Value> {
        let mut seen = HashSet::new();
        self.conns
            .values()
            .filter(|c| seen.insert(c.user_id))
            .map(|c| json!({"id": c.user_id, "username": c.username}))
            .collect()
    }
    fn voice_map(&self) -> HashMap<i64, Vec<i64>> {
        let mut m: HashMap<i64, Vec<i64>> = HashMap::new();
        for c in self.conns.values() {
            if let Some(ch) = c.voice {
                let v = m.entry(ch).or_default();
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
type R<T> = Result<T, ApiErr>;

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
        .route("/api/channels", get(list_channels).post(create_channel))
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
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}"))
        .await
        .unwrap();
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
        "CREATE TABLE IF NOT EXISTS sessions (
            token TEXT PRIMARY KEY,
            user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE TABLE IF NOT EXISTS channels (
            id BIGSERIAL PRIMARY KEY,
            name TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('text','voice')),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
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
        "CREATE UNIQUE INDEX IF NOT EXISTS users_lower_name_idx ON users(lower(username))",
        "CREATE INDEX IF NOT EXISTS messages_channel_idx ON messages(channel_id, id DESC)",
    ];
    for s in stmts {
        sqlx::query(s).execute(db).await.expect("миграция");
    }
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM channels")
        .fetch_one(db)
        .await
        .unwrap();
    if n == 0 {
        sqlx::query("INSERT INTO channels (name, kind) VALUES ('общий','text'), ('Войс','voice')")
            .execute(db)
            .await
            .unwrap();
    }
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
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(48)
        .map(char::from)
        .collect()
}

async fn make_session(db: &PgPool, user_id: i64, username: &str) -> R<Json<serde_json::Value>> {
    let token = new_token();
    sqlx::query("INSERT INTO sessions (token, user_id) VALUES ($1,$2)")
        .bind(&token)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(Json(json!({"token": token, "user": {"id": user_id, "username": username}})))
}

async fn register(State(st): State<AppState>, Json(r): Json<AuthReq>) -> R<Json<serde_json::Value>> {
    if let Some(inv) = &st.invite {
        if &r.invite != inv {
            return Err(ApiErr(StatusCode::FORBIDDEN, "неверный инвайт-код".into()));
        }
    }
    let name = r.username.trim().to_string();
    if name.chars().count() < 2 || name.chars().count() > 24 {
        return Err(bad("ник: от 2 до 24 символов"));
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

async fn login(State(st): State<AppState>, Json(r): Json<AuthReq>) -> R<Json<serde_json::Value>> {
    let row = sqlx::query("SELECT id, username, pass_hash FROM users WHERE lower(username)=lower($1)")
        .bind(r.username.trim())
        .fetch_optional(&st.db)
        .await?;
    let err = || ApiErr(StatusCode::UNAUTHORIZED, "неверный ник или пароль".into());
    let row = row.ok_or_else(err)?;
    let hash: String = row.get("pass_hash");
    let parsed = PasswordHash::new(&hash).map_err(|_| err())?;
    Argon2::default()
        .verify_password(r.password.as_bytes(), &parsed)
        .map_err(|_| err())?;
    let name: String = row.get("username");
    make_session(&st.db, row.get("id"), &name).await
}

struct User {
    id: i64,
    username: String,
}

async fn user_by_token(db: &PgPool, token: &str) -> R<User> {
    let row = sqlx::query("SELECT u.id, u.username FROM sessions s JOIN users u ON u.id=s.user_id WHERE s.token=$1")
        .bind(token)
        .fetch_optional(db)
        .await?
        .ok_or(ApiErr(StatusCode::UNAUTHORIZED, "нужно войти".into()))?;
    Ok(User { id: row.get("id"), username: row.get("username") })
}

async fn auth(db: &PgPool, h: &HeaderMap) -> R<User> {
    let t = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(ApiErr(StatusCode::UNAUTHORIZED, "нужно войти".into()))?;
    user_by_token(db, t).await
}

// ---------- channels & messages ----------
async fn list_channels(State(st): State<AppState>, h: HeaderMap) -> R<Json<serde_json::Value>> {
    auth(&st.db, &h).await?;
    let rows = sqlx::query("SELECT id, name, kind FROM channels ORDER BY kind DESC, id")
        .fetch_all(&st.db)
        .await?;
    let v: Vec<_> = rows
        .iter()
        .map(|r| json!({"id": r.get::<i64,_>("id"), "name": r.get::<String,_>("name"), "kind": r.get::<String,_>("kind")}))
        .collect();
    Ok(Json(json!(v)))
}

#[derive(Deserialize)]
struct NewChannel {
    name: String,
    kind: String,
}

async fn create_channel(State(st): State<AppState>, h: HeaderMap, Json(c): Json<NewChannel>) -> R<Json<serde_json::Value>> {
    auth(&st.db, &h).await?;
    let name = c.name.trim();
    if name.is_empty() || name.chars().count() > 32 || !(c.kind == "text" || c.kind == "voice") {
        return Err(bad("неверное имя или тип канала"));
    }
    let id: i64 = sqlx::query_scalar("INSERT INTO channels (name, kind) VALUES ($1,$2) RETURNING id")
        .bind(name)
        .bind(&c.kind)
        .fetch_one(&st.db)
        .await?;
    let ch = json!({"id": id, "name": name, "kind": c.kind});
    st.hub.read().await.broadcast(&json!({"t": "channel_created", "channel": ch}).to_string());
    Ok(Json(ch))
}

#[derive(Deserialize)]
struct Page {
    before: Option<i64>,
    limit: Option<i64>,
}

const MSG_SELECT: &str = "SELECT m.id, m.channel_id, m.user_id, u.username, m.kind, m.content, m.attachment_id,
    extract(epoch from m.created_at)::bigint AS ts FROM messages m JOIN users u ON u.id=m.user_id";

fn msg_json(r: &sqlx::postgres::PgRow) -> serde_json::Value {
    json!({
        "id": r.get::<i64,_>("id"),
        "channel_id": r.get::<i64,_>("channel_id"),
        "user_id": r.get::<i64,_>("user_id"),
        "username": r.get::<String,_>("username"),
        "kind": r.get::<String,_>("kind"),
        "content": r.get::<String,_>("content"),
        "attachment_id": r.get::<Option<i64>,_>("attachment_id"),
        "ts": r.get::<i64,_>("ts"),
    })
}

async fn list_messages(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>, Query(p): Query<Page>) -> R<Json<serde_json::Value>> {
    auth(&st.db, &h).await?;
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
    v.reverse(); // oldest first
    Ok(Json(json!(v)))
}

// ---------- attachments ----------
async fn upload(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> R<Json<serde_json::Value>> {
    let u = auth(&st.db, &h).await?;
    if body.is_empty() || body.len() > MAX_UPLOAD {
        return Err(bad("файл больше 5 МБ"));
    }
    let mime = match body.get(..4) {
        Some([0xFF, 0xD8, 0xFF, _]) => "image/jpeg",
        Some([0x89, b'P', b'N', b'G']) => "image/png",
        Some([b'R', b'I', b'F', b'F']) => "image/webp",
        _ => return Err(bad("можно только картинки (jpg/png/webp)")),
    };
    let id: i64 = sqlx::query_scalar("INSERT INTO attachments (user_id, mime, data) VALUES ($1,$2,$3) RETURNING id")
        .bind(u.id)
        .bind(mime)
        .bind(body.as_ref())
        .fetch_one(&st.db)
        .await?;
    Ok(Json(json!({"id": id})))
}

async fn download(State(st): State<AppState>, h: HeaderMap, Path(id): Path<i64>) -> R<Response> {
    auth(&st.db, &h).await?;
    let row = sqlx::query("SELECT mime, data FROM attachments WHERE id=$1")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or(ApiErr(StatusCode::NOT_FOUND, "нет такого файла".into()))?;
    let mime: String = row.get("mime");
    let data: Vec<u8> = row.get("data");
    Ok((
        [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "private, max-age=31536000".into())],
        data,
    )
        .into_response())
}

// ---------- GIFs (GIPHY proxy, key stays on server) ----------
#[derive(Deserialize)]
struct GifQ {
    q: Option<String>,
}

async fn gifs(State(st): State<AppState>, h: HeaderMap, Query(q): Query<GifQ>) -> R<Json<serde_json::Value>> {
    auth(&st.db, &h).await?;
    let Some(key) = &st.giphy_key else {
        return Err(bad("на сервере не задан GIPHY_API_KEY"));
    };
    let query = q.q.unwrap_or_default();
    let (url, params): (&str, Vec<(&str, String)>) = if query.trim().is_empty() {
        ("https://api.giphy.com/v1/gifs/trending", vec![])
    } else {
        ("https://api.giphy.com/v1/gifs/search", vec![("q", query)])
    };
    let mut params = params;
    params.push(("api_key", key.clone()));
    params.push(("limit", "24".into()));
    params.push(("rating", "pg-13".into()));
    let resp: serde_json::Value = st
        .http
        .get(url)
        .query(&params)
        .send()
        .await
        .map_err(|_| bad("GIPHY недоступен"))?
        .json()
        .await
        .map_err(|_| bad("GIPHY вернул ерунду"))?;
    // Only small renditions: keeps client RAM low.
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
    VoiceJoin { channel_id: i64 },
    VoiceLeave,
    Speaking { on: bool },
    Ping,
}
fn default_kind() -> String {
    "text".into()
}

#[derive(Serialize)]
struct Ready<'a> {
    t: &'a str,
    user: serde_json::Value,
    online: Vec<serde_json::Value>,
    voice: HashMap<i64, Vec<i64>>,
}

async fn ws_conn(st: AppState, user: User, sock: WebSocket) {
    let (mut sink, mut stream) = sock.split();
    // Bounded queue: if a slow client lags, voice packets get dropped instead of eating server RAM.
    let (tx, mut rx) = mpsc::channel::<Message>(256);

    let conn_id = {
        let mut hub = st.hub.write().await;
        hub.next_id += 1;
        let id = hub.next_id;
        let was_online = hub.conns.values().any(|c| c.user_id == user.id);
        hub.conns.insert(id, Conn { user_id: user.id, username: user.username.clone(), tx: tx.clone(), voice: None });
        let ready = Ready {
            t: "ready",
            user: json!({"id": user.id, "username": user.username}),
            online: hub.online(),
            voice: hub.voice_map(),
        };
        let _ = tx.try_send(Message::Text(serde_json::to_string(&ready).unwrap().into()));
        if !was_online {
            hub.broadcast(&json!({"t":"presence","user":{"id":user.id,"username":user.username},"online":true}).to_string());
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
                // Opus frame -> forward to everyone else in the same voice channel,
                // prefixed with the sender's user id (8 bytes LE).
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

    // cleanup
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
            let content = content.trim().to_string();
            let kind = match kind.as_str() {
                "gif" if content.starts_with("https://") && content.contains("giphy.com/") => "gif",
                "image" if attachment_id.is_some() => "image",
                _ => "text",
            };
            if kind == "text" && (content.is_empty() || content.chars().count() > 2000) {
                return;
            }
            let res = sqlx::query(&format!(
                "WITH ins AS (INSERT INTO messages (channel_id, user_id, kind, content, attachment_id)
                 VALUES ($1,$2,$3,$4,$5) RETURNING *)
                 {} ",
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
                    let m = json!({"t": "message", "message": msg_json(&row)}).to_string();
                    st.hub.read().await.broadcast(&m);
                }
                Err(e) => eprintln!("send failed: {e}"),
            }
        }
        ClientMsg::VoiceJoin { channel_id } => {
            let is_voice: Option<bool> = sqlx::query_scalar("SELECT kind='voice' FROM channels WHERE id=$1")
                .bind(channel_id)
                .fetch_optional(&st.db)
                .await
                .ok()
                .flatten();
            if is_voice != Some(true) {
                return;
            }
            let mut hub = st.hub.write().await;
            if let Some(c) = hub.conns.get_mut(&conn_id) {
                c.voice = Some(channel_id);
            }
            let m = hub.voice_state_msg();
            hub.broadcast(&m);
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
