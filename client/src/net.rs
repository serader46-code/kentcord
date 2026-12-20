//! Networking: one small single-threaded tokio runtime for HTTP + WebSocket.
use crate::proto::*;
use futures_util::{SinkExt, StreamExt};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc as smpsc, Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::{mpsc, Semaphore};
use tokio_tungstenite::tungstenite::Message;

pub enum Cmd {
    Auth { url: String, username: String, password: String, invite: String, register: bool },
    Start { url: String, token: String },
    Logout,
    LoadMessages { channel_id: i64, before: Option<i64> },
    Send { channel_id: i64, content: String, kind: &'static str },
    UploadFile { channel_id: i64, path: std::path::PathBuf },
    SetAvatar(std::path::PathBuf),
    RemoveAvatar,
    SetBio(String),
    GetUser(i64),
    CallDecline(i64),
    OpenFile { attachment_id: i64, name: String, mime: String },
    LoadLocal { key: String, path: std::path::PathBuf },
    UploadRgba { channel_id: i64, w: usize, h: usize, rgba: Vec<u8> },
    LoadState,
    LoadServer(i64),
    SearchUsers(String),
    FriendRequest { username: Option<String>, user_id: Option<i64> },
    FriendAccept(i64),
    FriendRemove(i64),
    OpenDm { user_id: i64, call: bool },
    CreateServer(String),
    DeleteServer(i64),
    AddMember { server: i64, user_id: i64 },
    RemoveMember { server: i64, user_id: i64 },
    CreateChannel { server: i64, name: String, kind: String },
    SearchGifs(String),
    Fetch { key: String, url: String, auth: bool, mode: FetchMode },
    OpenFull(i64),
    VoiceJoin(i64),
    VoiceLeave,
    Speaking(bool),
    VoiceOut(Vec<u8>),
}

#[derive(Clone, Copy)]
pub enum FetchMode {
    Avatar, // square, 128px
    Wallpaper, // background, up to 1600px
    Thumb, // screenshot preview
    Gif,   // animated, small
    Still, // first frame only (gif picker)
}

pub struct Frames {
    pub frames: Vec<(egui::ColorImage, u32)>, // image, delay ms
}

pub enum Ev {
    LoggedIn { url: String, token: String, user: UserInfo },
    AuthExpired,
    Error(String),
    Info(String),
    State(HomeState),
    ServerDetail(ServerDetail),
    ServerGone(i64),
    Search(Vec<UserInfo>),
    DmOpened { channel_id: i64, call: bool },
    ServerCreated(i64),
    UserProfile(Profile),
    Uploading(i32),
    Messages { channel_id: i64, msgs: Vec<Msg>, older: bool },
    Server(ServerEv),
    Gifs(Vec<GifItem>),
    Image { key: String, data: Option<Frames> },
    Ws(bool),
}

pub type CmdTx = mpsc::UnboundedSender<Cmd>;

struct Shared {
    base: Mutex<String>,
    token: Mutex<String>,
    ws_out: Mutex<Option<mpsc::UnboundedSender<Message>>>,
    gen: AtomicU64,
    ev: smpsc::Sender<Ev>,
    ctx: egui::Context,
    voice_in: smpsc::SyncSender<(i64, Vec<u8>)>,
    http: reqwest::Client,
    fetch_sem: Semaphore,
}

impl Shared {
    fn emit(&self, e: Ev) {
        let _ = self.ev.send(e);
        self.ctx.request_repaint();
    }
    fn base(&self) -> String {
        self.base.lock().unwrap().clone()
    }
    fn token(&self) -> String {
        self.token.lock().unwrap().clone()
    }
    fn ws_send(&self, m: Message) {
        if let Some(tx) = self.ws_out.lock().unwrap().as_ref() {
            let _ = tx.send(m);
        }
    }
    fn ws_json(&self, v: serde_json::Value) {
        self.ws_send(Message::Text(v.to_string().into()));
    }
}

pub fn spawn(ctx: egui::Context, voice_in: smpsc::SyncSender<(i64, Vec<u8>)>) -> (CmdTx, smpsc::Receiver<Ev>) {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
    let (ev_tx, ev_rx) = smpsc::channel();
    std::thread::Builder::new()
        .name("net".into())
        .stack_size(1 << 20)
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let sh = Arc::new(Shared {
                    base: Mutex::new(String::new()),
                    token: Mutex::new(String::new()),
                    ws_out: Mutex::new(None),
                    gen: AtomicU64::new(0),
                    ev: ev_tx,
                    ctx,
                    voice_in,
                    http: reqwest::Client::builder()
                        .timeout(Duration::from_secs(90)) // Render cold start can take ~1 min
                        .pool_max_idle_per_host(2)
                        .build()
                        .unwrap(),
                    fetch_sem: Semaphore::new(3),
                });
                while let Some(cmd) = cmd_rx.recv().await {
                    let sh = sh.clone();
                    tokio::spawn(async move { handle(sh, cmd).await });
                }
            });
        })
        .unwrap();
    (cmd_tx, ev_rx)
}

