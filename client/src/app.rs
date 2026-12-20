//! Kentcord UI (desktop + Android).
use crate::{audio, ime::Ime, net, proto};
use egui::{Color32, Key, RichText, Vec2};
use net::{Cmd, CmdTx, Ev, FetchMode};
use proto::*;

pub const MOBILE: bool = cfg!(target_os = "android");
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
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

// ---------------- app ----------------
#[derive(PartialEq)]
enum Screen {
    Login,
    Main,
}

struct App {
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
    error: Option<(String, Instant)>,

    me: Option<UserInfo>,
    channels: Vec<Channel>,
    current: Option<i64>,
    messages: HashMap<i64, Vec<Msg>>,
    has_more: HashMap<i64, bool>,
    loading: HashSet<i64>,
    online: BTreeMap<i64, String>,
    names: HashMap<i64, String>,
    voice: HashMap<i64, Vec<i64>>,
    speaking: HashSet<i64>,
    my_voice: Option<i64>,
    ws_ok: bool,

    input: String,
    input_id: egui::Id,
    images: ImageCache,
    gif_open: bool,
    gif_query: String,
    gifs: Vec<GifItem>,
    new_channel: Option<(String, bool)>, // name, is_voice
    settings_open: bool,
    devices: (Vec<String>, Vec<String>),
    show_members: bool,
    mic_test: bool,
    ime: Ime,
    show_channels: bool, // mobile: channel list screen
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let (vin_tx, vin_rx) = mpsc::sync_channel(200);
        let (net, ev) = net::spawn(cc.egui_ctx.clone(), vin_tx);
        let audio = audio::Audio::new(net.clone(), vin_rx);
        let cfg = load_config();
        apply_theme(&cc.egui_ctx, &cfg.theme, cfg.accent);
        if let Some(v) = cfg.vad {
            audio.shared.set_vad(v);
        }
        if let Some(v) = cfg.volume {
            audio.shared.set_volume(v);
        }
        let mut app = App {
            net,
            ev,
            audio,
            screen: Screen::Login,
            started: Instant::now(),
            l_pass: String::new(),
            l_invite: String::new(),
            l_register: false,
            busy: false,
            error: None,
            me: None,
            channels: vec![],
            current: None,
            messages: HashMap::new(),
            has_more: HashMap::new(),
            loading: HashSet::new(),
            online: BTreeMap::new(),
            names: HashMap::new(),
            voice: HashMap::new(),
            speaking: HashSet::new(),
            my_voice: None,
            ws_ok: false,
            input: String::new(),
            input_id: egui::Id::new("chat_input"),
            images: ImageCache::new(),
            gif_open: false,
            gif_query: String::new(),
            gifs: vec![],
            new_channel: None,
            settings_open: false,
            devices: (vec![], vec![]),
            show_members: true,
            mic_test: false,
            ime: Ime::default(),
            show_channels: false,
            cfg,
        };
        if app.cfg.url.is_empty() {
            app.cfg.url = "https://".into();
        }
        if !app.cfg.token.is_empty() {
            app.screen = Screen::Main;
            let _ = app.net.send(Cmd::Start { url: app.cfg.url.clone(), token: app.cfg.token.clone() });
        }
        app
    }

    fn err(&mut self, s: impl Into<String>) {
        self.error = Some((s.into(), Instant::now()));
    }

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
                    let _ = self.net.send(Cmd::Start { url, token });
                }
                Ev::AuthExpired => self.logout(),
                Ev::Error(e) => {
                    self.busy = false;
                    self.err(e);
                }
                Ev::Channels(ch) => {
                    if self.current.is_none() {
                        self.current = ch.iter().find(|c| c.kind == "text").map(|c| c.id);
                    }
                    self.channels = ch;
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

    fn server_event(&mut self, s: ServerEv) {
        match s {
            ServerEv::Ready { user, online, voice } => {
                self.online = online.iter().map(|u| (u.id, u.username.clone())).collect();
                for u in &online {
                    self.names.insert(u.id, u.username.clone());
                }
                self.names.insert(user.id, user.username.clone());
                self.me = Some(user);
                self.voice = voice_map(voice);
                if let Some(v) = self.my_voice {
                    let _ = self.net.send(Cmd::VoiceJoin(v)); // rejoin after reconnect
                }
                // refresh open channel after reconnect
                if let Some(c) = self.current {
                    self.messages.remove(&c);
                }
            }
            ServerEv::Presence { user, online } => {
                self.names.insert(user.id, user.username.clone());
                if online {
                    self.online.insert(user.id, user.username);
                } else {
                    self.online.remove(&user.id);
                }
            }
            ServerEv::Message { message } => {
                self.names.insert(message.user_id, message.username.clone());
                if let Some(list) = self.messages.get_mut(&message.channel_id) {
                    list.push(message);
                    if list.len() > 300 {
                        list.drain(..list.len() - 300); // cap RAM per channel
                        self.has_more.insert(list[0].channel_id, true);
                    }
                }
            }
            ServerEv::ChannelCreated { channel } => {
                if !self.channels.iter().any(|c| c.id == channel.id) {
                    self.channels.push(channel);
                }
            }
            ServerEv::VoiceState { voice } => {
                self.voice = voice_map(voice);
                let me = self.me.as_ref().map(|m| m.id);
                self.speaking.retain(|u| self.voice.values().any(|v| v.contains(u)));
                if let (Some(v), Some(me)) = (self.my_voice, me) {
                    if !self.voice.get(&v).is_some_and(|l| l.contains(&me)) && self.ws_ok {
                        // server doesn't think we're in voice (e.g. kicked by reconnect) — keep local state
                    }
                }
            }
            ServerEv::Speaking { user_id, on } => {
                if on {
                    self.speaking.insert(user_id);
                } else {
                    self.speaking.remove(&user_id);
                }
            }
            ServerEv::Pong => {}
        }
    }

    fn logout(&mut self) {
        self.leave_voice();
        let _ = self.net.send(Cmd::Logout);
        self.cfg.token.clear();
        save_config(&self.cfg);
        self.screen = Screen::Login;
        self.channels.clear();
        self.messages.clear();
        self.current = None;
        self.me = None;
    }

    fn join_voice(&mut self, id: i64) {
        if self.my_voice == Some(id) {
            return;
        }
        if !crate::ime::request_mic_permission() {
            self.err("Разреши доступ к микрофону и зайди в войс ещё раз");
        }
        let was_running = self.my_voice.is_some() || self.mic_test;
        self.my_voice = Some(id);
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
            self.err("Разреши доступ к микрофону и попробуй ещё раз");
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

    fn send_text(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        if let Some(c) = self.current {
            let _ = self.net.send(Cmd::Send { channel_id: c, content: text, kind: "text" });
        }
        self.input.clear();
    }

    #[cfg(target_os = "android")]
    fn pick_file(&self) {}
    #[cfg(target_os = "android")]
    fn paste_image(&self) {}

    #[cfg(not(target_os = "android"))]
    fn pick_file(&self) {
        let Some(c) = self.current else { return };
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
    fn paste_image(&self) {
        let Some(c) = self.current else { return };
        let net = self.net.clone();
        std::thread::spawn(move || {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                if let Ok(img) = cb.get_image() {
                    let _ = net.send(Cmd::UploadRgba { channel_id: c, w: img.width, h: img.height, rgba: img.bytes.into_owned() });
                }
            }
        });
    }

    // ---------------- UI ----------------
    fn login_ui(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().frame(egui::Frame::default().fill(th().dark)).show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() / 2.0 - 190.0).max(20.0) * if MOBILE { 0.4 } else { 1.0 });
                egui::Frame::default().fill(th().main).inner_margin(24.0).corner_radius(8.0).show(ui, |ui| {
                    ui.set_width((ui.ctx().screen_rect().width() - 80.0).clamp(240.0, 340.0));
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("KENTCORD").size(26.0).strong().color(th().text));
                        ui.label(RichText::new(if self.l_register { "Регистрация" } else { "С возвращением!" }).color(th().muted));
                    });
                    ui.add_space(12.0);
                    let st = fstyle();
                    let w = ui.available_width();
                    let mut enter = false;
                    let ime = &mut self.ime;
                    let mut field = |ui: &mut egui::Ui, id: &str, label: &str, val: &mut String, pass: bool| {
                        ui.label(RichText::new(label).small().color(th().muted));
                        enter |= ime.field(ui, id, val, "", pass, w, &st);
                        ui.add_space(6.0);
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
                    let btn = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(th().accent).min_size(Vec2::new(w, 38.0));
                    let enter = enter || (!MOBILE && ui.input(|i| i.key_pressed(Key::Enter)));
                    if (ui.add_enabled(!self.busy, btn).clicked() || (enter && !self.busy)) && !self.cfg.username.is_empty() {
                        self.busy = true;
                        self.ime.hide();
                        let _ = self.net.send(Cmd::Auth {
                            url: self.cfg.url.clone(),
                            username: self.cfg.username.clone(),
                            password: self.l_pass.clone(),
                            invite: self.l_invite.clone(),
                            register: self.l_register,
                        });
                    }
                    ui.add_space(6.0);
                    let sw = if self.l_register { "Уже есть аккаунт? Войти" } else { "Нет аккаунта? Регистрация" };
                    if ui.link(RichText::new(sw).color(Color32::from_rgb(0, 168, 252))).clicked() {
                        self.l_register = !self.l_register;
                    }
                    if self.busy {
                        ui.label(RichText::new("Если сервер спал — просыпается до минуты").small().color(th().muted));
                    }
                });
            });
        });
    }

    fn channels_ui(&mut self, ctx: &egui::Context) {
        let w = if MOBILE { ctx.screen_rect().width() } else { 232.0 };
        egui::SidePanel::left("channels")
            .exact_width(w)
            .resizable(false)
            .frame(egui::Frame::default().fill(th().side))
            .show(ctx, |ui| {
                egui::Frame::default().inner_margin(egui::Margin::symmetric(12, 12)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("KENTCORD").strong().size(16.0).color(th().text));
                        if MOBILE && self.current.is_some() {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add(egui::Button::new(RichText::new("✖").size(18.0)).frame(false)).clicked() {
                                    self.show_channels = false;
                                }
                            });
                        }
                        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                        ui.painter().circle_filled(rect.center(), 4.5, if self.ws_ok { GREEN } else { RED });
                        resp.on_hover_text(if self.ws_ok { "подключено" } else { "переподключение…" });
                    });
                });
                ui.separator();

                // user panel at the bottom
                egui::TopBottomPanel::bottom("me_panel")
                    .frame(egui::Frame::default().fill(th().dark).inner_margin(8.0))
                    .show_inside(ui, |ui| self.me_panel(ui));

                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add_space(4.0);
                    self.channel_group(ui, "text");
                    ui.add_space(10.0);
                    self.channel_group(ui, "voice");
                });
            });
    }

    fn channel_group(&mut self, ui: &mut egui::Ui, kind: &str) {
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let title = if kind == "text" { "ТЕКСТОВЫЕ КАНАЛЫ" } else { "ГОЛОСОВЫЕ КАНАЛЫ" };
            ui.label(RichText::new(title).small().strong().color(th().muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                if ui.add(egui::Button::new(RichText::new("+").color(th().muted)).frame(false)).on_hover_text("создать канал").clicked() {
                    self.new_channel = Some((String::new(), kind == "voice"));
                }
            });
        });
        let chans: Vec<Channel> = self.channels.iter().filter(|c| c.kind == kind).cloned().collect();
        for c in chans {
            let selected = if kind == "text" { self.current == Some(c.id) } else { self.my_voice == Some(c.id) };
            let icon = if kind == "text" { "#" } else { "🔊" };
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), egui::Sense::click());
            let rect = rect.shrink2(Vec2::new(8.0, 1.0));
            let bg = if selected {
                th().selected
            } else if resp.hovered() {
                th().hover
            } else {
                Color32::TRANSPARENT
            };
            ui.painter().rect_filled(rect, 4.0, bg);
            let col = if selected || resp.hovered() { th().text } else { th().muted };
            ui.painter().text(rect.left_center() + Vec2::new(8.0, 0.0), egui::Align2::LEFT_CENTER, format!("{icon}  {}", c.name), egui::FontId::proportional(15.0), col);
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                if kind == "text" {
                    self.current = Some(c.id);
                    self.show_channels = false;
                } else {
                    self.join_voice(c.id);
                }
            }
            if kind == "voice" {
                if let Some(users) = self.voice.get(&c.id).cloned() {
                    for u in users {
                        let name = self.names.get(&u).cloned().unwrap_or_else(|| format!("#{u}"));
                        let talking = self.speaking.contains(&u);
                        ui.horizontal(|ui| {
                            ui.add_space(30.0);
                            let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());
                            let p = ui.painter();
                            p.circle_filled(rect.center(), 8.0, name_color(&name));
                            if talking {
                                p.circle_stroke(rect.center(), 9.5, egui::Stroke::new(2.0_f32, GREEN));
                            }
                            let first: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                            p.text(rect.center(), egui::Align2::CENTER_CENTER, first, egui::FontId::proportional(10.0), Color32::WHITE);
                            ui.label(RichText::new(name).color(if talking { th().text } else { th().muted }));
                        });
                    }
                }
            }
        }
    }

    fn me_panel(&mut self, ui: &mut egui::Ui) {
        let sh = self.audio.shared.clone();
        if let Some(v) = self.my_voice {
            let name = self.channels.iter().find(|c| c.id == v).map(|c| c.name.clone()).unwrap_or_default();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Голос подключён").color(GREEN).strong().small());
                    ui.label(RichText::new(name).small().color(th().muted));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("Выйти").small().color(Color32::WHITE)).fill(RED)).on_hover_text("отключиться").clicked() {
                        self.leave_voice();
                    }
                });
            });
            ui.separator();
        }
        ui.horizontal(|ui| {
            let me = self.me.as_ref().map(|m| m.username.clone()).unwrap_or_else(|| self.cfg.username.clone());
            ui.label(RichText::new(&me).strong().color(th().text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new("⚙").frame(false)).on_hover_text("настройки").clicked() {
                    self.settings_open = true;
                    self.devices = audio::list_devices();
                }
                let deaf = sh.deafened.load(Ordering::Relaxed);
                let t = RichText::new("🎧").color(if deaf { RED } else { th().text });
                if ui.add(egui::Button::new(t).frame(false)).on_hover_text("заглушить звук").clicked() {
                    sh.deafened.store(!deaf, Ordering::Relaxed);
                }
                let muted = sh.muted.load(Ordering::Relaxed);
                let t = RichText::new("🎤").color(if muted { RED } else { th().text });
                if ui.add(egui::Button::new(t).frame(false)).on_hover_text("выключить микрофон").clicked() {
                    sh.muted.store(!muted, Ordering::Relaxed);
                }
            });
        });
    }

    fn members_ui(&mut self, ctx: &egui::Context) {
        if !self.show_members || MOBILE {
            return;
        }
        egui::SidePanel::right("members")
            .exact_width(200.0)
            .resizable(false)
            .frame(egui::Frame::default().fill(th().side).inner_margin(12.0))
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("В СЕТИ — {}", self.online.len())).small().strong().color(th().muted));
                ui.add_space(6.0);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for name in self.online.values() {
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::hover());
                            let p = ui.painter();
                            p.circle_filled(rect.center(), 12.0, name_color(name));
                            p.circle_filled(rect.right_bottom() - Vec2::splat(4.0), 4.5, GREEN);
                            let first: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                            p.text(rect.center(), egui::Align2::CENTER_CENTER, first, egui::FontId::proportional(12.0), Color32::WHITE);
                            ui.label(RichText::new(name).color(name_color(name)));
                        });
                    }
                });
            });
    }

    fn chat_ui(&mut self, ctx: &egui::Context) {
        let now_ms = self.started.elapsed().as_millis() as u64;
        let mut animating = false;
        let Some(cid) = self.current else {
            egui::CentralPanel::default().frame(egui::Frame::default().fill(th().main)).show(ctx, |ui| {
                ui.centered_and_justified(|ui| ui.label(RichText::new("Загрузка…").color(th().muted)));
            });
            return;
        };
        if !self.messages.contains_key(&cid) && !self.loading.contains(&cid) && self.ws_ok {
            self.loading.insert(cid);
            let _ = self.net.send(Cmd::LoadMessages { channel_id: cid, before: None });
        }
        let cname = self.channels.iter().find(|c| c.id == cid).map(|c| c.name.clone()).unwrap_or_default();

        // header
        egui::TopBottomPanel::top("chat_header")
            .frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin::symmetric(16, 10)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if MOBILE && ui.add(egui::Button::new(RichText::new("☰").size(20.0)).frame(false)).clicked() {
                        self.show_channels = true;
                        self.ime.hide();
                    }
                    ui.label(RichText::new(format!("#  {cname}")).strong().size(15.0).color(th().text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !MOBILE && ui.add(egui::Button::new("👥").frame(false)).on_hover_text("участники").clicked() {
                            self.show_members = !self.show_members;
                        }
                    });
                });
            });

        // input
        egui::TopBottomPanel::bottom("chat_input_panel")
            .frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin { left: 16, right: 16, top: 4, bottom: 16 }))
            .show(ctx, |ui| {
                egui::Frame::default().fill(th().input).corner_radius(8.0).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                    if MOBILE {
                        ui.horizontal(|ui| {
                            let w = ui.available_width() - 90.0;
                            let st = fstyle();
                            let enter = self.ime.field(ui, "chat", &mut self.input, &format!("Написать в #{cname}"), false, w, &st);
                            if ui.add(egui::Button::new(RichText::new("GIF").strong()).frame(false)).clicked() {
                                self.gif_open = !self.gif_open;
                                if self.gif_open && self.gifs.is_empty() {
                                    let _ = self.net.send(Cmd::SearchGifs(String::new()));
                                }
                            }
                            let send = ui.add(egui::Button::new(RichText::new("➤").size(20.0).color(Color32::WHITE)).fill(th().accent).min_size(Vec2::splat(36.0)));
                            if send.clicked() || enter {
                                self.send_text();
                                self.ime.clear("chat");
                            }
                        });
                        return;
                    }
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(RichText::new("➕").size(16.0)).frame(false)).on_hover_text("отправить скрин (или Ctrl+V)").clicked() {
                            self.pick_file();
                        }
                        let focused = ctx.memory(|m| m.has_focus(self.input_id));
                        if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
                            self.send_text();
                        }
                        let w = ui.available_width() - 44.0;
                        ui.add(
                            egui::TextEdit::multiline(&mut self.input)
                                .id(self.input_id)
                                .desired_rows(1)
                                .desired_width(w)
                                .frame(false)
                                .hint_text(format!("Написать в #{cname}")),
                        );
                        if ui.add(egui::Button::new(RichText::new("GIF").strong().small()).frame(false)).clicked() {
                            self.gif_open = !self.gif_open;
                            if self.gif_open && self.gifs.is_empty() {
                                let _ = self.net.send(Cmd::SearchGifs(String::new()));
                            }
                        }
                    });
                });
            });

        // Ctrl+V with an image in the clipboard (no text paste event)
        let (ctrl_v, text_paste) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(Key::V),
                i.events.iter().any(|e| matches!(e, egui::Event::Paste(s) if !s.is_empty())),
            )
        });
        if ctrl_v && !text_paste && !MOBILE {
            self.paste_image();
        }

        // messages
        let mut open_full = None;
        let mut load_older = None;
        egui::CentralPanel::default().frame(egui::Frame::default().fill(th().main)).show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(8.0);
                    let msgs = self.messages.get(&cid);
                    if self.has_more.get(&cid).copied().unwrap_or(false) {
                        ui.vertical_centered(|ui| {
                            if ui.button("↑ загрузить ещё").clicked() {
                                load_older = msgs.and_then(|m| m.first()).map(|m| m.id);
                            }
                        });
                    }
                    let Some(msgs) = msgs else { return };
                    if msgs.is_empty() {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| ui.label(RichText::new(format!("Это начало канала #{cname}")).size(18.0).color(th().text)));
                    }
                    let mut prev: Option<&Msg> = None;
                    for m in msgs {
                        let grouped = prev.is_some_and(|p| p.user_id == m.user_id && m.ts - p.ts < 300);
                        ui.horizontal_top(|ui| {
                            ui.add_space(16.0);
                            let (rect, _) = ui.allocate_exact_size(Vec2::new(40.0, if grouped { 4.0 } else { 40.0 }), egui::Sense::hover());
                            if !grouped {
                                let p = ui.painter();
                                p.circle_filled(rect.center(), 19.0, name_color(&m.username));
                                let first: String = m.username.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                                p.text(rect.center(), egui::Align2::CENTER_CENTER, first, egui::FontId::proportional(17.0), Color32::WHITE);
                            }
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.set_max_width(ui.available_width() - 16.0);
                                if !grouped {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&m.username).strong().color(name_color(&m.username)));
                                        ui.label(RichText::new(fmt_time(m.ts)).small().color(th().muted));
                                    });
                                }
                                match m.kind.as_str() {
                                    "gif" => {
                                        let key = format!("gif:{}", m.content);
                                        match self.images.get(&key, &m.content, false, FetchMode::Gif, &self.net, now_ms) {
                                            Some((tex, size, anim)) => {
                                                animating |= anim && ui.is_rect_visible(ui.cursor());
                                                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(tex, size)).corner_radius(6.0));
                                            }
                                            None if self.images.failed(&key) => {
                                                ui.label(RichText::new("[гифка не загрузилась]").color(th().muted));
                                            }
                                            None => {
                                                ui.add_sized([200.0, 120.0], egui::Spinner::new());
                                            }
                                        }
                                    }
                                    "image" => {
                                        if let Some(aid) = m.attachment_id {
                                            let key = format!("img:{aid}");
                                            let url = format!("{}/api/attachments/{aid}", self.cfg.url);
                                            match self.images.get(&key, &url, true, FetchMode::Thumb, &self.net, now_ms) {
                                                Some((tex, size, _)) => {
                                                    let r = ui
                                                        .add(egui::Image::from_texture(egui::load::SizedTexture::new(tex, size)).corner_radius(6.0).sense(egui::Sense::click()))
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
                                                    ui.add_sized([300.0, 160.0], egui::Spinner::new());
                                                }
                                            }
                                        }
                                    }
                                    _ => {
                                        ui.add(egui::Label::new(RichText::new(&m.content).color(th().msg)).wrap().selectable(true));
                                    }
                                }
                            });
                        });
                        ui.add_space(if grouped { 1.0 } else { 6.0 });
                        prev = Some(m);
                    }
                    ui.add_space(8.0);
                });
        });
        if let Some(aid) = open_full {
            let _ = self.net.send(Cmd::OpenFull(aid));
        }
        if let Some(before) = load_older {
            if !self.loading.contains(&cid) {
                self.loading.insert(cid);
                let _ = self.net.send(Cmd::LoadMessages { channel_id: cid, before: Some(before) });
            }
        }
        if animating {
            ctx.request_repaint_after(Duration::from_millis(66)); // ~15 fps only while a gif is on screen
        }
    }

    fn gif_window(&mut self, ctx: &egui::Context) {
        if !self.gif_open {
            return;
        }
        let now_ms = self.started.elapsed().as_millis() as u64;
        let mut open = true;
        let mut chosen = None;
        let sw = ctx.screen_rect().width();
        egui::Window::new("GIF")
            .open(&mut open)
            .default_size([420.0f32.min(sw - 20.0), 460.0])
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 70.0).max(120.0);
                    let enter = self.ime.field(ui, "gif", &mut self.gif_query, "Поиск GIPHY", false, w, &fstyle());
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
        if let (Some(url), Some(c)) = (chosen, self.current) {
            let _ = self.net.send(Cmd::Send { channel_id: c, content: url, kind: "gif" });
            open = false;
        }
        if !open {
            self.gif_open = false;
            self.images.clear_gif_picker(); // free preview textures
        }
    }

    fn new_channel_window(&mut self, ctx: &egui::Context) {
        let Some((mut name, mut is_voice)) = self.new_channel.take() else { return };
        let mut keep = true;
        let mut create = false;
        egui::Window::new("Создать канал").collapsible(false).resizable(false).open(&mut keep).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.radio_value(&mut is_voice, false, "# Текстовый");
                ui.radio_value(&mut is_voice, true, "🔊 Голосовой");
            });
            let enter = self.ime.field(ui, "newch", &mut name, "название", false, 240.0, &fstyle());
            if ui.button("Создать").clicked() || enter {
                create = true;
            }
        });
        if create && !name.trim().is_empty() {
            let _ = self.net.send(Cmd::CreateChannel { name: name.trim().into(), kind: if is_voice { "voice".into() } else { "text".into() } });
        } else if keep {
            self.new_channel = Some((name, is_voice));
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let mut restart = false;
        let sh = self.audio.shared.clone();
        let mut theme_changed = false;
        let mut toggle_test = false;
        egui::Window::new("Настройки").open(&mut open).collapsible(false).default_width(380.0).show(ctx, |ui| {
            ui.label(RichText::new("ТЕМА").small().strong().color(th().muted));
            ui.horizontal_wrapped(|ui| {
                for (name, t) in THEMES.iter() {
                    let cur = if self.cfg.theme.is_empty() { THEMES[0].0 } else { self.cfg.theme.as_str() };
                    let selected = cur == *name;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(54.0, 54.0), egui::Sense::click());
                    let p = ui.painter();
                    p.rect_filled(rect, 8.0, t.main);
                    p.rect_filled(egui::Rect::from_min_size(rect.min, Vec2::new(16.0, rect.height())), 8.0, t.side);
                    p.circle_filled(rect.center() + Vec2::new(8.0, -6.0), 7.0, self.cfg.accent.map(|[r, g, b]| c(r, g, b)).unwrap_or(t.accent));
                    p.text(rect.center_bottom() - Vec2::new(-4.0, 8.0), egui::Align2::CENTER_CENTER, *name, egui::FontId::proportional(9.0), t.text);
                    if selected {
                        p.rect_stroke(rect, 8.0, egui::Stroke::new(2.0_f32, th().accent), egui::StrokeKind::Outside);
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
            ui.add_space(10.0);
            ui.label(RichText::new("МИКРОФОН").small().strong().color(th().muted));
            let cur_in = self.cfg.input.clone().unwrap_or_else(|| "По умолчанию".into());
            egui::ComboBox::from_id_salt("in").selected_text(cur_in).width(340.0).show_ui(ui, |ui| {
                restart |= ui.selectable_value(&mut self.cfg.input, None, "По умолчанию").changed();
                for d in &self.devices.0 {
                    restart |= ui.selectable_value(&mut self.cfg.input, Some(d.clone()), d).changed();
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new("НАУШНИКИ / КОЛОНКИ").small().strong().color(th().muted));
            let cur_out = self.cfg.output.clone().unwrap_or_else(|| "По умолчанию".into());
            egui::ComboBox::from_id_salt("out").selected_text(cur_out).width(340.0).show_ui(ui, |ui| {
                restart |= ui.selectable_value(&mut self.cfg.output, None, "По умолчанию").changed();
                for d in &self.devices.1 {
                    restart |= ui.selectable_value(&mut self.cfg.output, Some(d.clone()), d).changed();
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new("ЧУВСТВИТЕЛЬНОСТЬ МИКРОФОНА").small().strong().color(th().muted));
            let mut vad = self.cfg.vad.unwrap_or(0.015);
            let level = sh.mic_level();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(340.0, 8.0), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, 4.0, th().dark);
            let frac = (level / 0.1).min(1.0);
            let mut fill = rect;
            fill.set_width(rect.width() * frac);
            p.rect_filled(fill, 4.0, if level >= vad { GREEN } else { th().muted });
            let x = rect.left() + rect.width() * (vad / 0.1).min(1.0);
            p.line_segment([egui::pos2(x, rect.top() - 3.0), egui::pos2(x, rect.bottom() + 3.0)], egui::Stroke::new(2.0_f32, th().text));
            if ui.add(egui::Slider::new(&mut vad, 0.002..=0.1).logarithmic(true).show_value(false)).changed() {
                sh.set_vad(vad);
                self.cfg.vad = Some(vad);
            }
            let label = if self.mic_test { "Остановить проверку" } else { "Проверить микрофон" };
            let btn = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(if self.mic_test { RED } else { th().accent });
            if ui.add(btn).on_hover_text("Ты услышишь себя так, как тебя слышат другие (с задержкой и сжатием)").clicked() {
                toggle_test = true;
            }
            if self.mic_test {
                ui.label(RichText::new("Говори — должен слышать себя в наушниках. Полоска зелёная = голос передаётся.").small().color(th().muted));
            }
            ui.add_space(10.0);
            ui.label(RichText::new("ГРОМКОСТЬ").small().strong().color(th().muted));
            let mut vol = self.cfg.volume.unwrap_or(1.0);
            if ui.add(egui::Slider::new(&mut vol, 0.0..=2.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed() {
                sh.set_volume(vol);
                self.cfg.volume = Some(vol);
            }
            ui.add_space(14.0);
            if ui.add(egui::Button::new(RichText::new("Выйти из аккаунта").color(Color32::WHITE)).fill(RED)).clicked() {
                self.settings_open = false;
                self.logout();
            }
        });
        if theme_changed {
            apply_theme(ctx, &self.cfg.theme, self.cfg.accent);
            save_config(&self.cfg);
        }
        if toggle_test || (!open && self.mic_test) {
            self.set_mic_test(!self.mic_test);
        }
        if restart && (self.my_voice.is_some() || self.mic_test) {
            self.audio.start(self.cfg.input.clone(), self.cfg.output.clone());
        }
        if !open {
            self.settings_open = false;
            save_config(&self.cfg);
        } else if self.my_voice.is_some() || self.mic_test {
            ctx.request_repaint_after(Duration::from_millis(80)); // live mic meter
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
    v.panel_fill = th().main;
    v.window_fill = th().side;
    v.extreme_bg_color = th().input;
    v.selection.bg_fill = th().accent;
    v.hyperlink_color = Color32::from_rgb(0, 168, 252);
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, t.hover);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
        s.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events(ctx);
        match self.screen {
            Screen::Login => self.login_ui(ctx),
            Screen::Main if MOBILE && (self.show_channels || self.current.is_none()) => {
                self.channels_ui(ctx);
                egui::CentralPanel::default().show(ctx, |_| {});
                self.new_channel_window(ctx);
                self.settings_window(ctx);
            }
            Screen::Main => {
                if !MOBILE {
                    self.channels_ui(ctx);
                    self.members_ui(ctx);
                }
                self.chat_ui(ctx);
                self.gif_window(ctx);
                self.new_channel_window(ctx);
                self.settings_window(ctx);
            }
        }
        // error toast
        if let Some((e, t)) = &self.error {
            if t.elapsed() > Duration::from_secs(6) {
                self.error = None;
            } else {
                let e = e.clone();
                egui::Area::new(egui::Id::new("toast"))
                    .anchor(egui::Align2::CENTER_TOP, [0.0, 12.0])
                    .show(ctx, |ui| {
                        egui::Frame::default().fill(RED).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
                            ui.label(RichText::new(e).color(Color32::WHITE));
                        });
                    });
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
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
