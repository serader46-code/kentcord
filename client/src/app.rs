//! Kentcord UI (desktop + Android).
use crate::{audio, ime::Ime, net, proto};
use egui::{Color32, Key, Pos2, Rect, RichText, Sense, Vec2};
use net::{Cmd, CmdTx, Ev, FetchMode};
use proto::*;

/// Phone layout: always on Android; on desktop with KENTCORD_MOBILE=1 (for testing in a narrow window).
fn mobile() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| cfg!(target_os = "android") || std::env::var_os("KENTCORD_MOBILE").is_some())
}
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

// ---------------- config ----------------
#[derive(Default, Serialize, Deserialize, Clone)]
struct Config {
    url: String,
    token: String,
    username: String,
    input: Option<String>,
    output: Option<String>,
    vad: Option<f32>,
    volume: Option<f32>,
    #[serde(default)]
    theme: String,
    accent: Option<[u8; 3]>,
}

pub static CONFIG_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn config_path() -> std::path::PathBuf {
    if let Some(d) = CONFIG_DIR.get() {
        return d.join("config.json");
    }
    let base = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("kentcord").join("config.json")
}
fn load_config() -> Config {
    std::fs::read(config_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn save_config(c: &Config) {
    let p = config_path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let _ = std::fs::write(p, serde_json::to_vec_pretty(c).unwrap());
}

// ---------------- colors / themes ----------------
const GREEN: Color32 = Color32::from_rgb(35, 165, 90);
const RED: Color32 = Color32::from_rgb(218, 55, 60);

#[derive(Clone, Copy)]
struct Theme {
    light: bool,
    dark: Color32,   // darkest background (login, user panel)
    side: Color32,   // side panels
    main: Color32,   // chat background
    input: Color32,  // input boxes
    hover: Color32,
    selected: Color32,
    text: Color32,   // headings, names
    msg: Color32,    // message text
    muted: Color32,
    accent: Color32,
}

const fn c(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const THEMES: [(&str, Theme); 6] = [
    ("Тёмная", Theme { light: false, dark: c(30, 31, 34), side: c(43, 45, 49), main: c(49, 51, 56), input: c(56, 58, 64), hover: c(53, 55, 60), selected: c(64, 66, 73), text: c(242, 243, 245), msg: c(219, 222, 225), muted: c(148, 155, 164), accent: c(88, 101, 242) }),
    ("AMOLED", Theme { light: false, dark: c(0, 0, 0), side: c(8, 8, 9), main: c(0, 0, 0), input: c(22, 22, 24), hover: c(20, 20, 22), selected: c(32, 32, 36), text: c(245, 245, 245), msg: c(220, 220, 222), muted: c(130, 133, 140), accent: c(88, 101, 242) }),
    ("Светлая", Theme { light: true, dark: c(227, 229, 232), side: c(242, 243, 245), main: c(255, 255, 255), input: c(235, 237, 239), hover: c(228, 230, 233), selected: c(212, 215, 220), text: c(6, 6, 7), msg: c(46, 51, 56), muted: c(92, 94, 102), accent: c(88, 101, 242) }),
    ("Фиолетовая", Theme { light: false, dark: c(18, 10, 30), side: c(28, 17, 45), main: c(36, 22, 58), input: c(50, 32, 78), hover: c(45, 28, 70), selected: c(60, 38, 92), text: c(245, 240, 255), msg: c(222, 214, 240), muted: c(160, 145, 190), accent: c(168, 85, 247) }),
    ("Розовая", Theme { light: false, dark: c(36, 18, 28), side: c(54, 27, 41), main: c(66, 33, 50), input: c(84, 43, 63), hover: c(76, 39, 58), selected: c(98, 50, 74), text: c(255, 240, 248), msg: c(240, 218, 230), muted: c(196, 150, 175), accent: c(236, 72, 153) }),
    ("Зелёная", Theme { light: false, dark: c(5, 14, 8), side: c(10, 24, 14), main: c(13, 31, 18), input: c(20, 44, 27), hover: c(18, 40, 24), selected: c(26, 56, 34), text: c(232, 255, 238), msg: c(205, 235, 213), muted: c(120, 165, 132), accent: c(34, 197, 94) }),
];

static THEME: std::sync::RwLock<Theme> = std::sync::RwLock::new(THEMES[0].1);

fn th() -> Theme {
    *THEME.read().unwrap()
}

fn apply_theme(ctx: &egui::Context, name: &str, accent: Option<[u8; 3]>) {
    let mut t = THEMES.iter().find(|(n, _)| *n == name).map(|x| x.1).unwrap_or(THEMES[0].1);
    if let Some([r, g, b]) = accent {
        t.accent = c(r, g, b);
    }
    *THEME.write().unwrap() = t;
    style(ctx);
}

fn name_color(name: &str) -> Color32 {
    const P: [Color32; 8] = [
        Color32::from_rgb(242, 63, 66),
        Color32::from_rgb(240, 178, 50),
        Color32::from_rgb(35, 165, 90),
        Color32::from_rgb(0, 168, 252),
        Color32::from_rgb(88, 101, 242),
        Color32::from_rgb(235, 69, 158),
        Color32::from_rgb(26, 188, 156),
        Color32::from_rgb(230, 126, 34),
    ];
    let h = name.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    P[(h % 8) as usize]
}

// ---------------- image cache (LRU, keeps RAM small) ----------------
enum Img {
    Loading,
    Failed,
    Ready { frames: Vec<(egui::TextureHandle, u32)>, total: u32, size: Vec2, used: u64 },
}

struct ImageCache {
    map: HashMap<String, Img>,
    tick: u64,
    cap: usize,
}

impl ImageCache {
    fn new() -> Self {
        Self { map: HashMap::new(), tick: 0, cap: 40 }
    }
    /// Returns texture + size for the current animation frame; requests download if missing.
    fn get(&mut self, key: &str, url: &str, auth: bool, mode: FetchMode, net: &CmdTx, now_ms: u64) -> Option<(egui::TextureId, Vec2, bool)> {
        self.tick += 1;
        match self.map.get_mut(key) {
            None => {
                self.map.insert(key.to_string(), Img::Loading);
                let _ = net.send(Cmd::Fetch { key: key.to_string(), url: url.to_string(), auth, mode });
                None
            }
            Some(Img::Ready { frames, total, size, used }) => {
                *used = self.tick;
                if frames.len() == 1 || *total == 0 {
                    return Some((frames[0].0.id(), *size, false));
                }
                let mut t = (now_ms % *total as u64) as u32;
                for (tex, d) in frames.iter() {
                    if t < *d {
                        return Some((tex.id(), *size, true));
                    }
                    t -= d;
                }
                Some((frames[0].0.id(), *size, true))
            }
            _ => None,
        }
    }
    fn failed(&self, key: &str) -> bool {
        matches!(self.map.get(key), Some(Img::Failed))
    }
    fn put(&mut self, ctx: &egui::Context, key: String, data: Option<net::Frames>) {
        let Some(data) = data else {
            self.map.insert(key, Img::Failed);
            return;
        };
        let size = Vec2::new(data.frames[0].0.size[0] as f32, data.frames[0].0.size[1] as f32);
        let total = data.frames.iter().map(|f| f.1).sum();
        let frames = data
            .frames
            .into_iter()
            .enumerate()
            .map(|(i, (img, d))| (ctx.load_texture(format!("{key}#{i}"), img, egui::TextureOptions::LINEAR), d))
            .collect();
        self.tick += 1;
        self.map.insert(key, Img::Ready { frames, total, size, used: self.tick });
        // evict least recently used (textures freed when handles drop)
        let ready: Vec<(u64, String)> = self
            .map
            .iter()
            .filter_map(|(k, v)| match v {
                Img::Ready { used, .. } => Some((*used, k.clone())),
                _ => None,
            })
            .collect();
        if ready.len() > self.cap {
            let mut ready = ready;
            ready.sort();
            for (_, k) in ready.into_iter().take(ready_len_over(self.cap, self.map.len())) {
                self.map.remove(&k);
            }
        }
    }
    fn clear_gif_picker(&mut self) {
        self.map.retain(|k, _| !k.starts_with("still:"));
    }
}
fn ready_len_over(cap: usize, len: usize) -> usize {
    len.saturating_sub(cap).max(1)
}

// ---------------- small helpers / widgets ----------------
fn ease(t: f32) -> f32 {
    egui::emath::easing::cubic_out(t.clamp(0.0, 1.0))
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

fn initial(name: &str) -> String {
    name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

/// Round avatar with first letter, optional online dot and speaking ring.
fn paint_avatar(p: &egui::Painter, c: Pos2, r: f32, name: &str, online: Option<bool>, speaking: f32, ring_bg: Color32) {
    if speaking > 0.0 {
        p.circle_stroke(c, r + 2.5, egui::Stroke::new(2.5_f32, GREEN.gamma_multiply(speaking)));
    }
    p.circle_filled(c, r, name_color(name));
    p.text(c, egui::Align2::CENTER_CENTER, initial(name), egui::FontId::proportional(r * 0.95), Color32::WHITE);
    if let Some(on) = online {
        let d = c + Vec2::splat(r * 0.72);
        let dr = (r * 0.3).max(4.0);
        p.circle_filled(d, dr + 2.0, ring_bg);
        if on {
            p.circle_filled(d, dr, GREEN);
        } else {
            p.circle_stroke(d, dr - 1.0, egui::Stroke::new(2.0_f32, th().muted));
        }
    }
}

/// Full-width clickable row with animated hover/selected background.
fn row(ui: &mut egui::Ui, h: f32, selected: bool) -> (egui::Response, Rect) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered() || selected, 0.12);
    let bg = if selected { th().selected } else { mix(th().selected.gamma_multiply(0.0), th().hover, hover) };
    ui.painter().rect_filled(rect.shrink2(Vec2::new(6.0, 1.0)), 6.0, bg);
    (resp.on_hover_cursor(egui::CursorIcon::PointingHand), rect)
}

/// Filled button that brightens smoothly on hover.
fn abutton(ui: &mut egui::Ui, text: &str, fill: Color32, size: Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
    let press = if resp.is_pointer_button_down_on() { 0.97 } else { 1.0 };
    let r = Rect::from_center_size(rect.center(), rect.size() * press);
    ui.painter().rect_filled(r, 8.0, mix(fill, Color32::WHITE, t * 0.12));
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(15.0), Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Small flat text/icon button.
fn ibutton(ui: &mut egui::Ui, text: &str, color: Color32, size: f32) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(size), color);
    let s = galley.size() + Vec2::splat(12.0);
    let (rect, resp) = ui.allocate_exact_size(s, Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
    if t > 0.0 {
        ui.painter().rect_filled(rect, 6.0, th().hover.gamma_multiply(t));
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Paints a "send" arrow (the ➤ glyph is missing on some phones).
fn send_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered() || resp.is_pointer_button_down_on(), 0.1);
    ui.painter().circle_filled(rect.center(), 20.0, mix(th().accent, Color32::WHITE, t * 0.15));
    let c = rect.center() + Vec2::new(2.0, 0.0);
    ui.painter().add(egui::Shape::convex_polygon(
        vec![c + Vec2::new(-7.0, -8.0), c + Vec2::new(9.0, 0.0), c + Vec2::new(-7.0, 8.0), c + Vec2::new(-4.0, 0.0)],
        Color32::WHITE,
        egui::Stroke::NONE,
    ));
    resp
}

fn badge(p: &egui::Painter, at: Pos2, n: u32) {
    let txt = if n > 99 { "99+".to_string() } else { n.to_string() };
    let w = 18.0f32.max(8.0 + 7.0 * txt.len() as f32);
    let r = Rect::from_center_size(at, Vec2::new(w, 18.0));
    p.rect_filled(r, 9.0, RED);
    p.text(r.center(), egui::Align2::CENTER_CENTER, txt, egui::FontId::proportional(11.0), Color32::WHITE);
}

fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new(text).small().strong().color(th().muted));
    });
    ui.add_space(2.0);
}