fn norm_url(u: &str) -> String {
    let u = u.trim().trim_end_matches('/');
    if u.starts_with("http://") || u.starts_with("https://") {
        u.to_string()
    } else {
        format!("https://{u}")
    }
}

async fn api_err(resp: reqwest::Response) -> String {
    let code = resp.status();
    match resp.json::<serde_json::Value>().await {
        Ok(v) => v["error"].as_str().map(String::from).unwrap_or_else(|| format!("ошибка {code}")),
        Err(_) => format!("ошибка {code}"),
    }
}

async fn handle(sh: Arc<Shared>, cmd: Cmd) {
    match cmd {
        Cmd::Auth { url, username, password, invite, register } => {
            let base = norm_url(&url);
            let ep = if register { "register" } else { "login" };
            let r = sh
                .http
                .post(format!("{base}/api/{ep}"))
                .json(&serde_json::json!({"username": username, "password": password, "invite": invite}))
                .send()
                .await;
            match r {
                Ok(resp) if resp.status().is_success() => {
                    let v: serde_json::Value = resp.json().await.unwrap_or_default();
                    let token = v["token"].as_str().unwrap_or_default().to_string();
                    let user: Option<UserInfo> = serde_json::from_value(v["user"].clone()).ok();
                    match user {
                        Some(user) => sh.emit(Ev::LoggedIn { url: base, token, user }),
                        None => sh.emit(Ev::Error("странный ответ сервера".into())),
                    }
                }
                Ok(resp) => sh.emit(Ev::Error(api_err(resp).await)),
                Err(e) => sh.emit(Ev::Error(format!("сервер недоступен: {e}"))),
            }
        }
        Cmd::Start { url, token } => {
            *sh.base.lock().unwrap() = norm_url(&url);
            *sh.token.lock().unwrap() = token;
            let gen = sh.gen.fetch_add(1, Ordering::SeqCst) + 1;
            load_state(&sh).await;
            ws_loop(sh, gen).await;
        }
        Cmd::Logout => {
            sh.gen.fetch_add(1, Ordering::SeqCst);
            *sh.ws_out.lock().unwrap() = None;
            sh.token.lock().unwrap().clear();
        }
        Cmd::LoadMessages { channel_id, before } => {
            let mut url = format!("{}/api/channels/{channel_id}/messages?limit=50", sh.base());
            if let Some(b) = before {
                url.push_str(&format!("&before={b}"));
            }
            match get_json::<Vec<Msg>>(&sh, &url).await {
                Ok(msgs) => sh.emit(Ev::Messages { channel_id, msgs, older: before.is_some() }),
                Err(e) => sh.emit(Ev::Error(e)),
            }
        }
        Cmd::Send { channel_id, content, kind } => {
            sh.ws_json(serde_json::json!({"t":"send","channel_id":channel_id,"content":content,"kind":kind}));
        }
        Cmd::UploadFile { channel_id, path } => {
            sh.emit(Ev::Uploading(1));
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
            let res = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, &'static str, String), String> {
                let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
                let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                let is_img = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp");
                if is_img && meta.len() <= 40 * 1024 * 1024 {
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        let out = compress(img)?;
                        let stem = name.rsplit_once('.').map(|x| x.0).unwrap_or(&name).to_string();
                        return Ok((out, "image", format!("{stem}.jpg")));
                    }
                }
                if meta.len() > 10 * 1024 * 1024 {
                    return Err("файл больше 10 МБ".into());
                }
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let kind = if ext == "gif" { "image" } else { "file" };
                Ok((bytes, kind, name))
            })
            .await
            .unwrap_or_else(|_| Err("ошибка".into()));
            upload_and_send(&sh, channel_id, res).await;
            sh.emit(Ev::Uploading(-1));
        }
        Cmd::SetAvatar(path) => {
            let res = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                let img = image::load_from_memory(&bytes).map_err(|_| "это не картинка".to_string())?;
                // square center crop, 256px
                let s = img.width().min(img.height());
                let img = img.crop_imm((img.width() - s) / 2, (img.height() - s) / 2, s, s).resize_exact(256, 256, image::imageops::FilterType::Triangle);
                let mut out = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&img.to_rgb8()).map_err(|e| e.to_string())?;
                Ok(out)
            })
            .await
            .unwrap_or_else(|_| Err("ошибка".into()));
            match res {
                Ok(data) => match upload_raw(&sh, data, "avatar.jpg").await {
                    Ok(id) => match post(&sh, "/api/me/profile", serde_json::json!({"avatar_id": id})).await {
                        Ok(_) => sh.emit(Ev::Info("Аватарка обновлена".into())),
                        Err(e) => sh.emit(Ev::Error(e)),
                    },
                    Err(e) => sh.emit(Ev::Error(e)),
                },
                Err(e) => sh.emit(Ev::Error(e)),
            }
        }
        Cmd::RemoveAvatar => {
            if let Err(e) = post(&sh, "/api/me/profile", serde_json::json!({"avatar_id": 0})).await {
                sh.emit(Ev::Error(e));
            }
        }
        Cmd::SetBio(bio) => match post(&sh, "/api/me/profile", serde_json::json!({"bio": bio})).await {
            Ok(_) => sh.emit(Ev::Info("Описание сохранено".into())),
            Err(e) => sh.emit(Ev::Error(e)),
        },
        Cmd::GetUser(id) => {
            if let Ok(p) = get_json::<Profile>(&sh, &format!("{}/api/users/{id}", sh.base())).await {
                sh.emit(Ev::UserProfile(p));
            }
        }
        Cmd::CallDecline(ch) => sh.ws_json(serde_json::json!({"t":"call_decline","channel_id":ch})),
        Cmd::OpenFile { attachment_id, name, mime } => {
            sh.emit(Ev::Info(format!("Скачиваю {name}…")));
            let r = sh.http.get(format!("{}/api/attachments/{attachment_id}", sh.base())).bearer_auth(sh.token()).send().await;
            match r {
                Ok(resp) if resp.status().is_success() => {
                    if let Ok(b) = resp.bytes().await {
                        let dir = downloads_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        let safe: String = name.chars().map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
                        let path = dir.join(if safe.is_empty() { format!("file_{attachment_id}") } else { safe });
                        if std::fs::write(&path, &b).is_ok() {
                            crate::platform::open_file(&path, &mime);
                            #[cfg(not(target_os = "android"))]
                            sh.emit(Ev::Info(format!("Сохранено в {}", path.display())));
                        }
                    }
                }
                _ => sh.emit(Ev::Error("файл не скачался (возможно, удалён)".into())),
            }
        }
        Cmd::LoadLocal { key, path } => {
            let data = tokio::task::spawn_blocking(move || std::fs::read(&path).ok().and_then(|b| decode(&b, FetchMode::Wallpaper)))
                .await
                .ok()
                .flatten();
            sh.emit(Ev::Image { key, data });
        }
        Cmd::UploadRgba { channel_id, w, h, rgba } => {
            let res = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                let img = image::RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or("битая картинка")?;
                compress(image::DynamicImage::ImageRgba8(img))
            })
            .await
            .unwrap_or_else(|_| Err("ошибка".into()));
            upload_and_send(&sh, channel_id, res.map(|d| (d, "image", "screenshot.jpg".to_string()))).await;
        }
        Cmd::LoadState => load_state(&sh).await,
        Cmd::LoadServer(id) => {
            let url = format!("{}/api/servers/{id}", sh.base());
            let resp = sh.http.get(&url).bearer_auth(sh.token()).send().await;
            match resp {
                Ok(r) if r.status().is_success() => match r.json::<ServerDetail>().await {
                    Ok(d) => sh.emit(Ev::ServerDetail(d)),
                    Err(e) => sh.emit(Ev::Error(format!("ответ: {e}"))),
                },
                Ok(r) if r.status() == reqwest::StatusCode::FORBIDDEN || r.status() == reqwest::StatusCode::NOT_FOUND => {
                    sh.emit(Ev::ServerGone(id))
                }
                Ok(r) => sh.emit(Ev::Error(api_err(r).await)),
                Err(e) => sh.emit(Ev::Error(format!("сеть: {e}"))),
            }
        }
        Cmd::SearchUsers(q) => {
            let url = reqwest::Url::parse_with_params(&format!("{}/api/users/search", sh.base()), &[("q", q)]).unwrap();
            if let Ok(v) = get_json::<Vec<UserInfo>>(&sh, url.as_str()).await {
                sh.emit(Ev::Search(v));
            }
        }
        Cmd::FriendRequest { username, user_id } => {
            match post(&sh, "/api/friends/request", serde_json::json!({"username": username, "user_id": user_id})).await {
                Ok(v) => {
                    let name = v["username"].as_str().unwrap_or("").to_string();
                    let msg = if v["accepted"].as_bool() == Some(true) {
                        format!("Вы теперь друзья с {name}")
                    } else {
                        format!("Заявка отправлена: {name}")
                    };
                    sh.emit(Ev::Info(msg));
                }
                Err(e) => sh.emit(Ev::Error(e)),
            }
        }
        Cmd::FriendAccept(uid) => {
            if let Err(e) = post(&sh, "/api/friends/accept", serde_json::json!({"user_id": uid})).await {
                sh.emit(Ev::Error(e));
            }
        }
        Cmd::FriendRemove(uid) => {
            if let Err(e) = post(&sh, "/api/friends/remove", serde_json::json!({"user_id": uid})).await {
                sh.emit(Ev::Error(e));
            }
        }
        Cmd::OpenDm { user_id, call } => match post(&sh, "/api/dms", serde_json::json!({"user_id": user_id})).await {
            Ok(v) => {
                if let Some(id) = v["channel_id"].as_i64() {
                    load_state(&sh).await;
                    sh.emit(Ev::DmOpened { channel_id: id, call });
                }
            }
            Err(e) => sh.emit(Ev::Error(e)),
        },
        Cmd::CreateServer(name) => match post(&sh, "/api/servers", serde_json::json!({"name": name})).await {
            Ok(v) => {
                if let Some(id) = v["id"].as_i64() {
                    load_state(&sh).await;
                    sh.emit(Ev::ServerCreated(id));
                }
            }
            Err(e) => sh.emit(Ev::Error(e)),
        },
        Cmd::DeleteServer(id) => {
            if let Err(e) = send_req(&sh, reqwest::Method::DELETE, &format!("/api/servers/{id}"), None).await {
                sh.emit(Ev::Error(e));
            }
        }
        Cmd::AddMember { server, user_id } => {
            match post(&sh, &format!("/api/servers/{server}/members"), serde_json::json!({"user_id": user_id})).await {
                Ok(_) => sh.emit(Ev::Info("Друг приглашён на сервер".into())),
                Err(e) => sh.emit(Ev::Error(e)),
            }
        }
        Cmd::RemoveMember { server, user_id } => {
            if let Err(e) = send_req(&sh, reqwest::Method::DELETE, &format!("/api/servers/{server}/members/{user_id}"), None).await {
                sh.emit(Ev::Error(e));
            }
        }
        Cmd::CreateChannel { server, name, kind } => {
            if let Err(e) = post(&sh, &format!("/api/servers/{server}/channels"), serde_json::json!({"name": name, "kind": kind})).await {
                sh.emit(Ev::Error(e));
            }
        }
        Cmd::SearchGifs(q) => {
            let url = reqwest::Url::parse_with_params(&format!("{}/api/gifs", sh.base()), &[("q", q)]).unwrap();
            match get_json::<Vec<GifItem>>(&sh, url.as_str()).await {
                Ok(v) => sh.emit(Ev::Gifs(v)),
                Err(e) => sh.emit(Ev::Error(e)),
            }
        }
        Cmd::Fetch { key, url, auth, mode } => {
            let _permit = sh.fetch_sem.acquire().await;
            let mut rq = sh.http.get(&url);
            if auth {
                rq = rq.bearer_auth(sh.token());
            }
            let bytes = match rq.send().await {
                Ok(r) if r.status().is_success() => r.bytes().await.ok(),
                _ => None,
            };
            let data = match bytes {
                Some(b) => tokio::task::spawn_blocking(move || decode(&b, mode)).await.ok().flatten(),
                None => None,
            };
            sh.emit(Ev::Image { key, data });
        }
        Cmd::OpenFull(id) => {
            let r = sh
                .http
                .get(format!("{}/api/attachments/{id}", sh.base()))
                .bearer_auth(sh.token())
                .send()
                .await;
            if let Ok(resp) = r {
                if let Ok(b) = resp.bytes().await {
                    let path = downloads_dir().join(format!("kentcord_{id}.jpg"));
                    let _ = std::fs::create_dir_all(downloads_dir());
                    if std::fs::write(&path, &b).is_ok() {
                        crate::platform::open_file(&path, "image/jpeg");
                    }
                }
            }
        }
        Cmd::VoiceJoin(id) => sh.ws_json(serde_json::json!({"t":"voice_join","channel_id":id})),
        Cmd::VoiceLeave => sh.ws_json(serde_json::json!({"t":"voice_leave"})),
        Cmd::Speaking(on) => sh.ws_json(serde_json::json!({"t":"speaking","on":on})),
        Cmd::VoiceOut(pkt) => sh.ws_send(Message::Binary(pkt.into())),
    }
}

fn downloads_dir() -> std::path::PathBuf {
    #[cfg(target_os = "android")]
    {
        crate::platform::cache_dir().join("downloads")
    }
    #[cfg(not(target_os = "android"))]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(|h| std::path::PathBuf::from(h).join("Downloads").join("Kentcord"))
            .unwrap_or_else(|| std::env::temp_dir().join("kentcord"))
    }
}

/// Shrink any screenshot to <=1920px JPEG so it stays small in the DB.
fn compress(img: image::DynamicImage) -> Result<Vec<u8>, String> {
    let img = if img.width() > 1920 || img.height() > 1920 {
        img.resize(1920, 1920, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
    enc.encode_image(&rgb).map_err(|e| e.to_string())?;
    if out.len() > 5 * 1024 * 1024 {
        return Err("даже после сжатия больше 5 МБ".into());
    }
    Ok(out)
}

async fn upload_raw(sh: &Shared, data: Vec<u8>, name: &str) -> Result<i64, String> {
    let url = reqwest::Url::parse_with_params(&format!("{}/api/attachments", sh.base()), &[("name", name)]).map_err(|e| e.to_string())?;
    let r = sh
        .http
        .post(url)
        .bearer_auth(sh.token())
        .header("content-type", "application/octet-stream")
        .timeout(Duration::from_secs(300))
        .body(data)
        .send()
        .await
        .map_err(|e| format!("сеть: {e}"))?;
    if !r.status().is_success() {
        return Err(api_err(r).await);
    }
    let v: serde_json::Value = r.json().await.unwrap_or_default();
    v["id"].as_i64().ok_or_else(|| "странный ответ сервера".to_string())
}

async fn upload_and_send(sh: &Shared, channel_id: i64, data: Result<(Vec<u8>, &'static str, String), String>) {
    let (data, kind, name) = match data {
        Ok(d) => d,
        Err(e) => return sh.emit(Ev::Error(e)),
    };
    match upload_raw(sh, data, &name).await {
        Ok(id) => sh.ws_json(serde_json::json!({"t":"send","channel_id":channel_id,"kind":kind,"attachment_id":id})),
        Err(e) => sh.emit(Ev::Error(e)),
    }
}

fn to_color(img: &image::RgbaImage) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

fn fit(img: image::DynamicImage, max_w: u32, max_h: u32) -> image::DynamicImage {
    if img.width() > max_w || img.height() > max_h {
        img.resize(max_w, max_h, image::imageops::FilterType::Triangle)
    } else {
        img
    }
}

fn decode(bytes: &[u8], mode: FetchMode) -> Option<Frames> {
    use image::AnimationDecoder;
    match mode {
        FetchMode::Avatar => {
            let img = image::load_from_memory(bytes).ok()?;
            let s = img.width().min(img.height());
            let img = img.crop_imm((img.width() - s) / 2, (img.height() - s) / 2, s, s).resize_exact(128, 128, image::imageops::FilterType::Triangle);
            Some(Frames { frames: vec![(to_color(&img.to_rgba8()), 0)] })
        }
        FetchMode::Wallpaper => {
            let img = fit(image::load_from_memory(bytes).ok()?, 1600, 1600);
            Some(Frames { frames: vec![(to_color(&img.to_rgba8()), 0)] })
        }
        FetchMode::Thumb => {
            let img = fit(image::load_from_memory(bytes).ok()?, 400, 300);
            Some(Frames { frames: vec![(to_color(&img.to_rgba8()), 0)] })
        }
        FetchMode::Still => {
            let img = fit(image::load_from_memory(bytes).ok()?, 110, 110);
            Some(Frames { frames: vec![(to_color(&img.to_rgba8()), 0)] })
        }
        FetchMode::Gif => {
            let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).ok()?;
            let mut frames = Vec::new();
            for f in dec.into_frames().take(60) {
                let f = f.ok()?;
                let (n, d) = f.delay().numer_denom_ms();
                let delay = (n / d.max(1)).max(20);
                let img = fit(image::DynamicImage::ImageRgba8(f.into_buffer()), 220, 220);
                frames.push((to_color(&img.to_rgba8()), delay));
            }
            if frames.is_empty() {
                return None;
            }
            Some(Frames { frames })
        }
    }
}

async fn get_json<T: serde::de::DeserializeOwned>(sh: &Shared, url: &str) -> Result<T, String> {
    let resp = sh.http.get(url).bearer_auth(sh.token()).send().await.map_err(|e| format!("сеть: {e}"))?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        sh.emit(Ev::AuthExpired);
        return Err("сессия истекла, войди заново".into());
    }
    if !resp.status().is_success() {
        return Err(api_err(resp).await);
    }
    resp.json::<T>().await.map_err(|e| format!("ответ: {e}"))
}

async fn load_state(sh: &Shared) {
    let url = format!("{}/api/state", sh.base());
    for attempt in 0..3 {
        match get_json::<HomeState>(sh, &url).await {
            Ok(st) => return sh.emit(Ev::State(st)),
            Err(e) if attempt == 2 => sh.emit(Ev::Error(e)),
            Err(_) => tokio::time::sleep(Duration::from_secs(3)).await,
        }
    }
}

async fn send_req(sh: &Shared, method: reqwest::Method, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    let mut rq = sh.http.request(method, format!("{}{path}", sh.base())).bearer_auth(sh.token());
    if let Some(b) = body {
        rq = rq.json(&b);
    }
    let resp = rq.send().await.map_err(|e| format!("сеть: {e}"))?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        sh.emit(Ev::AuthExpired);
        return Err("сессия истекла, войди заново".into());
    }
    if !resp.status().is_success() {
        return Err(api_err(resp).await);
    }
    Ok(resp.json().await.unwrap_or_default())
}