// ---------------- app state ----------------
#[derive(PartialEq)]
enum Screen {
    Login,
    Main,
}

#[derive(Clone, Copy, PartialEq)]
enum Nav {
    Friends,
    Dm(i64),
    Server(i64),
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Chats,
    Servers,
    Friends,
    Me,
}

#[derive(Clone, Copy, PartialEq)]
enum MScreen {
    Root,
    Channels(i64),
    Chat(i64),
}

#[derive(Clone, Copy, PartialEq)]
enum FTab {
    Online,
    All,
    Requests,
    Add,
}

enum Modal {
    None,
    CreateServer(String),
    CreateChannel { server: i64, name: String, voice: bool },
    ServerSettings(i64),
    Confirm { text: String, action: Confirm },
}

#[derive(Clone, Copy)]
enum Confirm {
    RemoveFriend(i64),
    LeaveServer(i64),
    DeleteServer(i64),
    Logout,
}

struct ChatMeta {
    title: String,
    dm_user: Option<UserInfo>,
    server: Option<i64>,
}

pub struct App {
    net: CmdTx,
    ev: mpsc::Receiver<Ev>,
    audio: audio::Audio,
    cfg: Config,
    screen: Screen,
    started: Instant,

    l_pass: String,
    l_invite: String,
    l_register: bool,
    busy: bool,
    toast: Option<(String, Instant, bool)>,

    me: Option<UserInfo>,
    home: Option<HomeState>,
    servers: HashMap<i64, ServerDetail>,
    nav: Nav,
    server_channel: HashMap<i64, i64>,
    tab: Tab,
    mstack: MScreen,
    nav_changed: Instant,

    messages: HashMap<i64, Vec<Msg>>,
    has_more: HashMap<i64, bool>,
    loading: HashSet<i64>,
    arrived: HashMap<i64, Instant>,
    unread: HashMap<i64, u32>,
    online: HashSet<i64>,
    names: HashMap<i64, String>,
    voice: HashMap<i64, Vec<i64>>,
    speaking: HashSet<i64>,
    my_voice: Option<i64>,
    ws_ok: bool,
    ring_dismissed: HashSet<i64>,

    input: String,
    input_id: egui::Id,
    ime: Ime,
    images: ImageCache,
    gif_open: bool,
    gif_query: String,
    gifs: Vec<GifItem>,
    modal: Modal,
    settings_open: bool,
    devices: (Vec<String>, Vec<String>),
    mic_test: bool,
    show_members: bool,