async fn post(sh: &Shared, path: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
    send_req(sh, reqwest::Method::POST, path, Some(body)).await
}

async fn ws_loop(sh: Arc<Shared>, gen: u64) {
    let mut backoff = 1u64;
    while sh.gen.load(Ordering::SeqCst) == gen {
        let ws_url = format!(
            "{}/ws?token={}",
            sh.base().replacen("https://", "wss://", 1).replacen("http://", "ws://", 1),
            sh.token()
        );
        match tokio_tungstenite::connect_async(&ws_url).await {
            Ok((ws, _)) => {
                backoff = 1;
                let (mut w, mut r) = ws.split();
                let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
                *sh.ws_out.lock().unwrap() = Some(tx);
                sh.emit(Ev::Ws(true));
                let mut ping = tokio::time::interval(Duration::from_secs(30));
                let mut check = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        m = r.next() => match m {
                            Some(Ok(Message::Text(t))) => {
                                if let Ok(ev) = serde_json::from_str::<ServerEv>(t.as_str()) {
                                    crate::notify::on_server_event(&ev);
                                    if !matches!(ev, ServerEv::Pong) { sh.emit(Ev::Server(ev)); }
                                }
                            }
                            Some(Ok(Message::Binary(b))) if b.len() > 8 => {
                                let uid = i64::from_le_bytes(b[..8].try_into().unwrap());
                                let _ = sh.voice_in.try_send((uid, b[8..].to_vec()));
                            }
                            Some(Ok(_)) => {}
                            _ => break,
                        },
                        o = rx.recv() => match o {
                            Some(m) => if w.send(m).await.is_err() { break },
                            None => break,
                        },
                        _ = ping.tick() => {
                            if w.send(Message::Text(r#"{"t":"ping"}"#.into())).await.is_err() { break }
                        }
                        _ = check.tick() => {
                            if sh.gen.load(Ordering::SeqCst) != gen { let _ = w.close().await; break }
                        }
                    }
                }
                *sh.ws_out.lock().unwrap() = None;
                sh.emit(Ev::Ws(false));
            }
            Err(_) => sh.emit(Ev::Ws(false)),
        }
        if sh.gen.load(Ordering::SeqCst) != gen {
            break;
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(15);
    }
}