    ftab: FTab,
    fsearch: String,
    fsearch_sent: String,
    fsearch_at: Instant,
    fresults: Vec<UserInfo>,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let (vin_tx, vin_rx) = mpsc::sync_channel(200);
        let (net, ev) = net::spawn(cc.egui_ctx.clone(), vin_tx);
        let audio = audio::Audio::new(net.clone(), vin_rx);
        let mut cfg = load_config();
        apply_theme(&cc.egui_ctx, &cfg.theme, cfg.accent);
        if let Some(v) = cfg.vad {
            audio.shared.set_vad(v);
        }
        if let Some(v) = cfg.volume {
            audio.shared.set_volume(v);
        }
        if cfg.url.is_empty() {
            cfg.url = "https://kentcord.onrender.com".into();
        }
        let start = !cfg.token.is_empty();
        let app = App {
            net,
            ev,
            audio,
            screen: if start { Screen::Main } else { Screen::Login },
            started: Instant::now(),
            l_pass: String::new(),
            l_invite: String::new(),
            l_register: false,
            busy: false,
            toast: None,
            me: None,
            home: None,
            servers: HashMap::new(),
            nav: Nav::Friends,
            server_channel: HashMap::new(),
            tab: Tab::Chats,
            mstack: MScreen::Root,
            nav_changed: Instant::now(),
            messages: HashMap::new(),
            has_more: HashMap::new(),
            loading: HashSet::new(),
            arrived: HashMap::new(),
            unread: HashMap::new(),
            online: HashSet::new(),
            names: HashMap::new(),
            voice: HashMap::new(),
            speaking: HashSet::new(),
            my_voice: None,
            ws_ok: false,
            ring_dismissed: HashSet::new(),
            input: String::new(),
            input_id: egui::Id::new("chat_input"),
            ime: Ime::default(),
            images: ImageCache::new(),
            gif_open: false,
            gif_query: String::new(),
            gifs: vec![],
            modal: Modal::None,
            settings_open: false,
            devices: (vec![], vec![]),
            mic_test: false,
            show_members: true,
            ftab: FTab::Online,
            fsearch: String::new(),
            fsearch_sent: String::new(),
            fsearch_at: Instant::now(),
            fresults: vec![],
            cfg,
        };
        if start {
            let _ = app.net.send(Cmd::Start { url: app.cfg.url.clone(), token: app.cfg.token.clone() });
        }
        app
    }

    fn toast(&mut self, s: impl Into<String>, ok: bool) {
        self.toast = Some((s.into(), Instant::now(), ok));
    }

    fn my_id(&self) -> i64 {
        self.me.as_ref().map(|m| m.id).unwrap_or(-1)
    }

    fn name_of(&self, id: i64) -> String {
        self.names.get(&id).cloned().unwrap_or_else(|| format!("#{id}"))
    }

    // ---------- navigation ----------
    fn touch_nav(&mut self) {
        self.nav_changed = Instant::now();
        self.gif_open = false;
    }

    fn open_friends(&mut self) {
        self.nav = Nav::Friends;
        self.tab = Tab::Friends;
        self.mstack = MScreen::Root;
        self.touch_nav();
    }

    fn open_dm_channel(&mut self, ch: i64) {
        self.nav = Nav::Dm(ch);
        self.mstack = MScreen::Chat(ch);
        self.unread.remove(&ch);
        self.touch_nav();
    }

    fn open_server(&mut self, s: i64) {
        if !self.servers.contains_key(&s) {
            let _ = self.net.send(Cmd::LoadServer(s));
        }
        self.nav = Nav::Server(s);
        self.mstack = MScreen::Channels(s);
        self.touch_nav();
    }

    fn open_server_channel(&mut self, s: i64, ch: i64) {
        self.server_channel.insert(s, ch);
        self.nav = Nav::Server(s);
        self.mstack = MScreen::Chat(ch);
        self.unread.remove(&ch);
        self.touch_nav();
    }

    fn mobile_back(&mut self) {
        self.ime.hide();
        self.mstack = match self.mstack {
            MScreen::Chat(ch) => match self.chat_meta(ch).server {
                Some(s) => MScreen::Channels(s),
                None => MScreen::Root,
            },
            _ => MScreen::Root,
        };
        self.touch_nav();
    }

    fn server_text_channel(&self, s: i64) -> Option<i64> {
        let d = self.servers.get(&s)?;
        self.server_channel
            .get(&s)
            .copied()
            .filter(|c| d.channels.iter().any(|x| x.id == *c))
            .or_else(|| d.channels.iter().find(|c| c.kind == "text").map(|c| c.id))
    }

    fn current_chat(&self) -> Option<i64> {
        if mobile() {
            match self.mstack {
                MScreen::Chat(c) => Some(c),
                _ => None,
            }
        } else {
            match self.nav {
                Nav::Dm(c) => Some(c),
                Nav::Server(s) => self.server_text_channel(s),
                Nav::Friends => None,
            }
        }
    }

    fn chat_meta(&self, ch: i64) -> ChatMeta {
        if let Some(dm) = self.home.as_ref().and_then(|h| h.dms.iter().find(|d| d.channel_id == ch)) {
            return ChatMeta { title: dm.user.username.clone(), dm_user: Some(dm.user.clone()), server: None };
        }
        for d in self.servers.values() {
            if let Some(c) = d.channels.iter().find(|c| c.id == ch) {
                return ChatMeta { title: c.name.clone(), dm_user: None, server: Some(d.id) };
            }
        }
        ChatMeta { title: String::new(), dm_user: None, server: None }
    }

    fn voice_title(&self, ch: i64) -> String {
        let m = self.chat_meta(ch);
        if let Some(u) = m.dm_user {
            return format!("Звонок с {}", u.username);
        }
        let srv = m.server.and_then(|s| self.servers.get(&s)).map(|d| d.name.clone()).unwrap_or_default();
        if srv.is_empty() {
            m.title
        } else {
            format!("{} / {srv}", m.title)
        }
    }

    fn server_unread(&self, s: i64) -> u32 {
        self.servers
            .get(&s)
            .map(|d| d.channels.iter().map(|c| self.unread.get(&c.id).copied().unwrap_or(0)).sum())
            .unwrap_or(0)
    }

    fn dm_unread(&self) -> u32 {
        self.home
            .as_ref()
            .map(|h| h.dms.iter().map(|d| self.unread.get(&d.channel_id).copied().unwrap_or(0)).sum())
            .unwrap_or(0)
    }

    fn incoming_count(&self) -> u32 {
        self.home.as_ref().map(|h| h.incoming.len() as u32).unwrap_or(0)
    }

    // ---------- events ----------
    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.ev.try_recv() {
            match ev {
                Ev::LoggedIn { url, token, user } => {
                    self.busy = false;
                    self.cfg.url = url.clone();
                    self.cfg.token = token.clone();
                    self.cfg.username = user.username.clone();
                    save_config(&self.cfg);
                    self.l_pass.clear();
                    self.me = Some(user);
                    self.screen = Screen::Main;
                    self.nav_changed = Instant::now();
                    let _ = self.net.send(Cmd::Start { url, token });
                }
                Ev::AuthExpired => self.logout(),
                Ev::Error(e) => {
                    self.busy = false;
                    self.toast(e, false);
                }
                Ev::Info(s) => self.toast(s, true),
                Ev::State(h) => self.apply_state(h),
                Ev::ServerDetail(d) => {
                    for m in &d.members {
                        self.names.insert(m.id, m.username.clone());
                    }
                    self.servers.insert(d.id, d);
                }
                Ev::ServerGone(id) => self.drop_server(id),
                Ev::Search(v) => self.fresults = v,
                Ev::DmOpened { channel_id, call } => {
                    self.open_dm_channel(channel_id);
                    if call {
                        self.join_voice(channel_id);
                    }
                }
                Ev::ServerCreated(id) => {
                    self.open_server(id);
                    self.toast("Сервер создан — пригласи друзей в ⚙", true);
                }
                Ev::Messages { channel_id, msgs, older } => {
                    self.loading.remove(&channel_id);
                    self.has_more.insert(channel_id, msgs.len() >= 50);
                    let list = self.messages.entry(channel_id).or_default();
                    if older {
                        let mut m = msgs;
                        m.extend(list.drain(..));
                        *list = m;
                    } else {
                        *list = msgs;
                    }
                }
                Ev::Server(s) => self.server_event(s),
                Ev::Gifs(g) => {
                    self.images.clear_gif_picker();
                    self.gifs = g;
                }
                Ev::Image { key, data } => self.images.put(ctx, key, data),
                Ev::Ws(ok) => self.ws_ok = ok,
            }
        }
    }

    fn apply_state(&mut self, h: HomeState) {
        for u in h.friends.iter().chain(&h.incoming).chain(&h.outgoing).chain(h.dms.iter().map(|d| &d.user)) {
            self.names.insert(u.id, u.username.clone());
        }
        self.names.insert(h.user.id, h.user.username.clone());
        self.me = Some(h.user.clone());
        let ids: HashSet<i64> = h.servers.iter().map(|s| s.id).collect();
        for s in &h.servers {
            if !self.servers.contains_key(&s.id) {
                let _ = self.net.send(Cmd::LoadServer(s.id));
            }
        }
        let gone: Vec<i64> = self.servers.keys().filter(|k| !ids.contains(k)).copied().collect();
        self.home = Some(h);
        for g in gone {
            self.drop_server(g);
        }
    }

    fn drop_server(&mut self, id: i64) {
        if let Some(d) = self.servers.remove(&id) {
            if self.my_voice.is_some_and(|v| d.channels.iter().any(|c| c.id == v)) {
                self.leave_voice();
            }
        }
        if let Some(h) = self.home.as_mut() {
            h.servers.retain(|s| s.id != id);
        }
        if self.nav == Nav::Server(id) {
            self.nav = Nav::Friends;
            self.touch_nav();
        }
        let in_it = match self.mstack {
            MScreen::Channels(s) => s == id,
            MScreen::Chat(c) => self.chat_meta(c).server.is_none() && !self.home.as_ref().is_some_and(|h| h.dms.iter().any(|d| d.channel_id == c)),
            MScreen::Root => false,
        };
        if in_it {
            self.mstack = MScreen::Root;
        }
    }

    fn server_event(&mut self, s: ServerEv) {
        match s {
            ServerEv::Ready { user, online, voice } => {
                self.online = online.iter().map(|u| u.id).collect();
                for u in &online {
                    self.names.insert(u.id, u.username.clone());
                }
                self.names.insert(user.id, user.username.clone());
                self.me = Some(user);
                self.voice = voice_map(voice);
                if let Some(v) = self.my_voice {
                    let _ = self.net.send(Cmd::VoiceJoin(v)); // rejoin after reconnect
                }
                let _ = self.net.send(Cmd::LoadState);
                if let Some(c) = self.current_chat() {
                    self.messages.remove(&c);
                }
            }
            ServerEv::Presence { user, online } => {
                self.names.insert(user.id, user.username.clone());
                if online {
                    self.online.insert(user.id);
                } else {
                    self.online.remove(&user.id);
                }
            }
            ServerEv::Message { message } => {
                self.names.insert(message.user_id, message.username.clone());
                let ch = message.channel_id;
                let mine = message.user_id == self.my_id();
                if self.current_chat() != Some(ch) && !mine {
                    *self.unread.entry(ch).or_default() += 1;
                }
                if let Some(h) = self.home.as_mut() {
                    if let Some(d) = h.dms.iter_mut().find(|d| d.channel_id == ch) {
                        d.last = Some(message.id);
                    }
                    h.dms.sort_by(|a, b| b.last.cmp(&a.last));
                }
                if let Some(list) = self.messages.get_mut(&ch) {
                    self.arrived.insert(message.id, Instant::now());
                    list.push(message);
                    if list.len() > 300 {
                        list.drain(..list.len() - 300);
                        self.has_more.insert(ch, true);
                    }
                }
                if self.arrived.len() > 50 {
                    self.arrived.retain(|_, t| t.elapsed() < Duration::from_secs(2));
                }
            }
            ServerEv::VoiceState { voice } => {
                self.voice = voice_map(voice);
                self.speaking.retain(|u| self.voice.values().any(|v| v.contains(u)));
                // forget dismissed calls that ended
                let v = &self.voice;
                self.ring_dismissed.retain(|c| v.get(c).is_some_and(|l| !l.is_empty()));
            }
            ServerEv::Speaking { user_id, on } => {
                if on {
                    self.speaking.insert(user_id);
                } else {
                    self.speaking.remove(&user_id);
                }
            }
            ServerEv::Refresh => {
                let _ = self.net.send(Cmd::LoadState);
            }
            ServerEv::ServerChanged { server_id } => {
                let _ = self.net.send(Cmd::LoadServer(server_id));
            }
            ServerEv::Pong => {}
        }
    }

    fn logout(&mut self) {
        self.leave_voice();
        if self.mic_test {
            self.set_mic_test(false);
        }
        let _ = self.net.send(Cmd::Logout);
        self.cfg.token.clear();
        save_config(&self.cfg);
        self.screen = Screen::Login;
        self.home = None;
        self.servers.clear();
        self.messages.clear();
        self.unread.clear();
        self.nav = Nav::Friends;
        self.mstack = MScreen::Root;
        self.me = None;
    }

    // ---------- voice ----------
    fn join_voice(&mut self, id: i64) {
        if self.my_voice == Some(id) {
            return;
        }
        if !crate::ime::request_mic_permission() {
            self.toast("Разреши доступ к микрофону и зайди ещё раз", false);
        }
        let was_running = self.my_voice.is_some() || self.mic_test;
        self.my_voice = Some(id);
        self.ring_dismissed.insert(id);
        self.audio.shared.transmit.store(true, Ordering::Relaxed);
        let _ = self.net.send(Cmd::VoiceJoin(id));
        if !was_running {
            self.audio.start(self.cfg.input.clone(), self.cfg.output.clone());
        }
    }

    fn leave_voice(&mut self) {
        if self.my_voice.take().is_some() {
            self.audio.shared.transmit.store(false, Ordering::Relaxed);
            let _ = self.net.send(Cmd::VoiceLeave);
            if !self.mic_test {
                self.audio.stop();
            }
        }
    }

    fn set_mic_test(&mut self, on: bool) {
        if on && !crate::ime::request_mic_permission() {
            self.toast("Разреши доступ к микрофону и попробуй ещё раз", false);
            return;
        }
        self.mic_test = on;
        self.audio.shared.loopback.store(on, Ordering::Relaxed);
        if self.my_voice.is_none() {
            if on {
                self.audio.start(self.cfg.input.clone(), self.cfg.output.clone());
            } else {
                self.audio.stop();
            }
        }
    }

    fn send_text(&mut self, ch: i64) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        let _ = self.net.send(Cmd::Send { channel_id: ch, content: text, kind: "text" });
        self.input.clear();
    }

    #[cfg(target_os = "android")]
    fn pick_file(&self, _ch: i64) {}
    #[cfg(target_os = "android")]
    fn paste_image(&self, _ch: i64) {}

    #[cfg(not(target_os = "android"))]
    fn pick_file(&self, c: i64) {
        let net = self.net.clone();
        std::thread::spawn(move || {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Картинки", &["png", "jpg", "jpeg", "webp", "bmp", "gif"])
                .pick_file()
            {
                let _ = net.send(Cmd::UploadFile { channel_id: c, path });
            }
        });
    }

    #[cfg(not(target_os = "android"))]
    fn paste_image(&self, c: i64) {
        let net = self.net.clone();
        std::thread::spawn(move || {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                if let Ok(img) = cb.get_image() {
                    let _ = net.send(Cmd::UploadRgba { channel_id: c, w: img.width, h: img.height, rgba: img.bytes.into_owned() });
                }
            }
        });
    }

    /// 0..1 fade/slide for content after navigating.
    fn anim_in(&self, ctx: &egui::Context) -> f32 {
        let t = self.nav_changed.elapsed().as_secs_f32() / 0.22;
        if t < 1.0 {
            ctx.request_repaint();
        }
        ease(t)
    }

    // ================= LOGIN =================
    fn login_ui(&mut self, ctx: &egui::Context) {
        let a = ease(self.started.elapsed().as_secs_f32() / 0.4);
        if a < 1.0 {
            ctx.request_repaint();
        }
        egui::CentralPanel::default().frame(egui::Frame::default().fill(th().dark)).show(ctx, |ui| {
            ui.multiply_opacity(a);
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    let top = if mobile() { 40.0 } else { (ui.available_height() / 2.0 - 220.0).max(30.0) };
                    ui.add_space(top + (1.0 - a) * 30.0);
                    let w = (ui.available_width() - 32.0).clamp(260.0, 380.0);
                    egui::Frame::default().fill(th().main).inner_margin(24.0).corner_radius(12.0).show(ui, |ui| {
                        ui.set_width(w);
                        ui.vertical_centered(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
                            ui.painter().rect_filled(r, 18.0, th().accent);
                            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "K", egui::FontId::proportional(36.0), Color32::WHITE);
                            ui.add_space(8.0);
                            ui.label(RichText::new("KENTCORD").size(24.0).strong().color(th().text));
                            ui.label(RichText::new(if self.l_register { "Создай аккаунт" } else { "С возвращением!" }).color(th().muted));
                        });
                        ui.add_space(14.0);
                        let st = fstyle();
                        let mut enter = false;
                        let ime = &mut self.ime;
                        let mut field = |ui: &mut egui::Ui, id: &str, label: &str, val: &mut String, pass: bool| {
                            ui.label(RichText::new(label).small().strong().color(th().muted));
                            enter |= ime.field(ui, id, val, "", pass, w, &st);
                            ui.add_space(8.0);
                        };
                        field(ui, "l_url", "АДРЕС СЕРВЕРА", &mut self.cfg.url, false);
                        field(ui, "l_user", "НИК", &mut self.cfg.username, false);
                        field(ui, "l_pass", "ПАРОЛЬ", &mut self.l_pass, true);
                        if self.l_register {
                            field(ui, "l_inv", "ИНВАЙТ-КОД", &mut self.l_invite, false);
                        }
                        ui.add_space(6.0);
                        let label = if self.busy {
                            "Подключение…"
                        } else if self.l_register {
                            "Создать аккаунт"
                        } else {
                            "Войти"
                        };
                        let enter = enter || (!mobile() && ui.input(|i| i.key_pressed(Key::Enter)));
                        let clicked = abutton(ui, label, th().accent, Vec2::new(w, 44.0)).clicked();
                        if (clicked || enter) && !self.busy && !self.cfg.username.trim().is_empty() {
                            self.busy = true;
                            self.ime.hide();
                            let _ = self.net.send(Cmd::Auth {
                                url: self.cfg.url.clone(),
                                username: self.cfg.username.trim().to_string(),
                                password: self.l_pass.clone(),
                                invite: self.l_invite.clone(),
                                register: self.l_register,
                            });
                        }
                        ui.add_space(10.0);
                        ui.vertical_centered(|ui| {
                            let sw = if self.l_register { "Уже есть аккаунт? Войти" } else { "Нет аккаунта? Регистрация" };
                            if ui.link(RichText::new(sw).color(Color32::from_rgb(0, 168, 252))).clicked() {
                                self.l_register = !self.l_register;
                            }
                            if self.busy {
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(RichText::new("Если сервер спал — просыпается до минуты").small().color(th().muted));
                                });
                            }
                        });
                    });
                });
            });
        });
    }

    // ================= DESKTOP =================
    fn desktop_ui(&mut self, ctx: &egui::Context) {
        self.rail(ctx);
        self.sidebar(ctx);
        if let Nav::Server(s) = self.nav {
            if self.show_members {
                self.members_panel(ctx, s);
            }
        }
        match self.nav {
            Nav::Friends => {
                let a = self.anim_in(ctx);
                egui::TopBottomPanel::top("friends_header")
                    .frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin::symmetric(16, 10)))
                    .show(ctx, |ui| self.friends_tabs(ui));
                egui::CentralPanel::default().frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin::symmetric(16, 8))).show(ctx, |ui| {
                    ui.multiply_opacity(a);
                    ui.add_space((1.0 - a) * 12.0);
                    self.friends_body(ui);
                });
            }
            _ => match self.current_chat() {
                Some(ch) => self.chat_ui(ctx, ch),
                None => {
                    egui::CentralPanel::default().frame(egui::Frame::default().fill(th().main)).show(ctx, |ui| {
                        ui.centered_and_justified(|ui| ui.spinner());
                    });
                }
            },
        }
    }

    fn rail(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("rail")
            .exact_width(72.0)
            .resizable(false)
            .frame(egui::Frame::default().fill(th().dark).inner_margin(egui::Margin::symmetric(0, 10)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        let home_sel = matches!(self.nav, Nav::Friends | Nav::Dm(_));
                        let n = self.dm_unread() + self.incoming_count();
                        if self.rail_icon(ui, "home", "K", "Главная", home_sel, n, true) {
                            if !home_sel {
                                self.nav = Nav::Friends;
                                self.touch_nav();
                            }
                        }
                        let (r, _) = ui.allocate_exact_size(Vec2::new(32.0, 10.0), Sense::hover());
                        ui.painter().line_segment([r.left_center(), r.right_center()], egui::Stroke::new(2.0_f32, th().hover));
                        let servers: Vec<ServerInfo> = self.home.as_ref().map(|h| h.servers.clone()).unwrap_or_default();
                        for s in servers {
                            let sel = self.nav == Nav::Server(s.id);
                            let n = self.server_unread(s.id);
                            let label: String = s.name.chars().take(2).collect();
                            if self.rail_icon(ui, &format!("srv{}", s.id), &label, &s.name, sel, n, false) {
                                self.open_server(s.id);
                            }
                        }
                        if self.rail_icon(ui, "add", "+", "Создать сервер", false, 0, false) {
                            self.modal = Modal::CreateServer(String::new());
                        }
                    });
                });
            });
    }

    /// Discord-style server icon: circle morphs into rounded square on hover/select, with a pill indicator.
    fn rail_icon(&mut self, ui: &mut egui::Ui, id: &str, label: &str, tip: &str, selected: bool, unread: u32, home: bool) -> bool {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(72.0, 56.0), Sense::click());
        let ctx = ui.ctx().clone();
        let h = ctx.animate_bool_with_time(egui::Id::new(id).with("hov"), resp.hovered(), 0.15);
        let s = ctx.animate_bool_with_time(egui::Id::new(id).with("sel"), selected, 0.2);
        let c = rect.center();
        let icon = Rect::from_center_size(c, Vec2::splat(48.0));
        let radius = 24.0 - 9.0 * h.max(s);
        let base = if id == "add" { th().side } else if home { th().side } else { name_color(tip) };
        let fill = if id == "add" {
            mix(base, GREEN, h)
        } else if home {
            mix(base, th().accent, h.max(s))
        } else {
            base
        };
        let p = ui.painter();
        p.rect_filled(icon, radius, fill);
        let tc = if id == "add" { mix(GREEN, Color32::WHITE, h) } else { Color32::WHITE };
        p.text(c, egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(if label.chars().count() > 1 { 17.0 } else { 22.0 }), tc);
        // pill
        let pill_h = (if unread > 0 { 8.0 } else { 0.0f32 }).max(20.0 * h).max(40.0 * s);
        if pill_h > 0.5 {
            let pr = Rect::from_min_size(Pos2::new(rect.left() - 4.0, c.y - pill_h / 2.0), Vec2::new(8.0, pill_h));
            p.rect_filled(pr, 4.0, th().text);
        }
        if unread > 0 {
            badge(p, icon.right_bottom() - Vec2::new(4.0, 4.0), unread);
        }
        resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .exact_width(240.0)
            .resizable(false)
            .frame(egui::Frame::default().fill(th().side))
            .show(ctx, |ui| {
                egui::TopBottomPanel::bottom("me_panel")
                    .frame(egui::Frame::default().fill(th().dark).inner_margin(8.0))
                    .show_inside(ui, |ui| self.me_panel(ui));
                match self.nav {
                    Nav::Server(s) => self.server_sidebar(ui, s),
                    _ => self.home_sidebar(ui),
                }
            });
    }

    fn home_sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Frame::default().inner_margin(egui::Margin::symmetric(14, 14)).show(ui, |ui| {
            ui.label(RichText::new("Личные сообщения").strong().size(16.0).color(th().text));
        });
        ui.separator();
        ui.add_space(6.0);
        let sel = self.nav == Nav::Friends;
        let (resp, rect) = row(ui, 42.0, sel);
        let p = ui.painter();
        p.text(rect.left_center() + Vec2::new(18.0, 0.0), egui::Align2::LEFT_CENTER, "👥", egui::FontId::proportional(18.0), th().text);
        p.text(rect.left_center() + Vec2::new(48.0, 0.0), egui::Align2::LEFT_CENTER, "Друзья", egui::FontId::proportional(15.0), th().text);
        let n = self.incoming_count();
        if n > 0 {
            badge(p, rect.right_center() - Vec2::new(22.0, 0.0), n);
        }
        if resp.clicked() {
            self.open_friends();
        }
        section(ui, "ЛИЧНЫЕ СООБЩЕНИЯ");
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.dm_list(ui, 44.0));
    }

    fn dm_list(&mut self, ui: &mut egui::Ui, h: f32) {
        let dms: Vec<DmInfo> = self.home.as_ref().map(|h| h.dms.clone()).unwrap_or_default();
        if dms.is_empty() {
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new("Пока пусто. Добавь друзей и напиши им 👋").color(th().muted));
            });
        }
        let t = self.started.elapsed().as_secs_f32();
        for d in dms {
            let sel = self.current_chat() == Some(d.channel_id) && (!mobile() || matches!(self.mstack, MScreen::Chat(_)));
            let (resp, rect) = row(ui, h, sel);
            let r = h * 0.36;
            let ac = rect.left_center() + Vec2::new(14.0 + r, 0.0);
            let p = ui.painter();
            paint_avatar(p, ac, r, &d.user.username, Some(self.online.contains(&d.user.id)), 0.0, if sel { th().selected } else { th().side });
            let unread = self.unread.get(&d.channel_id).copied().unwrap_or(0);
            let col = if unread > 0 || sel { th().text } else { th().muted };
            p.text(ac + Vec2::new(r + 12.0, 0.0), egui::Align2::LEFT_CENTER, &d.user.username, egui::FontId::proportional(if mobile() { 17.0 } else { 15.0 }), col);
            let in_call = self.voice.get(&d.channel_id).is_some_and(|v| !v.is_empty());
            let mut right = rect.right() - 20.0;
            if unread > 0 {
                badge(p, Pos2::new(right - 4.0, rect.center().y), unread);
                right -= 30.0;
            }
            if in_call {
                let pulse = 0.6 + 0.4 * (t * 4.0).sin();
                p.text(Pos2::new(right, rect.center().y), egui::Align2::RIGHT_CENTER, "📞", egui::FontId::proportional(16.0), GREEN.gamma_multiply(pulse));
                ui.ctx().request_repaint_after(Duration::from_millis(60));
            }
            if resp.clicked() {
                self.open_dm_channel(d.channel_id);
            }
        }
    }

    fn server_sidebar(&mut self, ui: &mut egui::Ui, s: i64) {
        let Some(d) = self.servers.get(&s).cloned() else {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        };
        egui::Frame::default().inner_margin(egui::Margin::symmetric(14, 12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&d.name).strong().size(16.0).color(th().text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ibutton(ui, "⚙", th().muted, 16.0).on_hover_text("настройки сервера").clicked() {
                        self.modal = Modal::ServerSettings(s);
                    }
                });
            });
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.channel_list(ui, &d, 32.0));
    }

    fn channel_list(&mut self, ui: &mut egui::Ui, d: &ServerDetail, h: f32) {
        let t = self.started.elapsed().as_secs_f32();
        let mut any_speaking = false;
        for kind in ["text", "voice"] {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(if kind == "text" { "ТЕКСТОВЫЕ КАНАЛЫ" } else { "ГОЛОСОВЫЕ КАНАЛЫ" }).small().strong().color(th().muted));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(8.0);
                    if ibutton(ui, "+", th().muted, 18.0).on_hover_text("создать канал").clicked() {
                        self.modal = Modal::CreateChannel { server: d.id, name: String::new(), voice: kind == "voice" };
                    }
                });
            });
            for c in d.channels.iter().filter(|c| c.kind == kind) {
                let sel = if kind == "text" {
                    if mobile() {
                        false
                    } else {
                        self.current_chat() == Some(c.id)
                    }
                } else {
                    self.my_voice == Some(c.id)
                };
                let (resp, rect) = row(ui, h, sel);
                let unread = self.unread.get(&c.id).copied().unwrap_or(0);
                let col = if sel || unread > 0 || resp.hovered() { th().text } else { th().muted };
                let icon = if kind == "text" { "#" } else { "🔊" };
                let fs = if mobile() { 17.0 } else { 15.0 };
                ui.painter().text(
                    rect.left_center() + Vec2::new(18.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    format!("{icon}  {}", c.name),
                    egui::FontId::proportional(fs),
                    col,
                );
                if unread > 0 {
                    badge(ui.painter(), rect.right_center() - Vec2::new(22.0, 0.0), unread);
                }
                if resp.clicked() {
                    if kind == "text" {
                        self.open_server_channel(d.id, c.id);
                    } else {
                        self.join_voice(c.id);
                    }
                }
                if kind == "voice" {
                    if let Some(users) = self.voice.get(&c.id).cloned() {
                        for u in users {
                            let name = self.name_of(u);
                            let talking = self.speaking.contains(&u);
                            any_speaking |= talking;
                            let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), if mobile() { 34.0 } else { 26.0 }), Sense::hover());
                            let ac = r.left_center() + Vec2::new(42.0, 0.0);
                            let sp = if talking { 0.65 + 0.35 * (t * 7.0).sin() } else { 0.0 };
                            paint_avatar(ui.painter(), ac, 10.0, &name, None, sp, th().side);
                            ui.painter().text(
                                ac + Vec2::new(18.0, 0.0),
                                egui::Align2::LEFT_CENTER,
                                &name,
                                egui::FontId::proportional(if mobile() { 15.0 } else { 14.0 }),
                                if talking { th().text } else { th().muted },
                            );
                        }
                    }
                }
            }
        }
        if any_speaking {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
    }

    fn members_panel(&mut self, ctx: &egui::Context, s: i64) {
        let Some(d) = self.servers.get(&s).cloned() else { return };
        egui::SidePanel::right("members")
            .exact_width(220.0)
            .resizable(false)
            .frame(egui::Frame::default().fill(th().side).inner_margin(egui::Margin::symmetric(8, 12)))
            .show(ctx, |ui| {
                let on: Vec<&UserInfo> = d.members.iter().filter(|m| self.online.contains(&m.id)).collect();
                let off: Vec<&UserInfo> = d.members.iter().filter(|m| !self.online.contains(&m.id)).collect();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (title, list, online) in [("В СЕТИ", on, true), ("НЕ В СЕТИ", off, false)] {
                        if list.is_empty() {
                            continue;
                        }
                        section(ui, &format!("{title} — {}", list.len()));
                        for m in list {
                            let (resp, rect) = row(ui, 42.0, false);
                            let ac = rect.left_center() + Vec2::new(28.0, 0.0);
                            paint_avatar(ui.painter(), ac, 15.0, &m.username, Some(online), 0.0, th().side);
                            let label = if m.id == d.owner_id { format!("{}  · владелец", m.username) } else { m.username.clone() };
                            let col = if online { name_color(&m.username) } else { th().muted };
                            ui.painter().text(ac + Vec2::new(24.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(15.0), col);
                            if resp.clicked() && m.id != self.my_id() {
                                let _ = self.net.send(Cmd::OpenDm { user_id: m.id, call: false });
                            }
                        }
                    }
                });
            });
    }

    fn me_panel(&mut self, ui: &mut egui::Ui) {
        if let Some(v) = self.my_voice {
            let title = self.voice_title(v);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("● Голос подключён").color(GREEN).strong().small());
                    ui.label(RichText::new(title).small().color(th().muted));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if abutton(ui, "Выйти", RED, Vec2::new(58.0, 28.0)).clicked() {
                        self.leave_voice();
                    }
                });
            });
            ui.separator();
        }
        ui.horizontal(|ui| {
            let me = self.me.as_ref().map(|m| m.username.clone()).unwrap_or_else(|| self.cfg.username.clone());
            let (r, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
            paint_avatar(ui.painter(), r.center(), 15.0, &me, Some(self.ws_ok), 0.0, th().dark);
            ui.label(RichText::new(&me).strong().color(th().text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.voice_buttons(ui));
        });
    }

    fn voice_buttons(&mut self, ui: &mut egui::Ui) {
        let sh = self.audio.shared.clone();
        if ibutton(ui, "⚙", th().text, 16.0).on_hover_text("настройки").clicked() {
            if mobile() {
                self.tab = Tab::Me;
                self.mstack = MScreen::Root;
            } else {
                self.settings_open = true;
                self.devices = audio::list_devices();
            }
        }
        let deaf = sh.deafened.load(Ordering::Relaxed);
        if ibutton(ui, "🎧", if deaf { RED } else { th().text }, 16.0).on_hover_text("заглушить звук").clicked() {
            sh.deafened.store(!deaf, Ordering::Relaxed);
        }
        let muted = sh.muted.load(Ordering::Relaxed);
        if ibutton(ui, "🎤", if muted { RED } else { th().text }, 16.0).on_hover_text("выключить микрофон").clicked() {
            sh.muted.store(!muted, Ordering::Relaxed);
        }
    }

    // ================= FRIENDS =================
    fn friends_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if !mobile() {
                ui.label(RichText::new("👥  Друзья").strong().size(16.0).color(th().text));
                ui.add_space(10.0);
            }
            let n = self.incoming_count();
            let tabs = [
                (FTab::Online, "В сети".to_string()),
                (FTab::All, "Все".to_string()),
                (FTab::Requests, if n > 0 { format!("Заявки ({n})") } else { "Заявки".into() }),
            ];
            for (t, label) in tabs {
                let sel = self.ftab == t;
                let col = if sel { th().text } else { th().muted };
                let r = ibutton(ui, &label, col, 15.0);
                if sel {
                    ui.painter().line_segment(
                        [r.rect.left_bottom() + Vec2::new(6.0, 0.0), r.rect.right_bottom() - Vec2::new(6.0, 0.0)],
                        egui::Stroke::new(2.0_f32, th().accent),
                    );
                }
                if r.clicked() {
                    self.ftab = t;
                    self.touch_nav();
                }
            }
            let add_sel = self.ftab == FTab::Add;
            let fill = if add_sel { th().accent.gamma_multiply(0.6) } else { GREEN };
            if abutton(ui, "Добавить друга", fill, Vec2::new(130.0, 30.0)).clicked() {
                self.ftab = FTab::Add;
                self.touch_nav();
            }
        });
    }

    fn friends_body(&mut self, ui: &mut egui::Ui) {
        let Some(h) = self.home.clone() else {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.ftab {
            FTab::Online | FTab::All => {
                let list: Vec<&UserInfo> = h
                    .friends
                    .iter()
                    .filter(|f| self.ftab == FTab::All || self.online.contains(&f.id))
                    .collect();
                section(ui, &format!("{} — {}", if self.ftab == FTab::All { "ВСЕ ДРУЗЬЯ" } else { "В СЕТИ" }, list.len()));
                if list.is_empty() {
                    self.empty(ui, if h.friends.is_empty() { "Друзей пока нет. Нажми «Добавить друга» и найди кента по нику." } else { "Никого нет в сети." });
                }
                for f in list {
                    self.friend_row(ui, f);
                }
            }
            FTab::Requests => {
                section(ui, &format!("ВХОДЯЩИЕ — {}", h.incoming.len()));
                if h.incoming.is_empty() {
                    self.empty(ui, "Входящих заявок нет.");
                }
                for u in &h.incoming {
                    let (_, rect) = row(ui, 56.0, false);
                    self.user_line(ui, rect, u, "Хочет добавить тебя в друзья");
                    let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(14.0, 10.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    if abutton(&mut ui2, "Отклонить", th().hover, Vec2::new(90.0, 32.0)).clicked() {
                        let _ = self.net.send(Cmd::FriendRemove(u.id));
                    }
                    if abutton(&mut ui2, "Принять", GREEN, Vec2::new(84.0, 32.0)).clicked() {
                        let _ = self.net.send(Cmd::FriendAccept(u.id));
                    }
                }
                section(ui, &format!("ИСХОДЯЩИЕ — {}", h.outgoing.len()));
                for u in &h.outgoing {
                    let (_, rect) = row(ui, 56.0, false);
                    self.user_line(ui, rect, u, "Заявка отправлена");
                    let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(14.0, 10.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    if abutton(&mut ui2, "Отменить", th().hover, Vec2::new(90.0, 32.0)).clicked() {
                        let _ = self.net.send(Cmd::FriendRemove(u.id));
                    }
                }
            }
            FTab::Add => {
                ui.add_space(6.0);
                ui.label(RichText::new("ДОБАВИТЬ В ДРУЗЬЯ").strong().color(th().text));
                ui.label(RichText::new("Введи ник — увидишь совпадения ниже.").color(th().muted));
                ui.add_space(6.0);
                let w = ui.available_width();
                let send_w = 150.0f32.min(w * 0.4);
                ui.horizontal(|ui| {
                    let enter = self.ime.field(ui, "fsearch", &mut self.fsearch, "Ник друга", false, w - send_w - 10.0, &fstyle());
                    let clicked = abutton(ui, "Отправить заявку", th().accent, Vec2::new(send_w, 40.0)).clicked();
                    if (clicked || enter) && !self.fsearch.trim().is_empty() {
                        let _ = self.net.send(Cmd::FriendRequest { username: Some(self.fsearch.trim().to_string()), user_id: None });
                    }
                });
                // live search (debounced)
                if self.fsearch != self.fsearch_sent {
                    if self.fsearch_at.elapsed() > Duration::from_millis(300) {
                        self.fsearch_sent = self.fsearch.clone();
                        self.fsearch_at = Instant::now();
                        if self.fsearch.trim().is_empty() {
                            self.fresults.clear();
                        } else {
                            let _ = self.net.send(Cmd::SearchUsers(self.fsearch.trim().to_string()));
                        }
                    } else {
                        ui.ctx().request_repaint_after(Duration::from_millis(100));
                    }
                } else {
                    self.fsearch_at = Instant::now();
                }
                ui.add_space(10.0);
                let results = self.fresults.clone();
                for u in &results {
                    let (_, rect) = row(ui, 56.0, false);
                    let is_friend = h.friends.iter().any(|f| f.id == u.id);
                    let sent = h.outgoing.iter().any(|f| f.id == u.id);
                    let inc = h.incoming.iter().any(|f| f.id == u.id);
                    let status = if is_friend {
                        "Уже в друзьях"
                    } else if sent {
                        "Заявка отправлена"
                    } else if inc {
                        "Хочет дружить с тобой"
                    } else {
                        ""
                    };
                    self.user_line(ui, rect, u, status);
                    let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(14.0, 10.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    if inc {
                        if abutton(&mut ui2, "Принять", GREEN, Vec2::new(84.0, 32.0)).clicked() {
                            let _ = self.net.send(Cmd::FriendAccept(u.id));
                        }
                    } else if !is_friend && !sent && abutton(&mut ui2, "Добавить", th().accent, Vec2::new(90.0, 32.0)).clicked() {
                        let _ = self.net.send(Cmd::FriendRequest { username: None, user_id: Some(u.id) });
                    }
                }
                if !self.fsearch.trim().is_empty() && results.is_empty() && self.fsearch == self.fsearch_sent {
                    self.empty(ui, "Никого не нашли с таким ником.");
                }
            }
        });
    }

    fn empty(&self, ui: &mut egui::Ui, text: &str) {
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("🍃").size(40.0).color(th().muted));
            ui.label(RichText::new(text).color(th().muted));
        });
    }

    fn user_line(&self, ui: &egui::Ui, rect: Rect, u: &UserInfo, sub: &str) {
        let p = ui.painter();
        let ac = rect.left_center() + Vec2::new(32.0, 0.0);
        paint_avatar(p, ac, 18.0, &u.username, Some(self.online.contains(&u.id)), 0.0, th().main);
        let x = ac.x + 30.0;
        if sub.is_empty() {
            p.text(Pos2::new(x, rect.center().y), egui::Align2::LEFT_CENTER, &u.username, egui::FontId::proportional(16.0), th().text);
        } else {
            p.text(Pos2::new(x, rect.center().y - 9.0), egui::Align2::LEFT_CENTER, &u.username, egui::FontId::proportional(16.0), th().text);
            p.text(Pos2::new(x, rect.center().y + 10.0), egui::Align2::LEFT_CENTER, sub, egui::FontId::proportional(12.5), th().muted);
        }
    }

    fn friend_row(&mut self, ui: &mut egui::Ui, f: &UserInfo) {
        let (resp, rect) = row(ui, 56.0, false);
        let on = self.online.contains(&f.id);
        self.user_line(ui, rect, f, if on { "В сети" } else { "Не в сети" });
        let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(14.0, 8.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
        if ibutton(&mut ui2, "✖", th().muted, 16.0).on_hover_text("удалить из друзей").clicked() {
            self.modal = Modal::Confirm { text: format!("Удалить {} из друзей?", f.username), action: Confirm::RemoveFriend(f.id) };
        }
        if ibutton(&mut ui2, "📞", th().text, 17.0).on_hover_text("позвонить").clicked() {
            let _ = self.net.send(Cmd::OpenDm { user_id: f.id, call: true });
        }
        if ibutton(&mut ui2, "💬", th().text, 17.0).on_hover_text("написать").clicked() || (resp.clicked() && !mobile()) {
            let _ = self.net.send(Cmd::OpenDm { user_id: f.id, call: false });
        }
    }

    // ================= CHAT =================
    fn chat_ui(&mut self, ctx: &egui::Context, ch: i64) {
        let now_ms = self.started.elapsed().as_millis() as u64;
        let a = self.anim_in(ctx);
        let mut animating = false;
        if !self.messages.contains_key(&ch) && !self.loading.contains(&ch) && self.ws_ok {
            self.loading.insert(ch);
            let _ = self.net.send(Cmd::LoadMessages { channel_id: ch, before: None });
        }
        self.unread.remove(&ch);
        let meta = self.chat_meta(ch);
        let title = if meta.dm_user.is_some() { meta.title.clone() } else { format!("# {}", meta.title) };
        let hint = if meta.dm_user.is_some() { format!("Написать @{}", meta.title) } else { format!("Написать в #{}", meta.title) };

        // header
        egui::TopBottomPanel::top("chat_header")
            .exact_height(if mobile() { 56.0 } else { 48.0 })
            .frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin::symmetric(if mobile() { 6 } else { 16 }, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if mobile() && ibutton(ui, "⬅", th().text, 22.0).clicked() {
                        self.mobile_back();
                    }
                    if let Some(u) = &meta.dm_user {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                        paint_avatar(ui.painter(), r.center(), 13.0, &u.username, Some(self.online.contains(&u.id)), 0.0, th().main);
                    }
                    ui.label(RichText::new(&title).strong().size(if mobile() { 18.0 } else { 16.0 }).color(th().text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if meta.server.is_some() && !mobile() {
                            if ibutton(ui, "👥", if self.show_members { th().text } else { th().muted }, 17.0).on_hover_text("участники").clicked() {
                                self.show_members = !self.show_members;
                            }
                        }
                        if meta.dm_user.is_some() {
                            if self.my_voice == Some(ch) {
                                if abutton(ui, "Завершить", RED, Vec2::new(96.0, 32.0)).clicked() {
                                    self.leave_voice();
                                }
                            } else if ibutton(ui, "📞", GREEN, 20.0).on_hover_text("позвонить").clicked() {
                                self.join_voice(ch);
                            }
                        }
                    });
                });
            });

        // mobile voice bar
        if mobile() {
            self.mobile_voice_bar(ctx);
        }

        // input
        egui::TopBottomPanel::bottom("chat_input_panel")
            .frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin { left: 10, right: 10, top: 6, bottom: 10 }))
            .show(ctx, |ui| {
                if mobile() {
                    ui.horizontal(|ui| {
                        let w = ui.available_width() - 100.0;
                        let enter = self.ime.field(ui, "chat", &mut self.input, &hint, false, w, &fstyle());
                        if ibutton(ui, "GIF", th().text, 15.0).clicked() {
                            self.toggle_gif();
                        }
                        if send_button(ui).clicked() || enter {
                            self.send_text(ch);
                            self.ime.clear("chat");
                        }
                    });
                    return;
                }
                egui::Frame::default().fill(th().input).corner_radius(10.0).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ibutton(ui, "➕", th().muted, 16.0).on_hover_text("отправить скрин (или Ctrl+V)").clicked() {
                            self.pick_file(ch);
                        }
                        let focused = ctx.memory(|m| m.has_focus(self.input_id));
                        if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
                            self.send_text(ch);
                        }
                        let w = ui.available_width() - 48.0;
                        ui.add(
                            egui::TextEdit::multiline(&mut self.input)
                                .id(self.input_id)
                                .desired_rows(1)
                                .desired_width(w)
                                .frame(false)
                                .hint_text(&hint),
                        );
                        if ibutton(ui, "GIF", th().muted, 13.0).clicked() {
                            self.toggle_gif();
                        }
                    });
                });
            });

        if !mobile() {
            let (ctrl_v, text_paste) = ctx.input(|i| {
                (
                    i.modifiers.command && i.key_pressed(Key::V),
                    i.events.iter().any(|e| matches!(e, egui::Event::Paste(s) if !s.is_empty())),
                )
            });
            if ctrl_v && !text_paste {
                self.paste_image(ch);
            }
        }

        // messages
        let mut open_full = None;
        let mut load_older = None;
        egui::CentralPanel::default().frame(egui::Frame::default().fill(th().main)).show(ctx, |ui| {
            ui.multiply_opacity(a);
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(8.0 + (1.0 - a) * 16.0);
                    let msgs = self.messages.get(&ch);
                    if self.has_more.get(&ch).copied().unwrap_or(false) {
                        ui.vertical_centered(|ui| {
                            if ui.button("↑ загрузить ещё").clicked() {
                                load_older = msgs.and_then(|m| m.first()).map(|m| m.id);
                            }
                        });
                    }
                    let Some(msgs) = msgs else {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| ui.spinner());
                        return;
                    };
                    if msgs.is_empty() {
                        ui.add_space(30.0);
                        ui.vertical_centered(|ui| {
                            if let Some(u) = &meta.dm_user {
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(80.0), Sense::hover());
                                paint_avatar(ui.painter(), r.center(), 38.0, &u.username, None, 0.0, th().main);
                                ui.label(RichText::new(&u.username).size(22.0).strong().color(th().text));
                                ui.label(RichText::new(format!("Это начало вашей переписки с {}", u.username)).color(th().muted));
                            } else {
                                ui.label(RichText::new(format!("Добро пожаловать в #{}!", meta.title)).size(20.0).strong().color(th().text));
                                ui.label(RichText::new("Это начало канала.").color(th().muted));
                            }
                        });
                    }
                    let mut prev: Option<&Msg> = None;
                    let pad = if mobile() { 10.0 } else { 16.0 };
                    let av = if mobile() { 36.0 } else { 40.0 };
                    for m in msgs {
                        let grouped = prev.is_some_and(|p| p.user_id == m.user_id && m.ts - p.ts < 300);
                        let appear = self.arrived.get(&m.id).map(|t| ease(t.elapsed().as_secs_f32() / 0.25)).unwrap_or(1.0);
                        if appear < 1.0 {
                            animating = true;
                        }
                        ui.scope(|ui| {
                            ui.multiply_opacity(appear);
                            ui.add_space((1.0 - appear) * 10.0);
                            ui.horizontal_top(|ui| {
                                ui.add_space(pad);
                                let (rect, _) = ui.allocate_exact_size(Vec2::new(av, if grouped { 2.0 } else { av }), Sense::hover());
                                if !grouped {
                                    paint_avatar(ui.painter(), rect.center(), av / 2.0 - 1.0, &m.username, None, 0.0, th().main);
                                }
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    ui.set_max_width(ui.available_width() - pad);
                                    if !grouped {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(&m.username).strong().color(name_color(&m.username)));
                                            ui.label(RichText::new(fmt_time(m.ts)).small().color(th().muted));
                                        });
                                    }
                                    let max_w = ui.available_width();
                                    match m.kind.as_str() {
                                        "gif" => {
                                            let key = format!("gif:{}", m.content);
                                            match self.images.get(&key, &m.content, false, FetchMode::Gif, &self.net, now_ms) {
                                                Some((tex, size, anim)) => {
                                                    animating |= anim && ui.is_rect_visible(ui.cursor());
                                                    let s = if size.x > max_w { size * (max_w / size.x) } else { size };
                                                    ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(tex, s)).corner_radius(8.0));
                                                }
                                                None if self.images.failed(&key) => {
                                                    ui.label(RichText::new("[гифка не загрузилась]").color(th().muted));
                                                }
                                                None => {
                                                    ui.add_sized([200.0f32.min(max_w), 120.0], egui::Spinner::new());
                                                }
                                            }
                                        }
                                        "image" => {
                                            if let Some(aid) = m.attachment_id {
                                                let key = format!("img:{aid}");
                                                let url = format!("{}/api/attachments/{aid}", self.cfg.url);
                                                match self.images.get(&key, &url, true, FetchMode::Thumb, &self.net, now_ms) {
                                                    Some((tex, size, _)) => {
                                                        let s = if size.x > max_w { size * (max_w / size.x) } else { size };
                                                        let r = ui
                                                            .add(egui::Image::from_texture(egui::load::SizedTexture::new(tex, s)).corner_radius(8.0).sense(Sense::click()))
                                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                            .on_hover_text("открыть оригинал");
                                                        if r.clicked() {
                                                            open_full = Some(aid);
                                                        }
                                                    }
                                                    None if self.images.failed(&key) => {
                                                        ui.label(RichText::new("[скрин не загрузился]").color(th().muted));
                                                    }
                                                    None => {
                                                        ui.add_sized([260.0f32.min(max_w), 150.0], egui::Spinner::new());
                                                    }
                                                }
                                            }
                                        }
                                        _ => {
                                            ui.add(egui::Label::new(RichText::new(&m.content).color(th().msg)).wrap().selectable(!mobile()));
                                        }
                                    }
                                });
                            });
                        });
                        ui.add_space(if grouped { 2.0 } else { 8.0 });
                        prev = Some(m);
                    }
                    ui.add_space(8.0);
                });
        });
        if let Some(aid) = open_full {
            if !mobile() {
                let _ = self.net.send(Cmd::OpenFull(aid));
            }
        }
        if let Some(before) = load_older {
            if !self.loading.contains(&ch) {
                self.loading.insert(ch);
                let _ = self.net.send(Cmd::LoadMessages { channel_id: ch, before: Some(before) });
            }
        }
        if animating {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn toggle_gif(&mut self) {
        self.gif_open = !self.gif_open;
        if self.gif_open && self.gifs.is_empty() {
            let _ = self.net.send(Cmd::SearchGifs(String::new()));
        }
    }

    fn gif_window(&mut self, ctx: &egui::Context) {
        if !self.gif_open {
            return;
        }
        let Some(ch) = self.current_chat() else {
            self.gif_open = false;
            return;
        };
        let now_ms = self.started.elapsed().as_millis() as u64;
        let mut open = true;
        let mut chosen = None;
        let sw = ctx.screen_rect().width();
        let w = 420.0f32.min(sw - 24.0);
        egui::Window::new("GIF")
            .open(&mut open)
            .fixed_size([w, 440.0f32.min(ctx.screen_rect().height() * 0.6)])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let fw = (ui.available_width() - 70.0).max(120.0);
                    let enter = self.ime.field(ui, "gif", &mut self.gif_query, "Поиск GIPHY", false, fw, &fstyle());
                    if enter || ui.button("Найти").clicked() {
                        let _ = self.net.send(Cmd::SearchGifs(self.gif_query.clone()));
                    }
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for g in self.gifs.clone() {
                            let key = format!("still:{}", g.preview);
                            match self.images.get(&key, &g.preview, false, FetchMode::Still, &self.net, now_ms) {
                                Some((tex, size, _)) => {
                                    if ui.add(egui::ImageButton::new(egui::load::SizedTexture::new(tex, size))).clicked() {
                                        chosen = Some(g.url.clone());
                                    }
                                }
                                None => {
                                    ui.add_sized([100.0, 80.0], egui::Spinner::new());
                                }
                            }
                        }
                    });
                });
                ui.label(RichText::new("Powered by GIPHY").small().color(th().muted));
            });
        if let Some(url) = chosen {
            let _ = self.net.send(Cmd::Send { channel_id: ch, content: url, kind: "gif" });
            open = false;
        }
        if !open {
            self.gif_open = false;
            self.images.clear_gif_picker();
        }
    }

    // ================= mobile() =================
    fn mobile_ui(&mut self, ctx: &egui::Context) {
        match self.mstack {
            MScreen::Chat(ch) => self.chat_ui(ctx, ch),
            MScreen::Channels(s) => self.mobile_channels(ctx, s),
            MScreen::Root => self.mobile_root(ctx),
        }
    }

    fn mobile_top_bar(&mut self, ctx: &egui::Context, title: &str, back: bool, action: Option<&str>) -> bool {
        let mut act = false;
        egui::TopBottomPanel::top("m_top")
            .exact_height(56.0)
            .frame(egui::Frame::default().fill(th().side).inner_margin(egui::Margin::symmetric(8, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if back && ibutton(ui, "⬅", th().text, 22.0).clicked() {
                        self.mobile_back();
                    }
                    if !back {
                        ui.add_space(8.0);
                    }
                    ui.label(RichText::new(title).strong().size(20.0).color(th().text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(a) = action {
                            act = ibutton(ui, a, th().text, 20.0).clicked();
                        }
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.5, if self.ws_ok { GREEN } else { RED });
                    });
                });
            });
        act
    }

    fn mobile_voice_bar(&mut self, ctx: &egui::Context) {
        let Some(v) = self.my_voice else { return };
        let title = self.voice_title(v);
        egui::TopBottomPanel::bottom("m_voice")
            .exact_height(52.0)
            .frame(egui::Frame::default().fill(th().dark).inner_margin(egui::Margin::symmetric(12, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("● В голосе").color(GREEN).strong().small());
                        ui.label(RichText::new(title).small().color(th().muted));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if abutton(ui, "Выйти", RED, Vec2::new(70.0, 34.0)).clicked() {
                            self.leave_voice();
                        }
                        let sh = self.audio.shared.clone();
                        let deaf = sh.deafened.load(Ordering::Relaxed);
                        if ibutton(ui, "🎧", if deaf { RED } else { th().text }, 20.0).clicked() {
                            sh.deafened.store(!deaf, Ordering::Relaxed);
                        }
                        let muted = sh.muted.load(Ordering::Relaxed);
                        if ibutton(ui, "🎤", if muted { RED } else { th().text }, 20.0).clicked() {
                            sh.muted.store(!muted, Ordering::Relaxed);
                        }
                    });
                });
            });
    }

    fn mobile_root(&mut self, ctx: &egui::Context) {
        let (title, action) = match self.tab {
            Tab::Chats => ("Сообщения", None),
            Tab::Servers => ("Серверы", Some("➕")),
            Tab::Friends => ("Друзья", None),
            Tab::Me => ("Профиль", None),
        };
        if self.mobile_top_bar(ctx, title, false, action) && self.tab == Tab::Servers {
            self.modal = Modal::CreateServer(String::new());
        }
        // bottom navigation
        egui::TopBottomPanel::bottom("m_nav")
            .exact_height(64.0)
            .frame(egui::Frame::default().fill(th().dark))
            .show(ctx, |ui| {
                let w = ui.available_width() / 4.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let tabs = [
                        (Tab::Chats, "💬", "Чаты", self.dm_unread()),
                        (Tab::Servers, "🏠", "Серверы", self.home.as_ref().map(|h| h.servers.iter().map(|s| self.server_unread(s.id)).sum()).unwrap_or(0)),
                        (Tab::Friends, "👥", "Друзья", self.incoming_count()),
                        (Tab::Me, "⚙", "Профиль", 0),
                    ];
                    for (t, icon, label, n) in tabs {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 64.0), Sense::click());
                        let sel = ui.ctx().animate_bool_with_time(egui::Id::new(label).with("tab"), self.tab == t, 0.18);
                        let col = mix(th().muted, th().accent, sel);
                        let p = ui.painter();
                        if sel > 0.0 {
                            let pill = Rect::from_center_size(rect.center() - Vec2::new(0.0, 9.0), Vec2::new(56.0 * sel, 30.0));
                            p.rect_filled(pill, 15.0, th().accent.gamma_multiply(0.18 * sel));
                        }
                        p.text(rect.center() - Vec2::new(0.0, 9.0), egui::Align2::CENTER_CENTER, icon, egui::FontId::proportional(20.0), col);
                        p.text(rect.center() + Vec2::new(0.0, 16.0), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(12.0), col);
                        if n > 0 {
                            badge(p, rect.center() + Vec2::new(16.0, -20.0), n);
                        }
                        if resp.clicked() && self.tab != t {
                            self.tab = t;
                            self.ime.hide();
                            self.touch_nav();
                        }
                    }
                });
            });
        self.mobile_voice_bar(ctx);
        let a = self.anim_in(ctx);
        egui::CentralPanel::default().frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin::symmetric(4, 6))).show(ctx, |ui| {
            ui.multiply_opacity(a);
            ui.add_space((1.0 - a) * 14.0);
            match self.tab {
                Tab::Chats => {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        let n = self.incoming_count();
                        if n > 0 {
                            let (resp, rect) = row(ui, 52.0, false);
                            ui.painter().text(rect.left_center() + Vec2::new(18.0, 0.0), egui::Align2::LEFT_CENTER, format!("👥  Заявки в друзья: {n}"), egui::FontId::proportional(16.0), th().text);
                            if resp.clicked() {
                                self.tab = Tab::Friends;
                                self.ftab = FTab::Requests;
                                self.touch_nav();
                            }
                        }
                        self.dm_list(ui, 66.0);
                    });
                }
                Tab::Servers => {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        let servers: Vec<ServerInfo> = self.home.as_ref().map(|h| h.servers.clone()).unwrap_or_default();
                        if servers.is_empty() {
                            self.empty(ui, "У тебя пока нет серверов.");
                            ui.vertical_centered(|ui| {
                                if abutton(ui, "Создать сервер", GREEN, Vec2::new(200.0, 44.0)).clicked() {
                                    self.modal = Modal::CreateServer(String::new());
                                }
                            });
                        }
                        for s in servers {
                            let (resp, rect) = row(ui, 70.0, false);
                            let ic = Rect::from_center_size(rect.left_center() + Vec2::new(40.0, 0.0), Vec2::splat(46.0));
                            let p = ui.painter();
                            p.rect_filled(ic, 15.0, name_color(&s.name));
                            p.text(ic.center(), egui::Align2::CENTER_CENTER, s.name.chars().take(2).collect::<String>(), egui::FontId::proportional(18.0), Color32::WHITE);
                            let members = self.servers.get(&s.id).map(|d| d.members.len()).unwrap_or(0);
                            p.text(Pos2::new(ic.right() + 14.0, rect.center().y - 9.0), egui::Align2::LEFT_CENTER, &s.name, egui::FontId::proportional(17.0), th().text);
                            p.text(Pos2::new(ic.right() + 14.0, rect.center().y + 12.0), egui::Align2::LEFT_CENTER, format!("участников: {members}/10"), egui::FontId::proportional(13.0), th().muted);
                            let n = self.server_unread(s.id);
                            if n > 0 {
                                badge(p, rect.right_center() - Vec2::new(26.0, 0.0), n);
                            }
                            if resp.clicked() {
                                self.open_server(s.id);
                            }
                        }
                    });
                }
                Tab::Friends => {
                    self.friends_tabs(ui);
                    ui.add_space(4.0);
                    self.friends_body(ui);
                }
                Tab::Me => {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add_space(10.0);
                        ui.vertical_centered(|ui| {
                            let me = self.me.as_ref().map(|m| m.username.clone()).unwrap_or_else(|| self.cfg.username.clone());
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(90.0), Sense::hover());
                            paint_avatar(ui.painter(), r.center(), 42.0, &me, Some(self.ws_ok), 0.0, th().main);
                            ui.label(RichText::new(me).size(22.0).strong().color(th().text));
                        });
                        ui.add_space(10.0);
                        egui::Frame::default().inner_margin(egui::Margin::symmetric(12, 0)).show(ui, |ui| {
                            if self.devices.0.is_empty() && self.devices.1.is_empty() {
                                self.devices = audio::list_devices();
                            }
                            self.settings_body(ui, ctx);
                        });
                    });
                }
            }
        });
    }

    fn mobile_channels(&mut self, ctx: &egui::Context, s: i64) {
        let name = self.servers.get(&s).map(|d| d.name.clone()).unwrap_or_default();
        if self.mobile_top_bar(ctx, &name, true, Some("⚙")) {
            self.modal = Modal::ServerSettings(s);
        }
        self.mobile_voice_bar(ctx);
        let a = self.anim_in(ctx);
        egui::CentralPanel::default().frame(egui::Frame::default().fill(th().side).inner_margin(egui::Margin::symmetric(4, 4))).show(ctx, |ui| {
            ui.multiply_opacity(a);
            ui.add_space((1.0 - a) * 14.0);
            let Some(d) = self.servers.get(&s).cloned() else {
                ui.centered_and_justified(|ui| ui.spinner());
                return;
            };
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.channel_list(ui, &d, 50.0);
                ui.add_space(10.0);
                section(ui, &format!("УЧАСТНИКИ — {}/10", d.members.len()));
                for m in &d.members {
                    let (_, rect) = row(ui, 48.0, false);
                    let ac = rect.left_center() + Vec2::new(30.0, 0.0);
                    paint_avatar(ui.painter(), ac, 16.0, &m.username, Some(self.online.contains(&m.id)), 0.0, th().side);
                    let label = if m.id == d.owner_id { format!("{}  · владелец", m.username) } else { m.username.clone() };
                    ui.painter().text(ac + Vec2::new(26.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(16.0), th().text);
                }
            });
        });
    }

    // ================= MODALS / OVERLAYS =================
    fn modal_window(ctx: &egui::Context, title: &str) -> egui::Window<'static> {
        let w = 400.0f32.min(ctx.screen_rect().width() - 24.0);
        egui::Window::new(title.to_string())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([w, 0.0])
    }

    fn modals(&mut self, ctx: &egui::Context) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        let mut keep = true;
        let next = match modal {
            Modal::None => Modal::None,
            Modal::CreateServer(mut name) => {
                let mut create = false;
                Self::modal_window(ctx, "Создать сервер").open(&mut keep).show(ctx, |ui| {
                    ui.label(RichText::new("Свой сервер для кентов — до 10 человек.").color(th().muted));
                    ui.add_space(8.0);
                    let w = ui.available_width();
                    create |= self.ime.field(ui, "srvname", &mut name, "Название сервера", false, w, &fstyle());
                    ui.add_space(10.0);
                    create |= abutton(ui, "Создать", th().accent, Vec2::new(w, 40.0)).clicked();
                });
                if create && !name.trim().is_empty() {
                    let _ = self.net.send(Cmd::CreateServer(name.trim().into()));
                    self.ime.hide();
                    Modal::None
                } else {
                    Modal::CreateServer(name)
                }
            }
            Modal::CreateChannel { server, mut name, mut voice } => {
                let mut create = false;
                Self::modal_window(ctx, "Создать канал").open(&mut keep).show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut voice, false, "# Текстовый");
                        ui.radio_value(&mut voice, true, "🔊 Голосовой");
                    });
                    ui.add_space(6.0);
                    let w = ui.available_width();
                    create |= self.ime.field(ui, "chname", &mut name, "название-канала", false, w, &fstyle());
                    ui.add_space(10.0);
                    create |= abutton(ui, "Создать", th().accent, Vec2::new(w, 40.0)).clicked();
                });
                if create && !name.trim().is_empty() {
                    let _ = self.net.send(Cmd::CreateChannel { server, name: name.trim().into(), kind: if voice { "voice".into() } else { "text".into() } });
                    self.ime.hide();
                    Modal::None
                } else {
                    Modal::CreateChannel { server, name, voice }
                }
            }
            Modal::ServerSettings(s) => {
                let mut next = Modal::ServerSettings(s);
                if let Some(d) = self.servers.get(&s).cloned() {
                    let me = self.my_id();
                    let owner = d.owner_id == me;
                    let friends: Vec<UserInfo> = self.home.as_ref().map(|h| h.friends.clone()).unwrap_or_default();
                    let full = d.members.len() as i64 >= d.max_members;
                    Self::modal_window(ctx, &d.name).open(&mut keep).show(ctx, |ui| {
                        egui::ScrollArea::vertical().max_height(ctx.screen_rect().height() * 0.65).show(ui, |ui| {
                            ui.label(RichText::new(format!("Участников: {}/{}", d.members.len(), d.max_members)).color(th().muted));
                            section(ui, "ПРИГЛАСИТЬ ДРУЗЕЙ");
                            let invitable: Vec<&UserInfo> = friends.iter().filter(|f| !d.members.iter().any(|m| m.id == f.id)).collect();
                            if invitable.is_empty() {
                                ui.label(RichText::new("Все друзья уже здесь (или друзей пока нет).").color(th().muted));
                            }
                            for f in invitable {
                                let (_, rect) = row(ui, 50.0, false);
                                self.user_line(ui, rect, f, "");
                                let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(12.0, 9.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
                                if full {
                                    ui2.label(RichText::new("мест нет").color(th().muted));
                                } else if abutton(&mut ui2, "Пригласить", GREEN, Vec2::new(100.0, 32.0)).clicked() {
                                    let _ = self.net.send(Cmd::AddMember { server: s, user_id: f.id });
                                }
                            }
                            section(ui, "УЧАСТНИКИ");
                            for m in &d.members {
                                let (_, rect) = row(ui, 50.0, false);
                                self.user_line(ui, rect, m, if m.id == d.owner_id { "владелец" } else { "" });
                                if owner && m.id != me {
                                    let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(12.0, 9.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
                                    if abutton(&mut ui2, "Кикнуть", th().hover, Vec2::new(84.0, 32.0)).clicked() {
                                        let _ = self.net.send(Cmd::RemoveMember { server: s, user_id: m.id });
                                    }
                                }
                            }
                            ui.add_space(14.0);
                            let w = ui.available_width();
                            if owner {
                                if abutton(ui, "Удалить сервер", RED, Vec2::new(w, 40.0)).clicked() {
                                    next = Modal::Confirm { text: format!("Удалить сервер «{}» навсегда? Все сообщения пропадут.", d.name), action: Confirm::DeleteServer(s) };
                                }
                            } else if abutton(ui, "Выйти с сервера", RED, Vec2::new(w, 40.0)).clicked() {
                                next = Modal::Confirm { text: format!("Выйти с сервера «{}»?", d.name), action: Confirm::LeaveServer(s) };
                            }
                        });
                    });
                } else {
                    keep = false;
                }
                next
            }
            Modal::Confirm { text, action } => {
                let mut yes = false;
                let mut no = false;
                Self::modal_window(ctx, "Точно?").open(&mut keep).show(ctx, |ui| {
                    ui.label(RichText::new(&text).color(th().text));
                    ui.add_space(12.0);
                    let w = (ui.available_width() - 8.0) / 2.0;
                    ui.horizontal(|ui| {
                        no = abutton(ui, "Отмена", th().hover, Vec2::new(w, 38.0)).clicked();
                        yes = abutton(ui, "Да", RED, Vec2::new(w, 38.0)).clicked();
                    });
                });
                if yes {
                    match action {
                        Confirm::RemoveFriend(u) => {
                            let _ = self.net.send(Cmd::FriendRemove(u));
                        }
                        Confirm::LeaveServer(s) => {
                            let me = self.my_id();
                            let _ = self.net.send(Cmd::RemoveMember { server: s, user_id: me });
                        }
                        Confirm::DeleteServer(s) => {
                            let _ = self.net.send(Cmd::DeleteServer(s));
                        }
                        Confirm::Logout => self.logout(),
                    }
                    Modal::None
                } else if no {
                    Modal::None
                } else {
                    Modal::Confirm { text, action }
                }
            }
        };
        self.modal = if keep { next } else { Modal::None };
        if matches!(self.modal, Modal::None) {
            // nothing
        }
    }

    /// Someone is calling us in a DM.
    fn call_banner(&mut self, ctx: &egui::Context) {
        let Some(h) = &self.home else { return };
        let me = self.my_id();
        let ringing = h.dms.iter().find(|d| {
            self.my_voice != Some(d.channel_id)
                && !self.ring_dismissed.contains(&d.channel_id)
                && self.voice.get(&d.channel_id).is_some_and(|v| v.contains(&d.user.id) && !v.contains(&me))
        });
        let Some(d) = ringing.cloned() else { return };
        let t = self.started.elapsed().as_secs_f32();
        ctx.request_repaint_after(Duration::from_millis(40));
        let mut answer = false;
        let mut dismiss = false;
        egui::Area::new(egui::Id::new("call_banner"))
            .anchor(egui::Align2::CENTER_TOP, [0.0, if mobile() { 64.0 } else { 16.0 }])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let pulse = 0.5 + 0.5 * (t * 5.0).sin();
                egui::Frame::default()
                    .fill(th().dark)
                    .stroke(egui::Stroke::new(2.0_f32, GREEN.gamma_multiply(0.4 + 0.6 * pulse)))
                    .corner_radius(14.0)
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                            paint_avatar(ui.painter(), r.center(), 18.0, &d.user.username, None, pulse, th().dark);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&d.user.username).strong().color(th().text));
                                ui.label(RichText::new("📞 звонит тебе…").small().color(GREEN));
                            });
                            ui.add_space(12.0);
                            answer = abutton(ui, "Ответить", GREEN, Vec2::new(96.0, 36.0)).clicked();
                            dismiss = abutton(ui, "✖", RED, Vec2::new(40.0, 36.0)).clicked();
                        });
                    });
            });
        if answer {
            self.open_dm_channel(d.channel_id);
            self.join_voice(d.channel_id);
        }
        if dismiss {
            self.ring_dismissed.insert(d.channel_id);
        }
    }

    fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some((msg, at, ok)) = self.toast.clone() else { return };
        let age = at.elapsed().as_secs_f32();
        if age > 4.5 {
            self.toast = None;
            return;
        }
        // slide in, then fade out
        let a = ease(age / 0.25) * (1.0 - ((age - 4.0) / 0.5).clamp(0.0, 1.0));
        ctx.request_repaint();
        let w = 420.0f32.min(ctx.screen_rect().width() - 24.0);
        egui::Area::new(egui::Id::new("toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -(if mobile() { 84.0 } else { 24.0 }) + (1.0 - a) * 30.0])
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                ui.multiply_opacity(a);
                egui::Frame::default()
                    .fill(if ok { GREEN } else { RED })
                    .corner_radius(10.0)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_max_width(w);
                        ui.label(RichText::new(msg).color(Color32::WHITE));
                    });
            });
    }

    // ================= SETTINGS =================
    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        Self::modal_window(ctx, "Настройки").open(&mut open).show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(ctx.screen_rect().height() * 0.75).show(ui, |ui| self.settings_body(ui, ctx));
        });
        if !open {
            self.settings_open = false;
            if self.mic_test {
                self.set_mic_test(false);
            }
            save_config(&self.cfg);
        }
    }

    fn settings_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut restart = false;
        let mut theme_changed = false;
        let sh = self.audio.shared.clone();
        let full_w = ui.available_width();
        ui.label(RichText::new("ТЕМА").small().strong().color(th().muted));
        ui.horizontal_wrapped(|ui| {
            for (name, t) in THEMES.iter() {
                let cur = if self.cfg.theme.is_empty() { THEMES[0].0 } else { self.cfg.theme.as_str() };
                let selected = cur == *name;
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(58.0, 58.0), Sense::click());
                let hv = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
                let rect = rect.shrink(2.0 - 2.0 * hv);
                let p = ui.painter();
                p.rect_filled(rect, 10.0, t.main);
                p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(16.0, rect.height())), 10.0, t.side);
                p.circle_filled(rect.center() + Vec2::new(8.0, -6.0), 7.0, self.cfg.accent.map(|[r, g, b]| c(r, g, b)).unwrap_or(t.accent));
                p.text(rect.center_bottom() - Vec2::new(-4.0, 9.0), egui::Align2::CENTER_CENTER, *name, egui::FontId::proportional(9.5), t.text);
                if selected {
                    p.rect_stroke(rect, 10.0, egui::Stroke::new(2.0_f32, th().accent), egui::StrokeKind::Outside);
                }
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.cfg.theme = name.to_string();
                    theme_changed = true;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Акцент").color(th().muted));
            let mut col = th().accent;
            if ui.color_edit_button_srgba(&mut col).changed() {
                self.cfg.accent = Some([col.r(), col.g(), col.b()]);
                theme_changed = true;
            }
            if self.cfg.accent.is_some() && ui.small_button("сбросить").clicked() {
                self.cfg.accent = None;
                theme_changed = true;
            }
        });
        ui.add_space(12.0);
        let combo_w = full_w.min(360.0);
        ui.label(RichText::new("МИКРОФОН").small().strong().color(th().muted));
        let cur_in = self.cfg.input.clone().unwrap_or_else(|| "По умолчанию".into());
        egui::ComboBox::from_id_salt("in").selected_text(cur_in).width(combo_w).show_ui(ui, |ui| {
            restart |= ui.selectable_value(&mut self.cfg.input, None, "По умолчанию").changed();
            for d in &self.devices.0 {
                restart |= ui.selectable_value(&mut self.cfg.input, Some(d.clone()), d).changed();
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new("НАУШНИКИ / КОЛОНКИ").small().strong().color(th().muted));
        let cur_out = self.cfg.output.clone().unwrap_or_else(|| "По умолчанию".into());
        egui::ComboBox::from_id_salt("out").selected_text(cur_out).width(combo_w).show_ui(ui, |ui| {
            restart |= ui.selectable_value(&mut self.cfg.output, None, "По умолчанию").changed();
            for d in &self.devices.1 {
                restart |= ui.selectable_value(&mut self.cfg.output, Some(d.clone()), d).changed();
            }
        });
        ui.add_space(12.0);
        ui.label(RichText::new("ЧУВСТВИТЕЛЬНОСТЬ МИКРОФОНА").small().strong().color(th().muted));
        let mut vad = self.cfg.vad.unwrap_or(0.015);
        let level = sh.mic_level();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(combo_w, 10.0), Sense::hover());
        let shown = ui.ctx().animate_value_with_time(egui::Id::new("miclvl"), (level / 0.1).min(1.0), 0.08);
        let p = ui.painter();
        p.rect_filled(rect, 5.0, th().dark);
        let mut fill = rect;
        fill.set_width(rect.width() * shown);
        p.rect_filled(fill, 5.0, if level >= vad { GREEN } else { th().muted });
        let x = rect.left() + rect.width() * (vad / 0.1).min(1.0);
        p.line_segment([egui::pos2(x, rect.top() - 3.0), egui::pos2(x, rect.bottom() + 3.0)], egui::Stroke::new(2.0_f32, th().text));
        ui.spacing_mut().slider_width = combo_w;
        if ui.add(egui::Slider::new(&mut vad, 0.002..=0.1).logarithmic(true).show_value(false)).changed() {
            sh.set_vad(vad);
            self.cfg.vad = Some(vad);
        }
        let label = if self.mic_test { "Остановить проверку" } else { "Проверить микрофон" };
        if abutton(ui, label, if self.mic_test { RED } else { th().accent }, Vec2::new(combo_w, 38.0))
            .on_hover_text("Ты услышишь себя так, как тебя слышат другие")
            .clicked()
        {
            let on = !self.mic_test;
            self.set_mic_test(on);
        }
        if self.mic_test {
            ui.label(RichText::new("Говори — должен слышать себя. Зелёная полоска = голос передаётся.").small().color(th().muted));
        }
        ui.add_space(12.0);
        ui.label(RichText::new("ГРОМКОСТЬ").small().strong().color(th().muted));
        let mut vol = self.cfg.volume.unwrap_or(1.0);
        if ui.add(egui::Slider::new(&mut vol, 0.0..=2.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed() {
            sh.set_volume(vol);
            self.cfg.volume = Some(vol);
        }
        ui.add_space(16.0);
        if abutton(ui, "Выйти из аккаунта", RED, Vec2::new(combo_w, 40.0)).clicked() {
            self.settings_open = false;
            self.modal = Modal::Confirm { text: "Выйти из аккаунта?".into(), action: Confirm::Logout };
        }
        ui.add_space(10.0);
        if theme_changed {
            apply_theme(ctx, &self.cfg.theme, self.cfg.accent);
            save_config(&self.cfg);
        }
        if restart {
            save_config(&self.cfg);
            if self.my_voice.is_some() || self.mic_test {
                self.audio.start(self.cfg.input.clone(), self.cfg.output.clone());
            }
        }
        if self.my_voice.is_some() || self.mic_test {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }
}
fn fstyle() -> crate::ime::FieldStyle {
    let t = th();
    crate::ime::FieldStyle { bg: t.input, text: t.text, hint: t.muted, accent: t.accent }
}

fn fmt_time(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_opt(ts, 0).single() {
        Some(t) => {
            if t.date_naive() == Local::now().date_naive() {
                format!("Сегодня в {}", t.format("%H:%M"))
            } else {
                t.format("%d.%m.%Y %H:%M").to_string()
            }
        }
        None => String::new(),
    }
}

fn style(ctx: &egui::Context) {
    let t = th();
    let mut v = if t.light { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.override_text_color = Some(t.msg);
    v.widgets.inactive.weak_bg_fill = t.input;
    v.widgets.inactive.bg_fill = t.input;
    v.widgets.hovered.weak_bg_fill = t.selected;
    v.widgets.active.weak_bg_fill = t.selected;
    v.panel_fill = t.main;
    v.window_fill = t.side;
    v.window_stroke = egui::Stroke::new(1.0_f32, t.hover);
    v.window_corner_radius = egui::CornerRadius::same(12);
    v.extreme_bg_color = t.input;
    v.selection.bg_fill = t.accent;
    v.hyperlink_color = Color32::from_rgb(0, 168, 252);
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, t.hover);
    ctx.set_visuals(v);
    let body = if mobile() { 17.0 } else { 15.0 };
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, if mobile() { 6.0 } else { 4.0 });
        s.spacing.button_padding = if mobile() { Vec2::new(12.0, 8.0) } else { Vec2::new(8.0, 4.0) };
        s.spacing.interact_size.y = if mobile() { 40.0 } else { 22.0 };
        s.spacing.window_margin = egui::Margin::same(16);
        s.animation_time = 0.15;
        s.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(body));
        s.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(body));
        s.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(if mobile() { 13.0 } else { 11.5 }));
        s.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(body + 5.0));
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events(ctx);
        match self.screen {
            Screen::Login => self.login_ui(ctx),
            Screen::Main => {
                if mobile() {
                    self.mobile_ui(ctx);
                } else {
                    self.desktop_ui(ctx);
                    self.settings_window(ctx);
                }
                self.gif_window(ctx);
                self.modals(ctx);
                self.call_banner(ctx);
            }
        }
        self.toast_ui(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        save_config(&self.cfg);
    }
}

pub fn run(mut opts: eframe::NativeOptions) -> eframe::Result<()> {
    opts.renderer = eframe::Renderer::Glow;
    opts.multisampling = 0;
    opts.depth_buffer = 0;
    opts.stencil_buffer = 0;
    opts.vsync = true;
    eframe::run_native("Kentcord", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
