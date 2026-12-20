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
    /// own colors: background, panels, accent, text
    #[serde(default)]
    custom: Option<[[u8; 3]; 4]>,
    /// chat background: "" / "preset" (built-in), "plain", "gradient" (own 4 colors), "wallpaper" (own picture)
    #[serde(default)]
    bg: String,
    #[serde(default)]
    preset: usize,
    #[serde(default = "default_grad4")]
    grad4: [[u8; 3]; 4],
    #[serde(default = "default_one")]
    pattern_k: f32,
    #[serde(default = "default_grad")]
    grad: [[u8; 3]; 2],
    #[serde(default)]
    wallpaper: Option<String>,
    #[serde(default = "default_dim")]
    dim: f32,
    #[serde(default)]
    muted_channels: HashSet<i64>,
    #[serde(default)]
    muted_servers: HashSet<i64>,
    #[serde(default)]
    muted_users: HashSet<i64>,
}

fn default_grad() -> [[u8; 3]; 2] {
    [[88, 101, 242], [235, 69, 158]]
}
fn default_grad4() -> [[u8; 3]; 4] {
    [[88, 101, 242], [235, 69, 158], [0, 168, 252], [168, 85, 247]]
}
fn default_one() -> f32 {
    1.0
}
fn default_dim() -> f32 {
    0.55
}

pub static CONFIG_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Folder for config, wallpaper, downloads (Android: app's private files dir).
pub fn data_dir() -> std::path::PathBuf {
    config_path().parent().map(|p| p.to_path_buf()).unwrap_or_else(std::env::temp_dir)
}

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

fn apply_theme(ctx: &egui::Context, cfg: &Config) {
    let mut t = THEMES.iter().find(|(n, _)| *n == cfg.theme).map(|x| x.1).unwrap_or(THEMES[0].1);
    if cfg.theme == "Своя" {
        if let Some([bg, panel, acc, text]) = cfg.custom {
            let bg = c(bg[0], bg[1], bg[2]);
            let panel = c(panel[0], panel[1], panel[2]);
            let text = c(text[0], text[1], text[2]);
            let light = bg.r() as u32 + bg.g() as u32 + bg.b() as u32 > 384;
            let toward = if light { Color32::BLACK } else { Color32::WHITE };
            t = Theme {
                light,
                dark: mix(panel, Color32::BLACK, 0.25),
                side: panel,
                main: bg,
                input: mix(bg, toward, 0.07),
                hover: mix(panel, toward, 0.06),
                selected: mix(panel, toward, 0.12),
                text,
                msg: mix(text, bg, 0.12),
                muted: mix(text, bg, 0.45),
                accent: c(acc[0], acc[1], acc[2]),
            };
        }
    }
    if let Some([r, g, b]) = cfg.accent {
        if cfg.theme != "Своя" {
            t.accent = c(r, g, b);
        }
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
        Self { map: HashMap::new(), tick: 0, cap: 90 }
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
    /// Same as `get` but for a file on this device (wallpaper).
    fn get_local(&mut self, key: &str, path: &str, net: &CmdTx) -> Option<(egui::TextureId, Vec2)> {
        self.tick += 1;
        match self.map.get_mut(key) {
            None => {
                self.map.insert(key.to_string(), Img::Loading);
                let _ = net.send(Cmd::LoadLocal { key: key.to_string(), path: path.into() });
                None
            }
            Some(Img::Ready { frames, size, used, .. }) => {
                *used = u64::MAX; // never evict the wallpaper
                Some((frames[0].0.id(), *size))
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

thread_local! {
    /// user id -> loaded avatar texture (filled by App::sync_avatars)
    static AV_TEX: std::cell::RefCell<HashMap<i64, egui::TextureId>> = Default::default();
    /// users whose avatars were drawn this frame
    static AV_WANT: std::cell::RefCell<HashSet<i64>> = Default::default();
}

fn circle_image(p: &egui::Painter, c: Pos2, r: f32, tex: egui::TextureId) {
    let mut mesh = egui::Mesh::with_texture(tex);
    let n = 40u32;
    mesh.vertices.push(egui::epaint::Vertex { pos: c, uv: Pos2::new(0.5, 0.5), color: Color32::WHITE });
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let (sn, cs) = a.sin_cos();
        mesh.vertices.push(egui::epaint::Vertex { pos: c + Vec2::new(cs, sn) * r, uv: Pos2::new(0.5 + cs * 0.5, 0.5 + sn * 0.5), color: Color32::WHITE });
    }
    for i in 1..=n {
        mesh.add_triangle(0, i, i + 1);
    }
    p.add(mesh);
}

/// Round avatar (picture or first letter), optional online dot and speaking ring.
#[allow(clippy::too_many_arguments)]
fn paint_avatar(p: &egui::Painter, c: Pos2, r: f32, uid: i64, name: &str, online: Option<bool>, speaking: f32, ring_bg: Color32) {
    if speaking > 0.0 {
        p.circle_stroke(c, r + 2.5, egui::Stroke::new(2.5_f32, GREEN.gamma_multiply(speaking)));
    }
    AV_WANT.with(|w| w.borrow_mut().insert(uid));
    match AV_TEX.with(|m| m.borrow().get(&uid).copied()) {
        Some(tex) => {
            circle_image(p, c, r, tex);
            p.circle_stroke(c, r, egui::Stroke::new(1.0_f32, ring_bg.gamma_multiply(0.5)));
        }
        None => {
            p.circle_filled(c, r, name_color(name));
            p.text(c, egui::Align2::CENTER_CENTER, initial(name), egui::FontId::proportional(r * 0.95), Color32::WHITE);
        }
    }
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
    ui.painter().rect_filled(rect.shrink2(Vec2::new(6.0, 1.5)), 12.0, bg);
    (resp.on_hover_cursor(egui::CursorIcon::PointingHand), rect)
}

/// Filled button that brightens smoothly on hover.
fn abutton(ui: &mut egui::Ui, text: &str, fill: Color32, size: Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
    let press = if resp.is_pointer_button_down_on() { 0.97 } else { 1.0 };
    let r = Rect::from_center_size(rect.center(), rect.size() * press);
    let rad = (r.height() / 2.0).min(14.0);
    ui.painter().rect_filled(r, rad, mix(fill, Color32::WHITE, t * 0.12));
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, text, bold(14.5), Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Chat bubble for a text message, sized exactly to its content (time sits on the last line if it fits).
#[allow(clippy::too_many_arguments)]
fn text_bubble(
    ui: &mut egui::Ui,
    text: &str,
    name: &str,
    show_name: bool,
    time: &str,
    max_w: f32,
    fill: Color32,
    radius: egui::CornerRadius,
    text_col: Color32,
    time_col: Color32,
    open_profile: &mut Option<i64>,
    uid: i64,
    grad: Option<egui::TextureId>,
) -> Rect {
    let pad = Vec2::new(12.0, 7.0);
    let wrap = max_w - pad.x * 2.0;
    let size = if mobile() { 16.5 } else { 15.0 };
    let p = ui.painter().clone();
    let g = p.layout(text.to_string(), egui::FontId::proportional(size), text_col, wrap);
    let tg = p.layout_no_wrap(time.to_string(), egui::FontId::proportional(11.0), time_col);
    let ng = show_name.then(|| p.layout_no_wrap(name.to_string(), bold(13.5), name_color(name)));
    let last_w = g.rows.last().map(|r| r.rect.width()).unwrap_or(0.0);
    let inline = last_w + 8.0 + tg.size().x <= wrap;
    let name_h = ng.as_ref().map(|n| n.size().y + 2.0).unwrap_or(0.0);
    let mut w = g.size().x.max(ng.as_ref().map(|n| n.size().x).unwrap_or(0.0));
    w = w.max(if inline { last_w + 8.0 + tg.size().x } else { tg.size().x });
    let h = name_h + g.size().y + if inline { 0.0 } else { tg.size().y + 2.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h) + pad * 2.0, Sense::click());
    match grad {
        Some(tex) => {
            p.add(egui::Shape::Rect(
                egui::epaint::RectShape::filled(rect, radius, Color32::WHITE).with_texture(tex, Rect::from_min_max(Pos2::new(0.5, 0.25), Pos2::new(0.5, 0.75))),
            ));
        }
        None => {
            p.rect_filled(rect, radius, fill);
        }
    }
    let mut y = rect.top() + pad.y;
    if let Some(n) = ng {
        let nr = Rect::from_min_size(Pos2::new(rect.left() + pad.x, y), n.size());
        p.galley(nr.min, n, Color32::WHITE);
        if ui.interact(nr, ui.id().with(("name", uid, rect.top() as i32)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            *open_profile = Some(uid);
        }
        y += name_h;
    }
    let gh = g.size().y;
    p.galley(Pos2::new(rect.left() + pad.x, y), g, text_col);
    let tpos = if inline {
        Pos2::new(rect.right() - pad.x - tg.size().x, y + gh - tg.size().y - 1.0)
    } else {
        Pos2::new(rect.right() - pad.x - tg.size().x, y + gh + 2.0)
    };
    p.galley(tpos, tg, time_col);
    let txt = text.to_string();
    resp.context_menu(|ui| {
        if ui.button("📋 Копировать").clicked() {
            ui.ctx().copy_text(txt.clone());
            ui.close_menu();
        }
    });
    rect
}

/// Loading spinner that redraws at ~25 fps instead of every frame.
fn spin(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    let c = rect.center();
    let r = size * 0.4;
    let start = t * 5.0;
    let pts: Vec<Pos2> = (0..=20).map(|i| {
        let a = start + i as f32 / 20.0 * 4.2;
        c + Vec2::new(a.cos(), a.sin()) * r
    }).collect();
    ui.painter().add(egui::Shape::line(pts, egui::Stroke::new(2.5_f32, th().accent)));
    ui.ctx().request_repaint_after(Duration::from_millis(40));
}

/// Small flat text/icon button.
fn ibutton(ui: &mut egui::Ui, text: &str, color: Color32, size: f32) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(size), color);
    let s = galley.size() + Vec2::splat(12.0);
    let (rect, resp) = ui.allocate_exact_size(s, Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
    if t > 0.0 {
        ui.painter().rect_filled(rect, rect.height() / 2.0, th().hover.gamma_multiply(t));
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
        ui.label(RichText::new(text).small().family(bf()).color(th().muted));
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
    Settings,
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

#[derive(Clone, Copy)]
enum Pick {
    Attach(i64),
    Avatar,
    Wallpaper,
}

enum Modal {
    None,
    Profile(i64),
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
    avatars: HashMap<i64, Option<i64>>,
    profiles: HashMap<i64, Profile>,
    profile_requested: HashSet<i64>,
    bio_edit: Option<String>,
    pick_tx: mpsc::Sender<(Pick, std::path::PathBuf)>,
    pick_rx: mpsc::Receiver<(Pick, std::path::PathBuf)>,
    #[allow(dead_code)]
    picking: Option<Pick>,
    uploading: i32,
    call_started: Option<(i64, Instant)>,
    wall_ver: u32,
    grad_tex: Option<([[u8; 3]; 2], egui::TextureHandle)>,
    wp_pattern: Option<(u32, egui::TextureHandle)>,
    wp_grad: Option<(([[u8; 3]; 4], i32), egui::TextureHandle)>,
    wp_phase: f32,
    wp_target: f32,
    wp_previews: HashMap<usize, egui::TextureHandle>,
    bubble_tex: Option<(Color32, egui::TextureHandle)>,
    msg_h: HashMap<(i64, i32), f32>,
    /// window focused and not minimized: animations allowed
    active: bool,
    last_frame: Instant,
    fps: (u32, f32, Instant),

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
        setup_fonts(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx, &cfg);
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
        let (pick_tx, pick_rx) = mpsc::channel();
        *audio.shared.muted_users.lock().unwrap() = cfg.muted_users.clone();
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
            avatars: HashMap::new(),
            profiles: HashMap::new(),
            profile_requested: HashSet::new(),
            bio_edit: None,
            pick_tx,
            pick_rx,
            picking: None,
            uploading: 0,
            call_started: None,
            wall_ver: 0,
            grad_tex: None,
            wp_pattern: None,
            wp_grad: None,
            wp_phase: 0.0,
            wp_target: 0.0,
            wp_previews: HashMap::new(),
            bubble_tex: None,
            msg_h: HashMap::new(),
            active: true,
            last_frame: Instant::now(),
            fps: (0, 0.0, Instant::now()),
            cfg,
        };
        if start {
            let _ = app.net.send(Cmd::Start { url: app.cfg.url.clone(), token: app.cfg.token.clone() });
        }
        app
    }

    fn set_avatar(&mut self, uid: i64, avatar: Option<i64>) {
        if self.avatars.get(&uid) != Some(&avatar) {
            AV_TEX.with(|m| m.borrow_mut().remove(&uid));
        }
        self.avatars.insert(uid, avatar);
        if let Some(me) = self.me.as_mut() {
            if me.id == uid {
                me.avatar = avatar;
            }
        }
    }

    /// Give the notification center what it needs to decide what to notify about.
    fn sync_notify(&self) {
        let mut dms = HashMap::new();
        if let Some(h) = &self.home {
            for d in &h.dms {
                dms.insert(d.channel_id, (d.user.id, d.user.username.clone()));
            }
        }
        let mut cs = HashMap::new();
        for d in self.servers.values() {
            for c in &d.channels {
                cs.insert(c.id, (d.id, c.name.clone(), d.name.clone()));
            }
        }
        let (mc, ms) = (self.cfg.muted_channels.clone(), self.cfg.muted_servers.clone());
        crate::notify::update(|s| {
            s.dms = dms;
            s.channel_server = cs;
            s.muted_channels = mc;
            s.muted_servers = ms;
        });
    }

    /// Load avatar pictures for users drawn last frame.
    fn sync_avatars(&mut self) {
        let want: Vec<i64> = AV_WANT.with(|w| w.borrow_mut().drain().collect());
        for uid in want {
            match self.avatars.get(&uid).copied().flatten() {
                Some(aid) => {
                    let url = format!("{}/api/attachments/{aid}", self.cfg.url);
                    if let Some((tex, _, _)) = self.images.get(&format!("av:{aid}"), &url, true, FetchMode::Avatar, &self.net, 0) {
                        AV_TEX.with(|m| m.borrow_mut().insert(uid, tex));
                    }
                }
                None => {
                    AV_TEX.with(|m| m.borrow_mut().remove(&uid));
                }
            }
        }
    }

    fn pick(&mut self, p: Pick) {
        #[cfg(target_os = "android")]
        {
            self.picking = Some(p);
            crate::platform::pick_file(!matches!(p, Pick::Attach(_)));
        }
        #[cfg(not(target_os = "android"))]
        {
            let tx = self.pick_tx.clone();
            std::thread::spawn(move || {
                let mut d = rfd::FileDialog::new();
                if !matches!(p, Pick::Attach(_)) {
                    d = d.add_filter("Картинки", &["png", "jpg", "jpeg", "webp", "bmp"]);
                }
                if let Some(path) = d.pick_file() {
                    let _ = tx.send((p, path));
                }
            });
        }
    }

    fn poll_picks(&mut self) {
        #[cfg(target_os = "android")]
        if let Some(p) = self.picking {
            if let Some(path) = crate::platform::take_picked() {
                self.picking = None;
                let _ = self.pick_tx.send((p, path));
            }
        }
        while let Ok((p, path)) = self.pick_rx.try_recv() {
            match p {
                Pick::Attach(ch) => {
                    let _ = self.net.send(Cmd::UploadFile { channel_id: ch, path });
                }
                Pick::Avatar => {
                    let _ = self.net.send(Cmd::SetAvatar(path));
                }
                Pick::Wallpaper => {
                    let ext = path.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_else(|| "jpg".into());
                    let dst = data_dir().join(format!("wallpaper.{ext}"));
                    let _ = std::fs::create_dir_all(data_dir());
                    if std::fs::copy(&path, &dst).is_ok() {
                        self.cfg.wallpaper = Some(dst.to_string_lossy().to_string());
                        self.cfg.bg = "wallpaper".into();
                        self.wall_ver += 1;
                        save_config(&self.cfg);
                    } else {
                        self.toast("не удалось сохранить обои", false);
                    }
                }
            }
        }
    }

    /// Pattern tile size in points (on screen).
    const TILE: f32 = 380.0;

    fn pattern_tex(&mut self, ctx: &egui::Context) -> egui::TextureId {
        // render the tile at the real screen resolution (crisp on phones), max 2048px
        let px = ((Self::TILE * ctx.pixels_per_point()).round() as u32).clamp(256, 2048);
        if self.wp_pattern.as_ref().map(|x| x.0) != Some(px) {
            let img = crate::wallpaper::pattern_image(px);
            let opts = egui::TextureOptions {
                wrap_mode: egui::TextureWrapMode::Repeat,
                mipmap_mode: Some(egui::TextureFilter::Linear),
                ..egui::TextureOptions::LINEAR
            };
            self.wp_pattern = Some((px, ctx.load_texture("wp_pattern", img, opts)));
        }
        self.wp_pattern.as_ref().unwrap().1.id()
    }

    /// Vertical gradient for own bubbles (lighter at top), like Telegram.
    fn bubble_grad(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let acc = th().accent;
        if self.bubble_tex.as_ref().map(|x| x.0) != Some(acc) {
            let img = egui::ColorImage { size: [1, 2], pixels: vec![mix(acc, Color32::WHITE, 0.16), mix(acc, Color32::BLACK, 0.12)] };
            self.bubble_tex = Some((acc, ctx.load_texture("bubble_grad", img, egui::TextureOptions::LINEAR)));
        }
        self.bubble_tex.as_ref().unwrap().1.id()
    }

    /// Chat background (rounded card): built-in wallpaper, own gradient, own picture or plain.
    fn paint_bg(&mut self, ui: &egui::Ui, rect: Rect, radius: f32) {
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        let r = egui::CornerRadius::same(radius as u8);
        let textured = |tex: egui::TextureId, uv: Rect, tint: Color32| egui::Shape::Rect(egui::epaint::RectShape::filled(rect, r, tint).with_texture(tex, uv));
        let (colors, light, alpha) = match self.cfg.bg.as_str() {
            "plain" => {
                p.rect_filled(rect, r, th().main);
                return;
            }
            "wallpaper" => {
                let path = self.cfg.wallpaper.clone().unwrap_or_default();
                let key = format!("wall:{}:{}", self.wall_ver, path);
                match self.images.get_local(&key, &path, &self.net) {
                    Some((tex, size)) => {
                        let ra = rect.width() / rect.height().max(1.0);
                        let ia = size.x / size.y.max(1.0);
                        let uv = if ia > ra {
                            let w = ra / ia;
                            Rect::from_min_max(Pos2::new(0.5 - w / 2.0, 0.0), Pos2::new(0.5 + w / 2.0, 1.0))
                        } else {
                            let h = ia / ra;
                            Rect::from_min_max(Pos2::new(0.0, 0.5 - h / 2.0), Pos2::new(1.0, 0.5 + h / 2.0))
                        };
                        p.add(textured(tex, uv, Color32::WHITE));
                        p.rect_filled(rect, r, th().main.gamma_multiply(self.cfg.dim));
                    }
                    None => {
                        p.rect_filled(rect, r, th().main);
                    }
                }
                return;
            }
            "gradient" => {
                let l: u32 = self.cfg.grad4.iter().map(|c| c[0] as u32 + c[1] as u32 + c[2] as u32).sum();
                (self.cfg.grad4, l < 4 * 384, 0.09)
            }
            _ => {
                let pr = &crate::wallpaper::PRESETS[self.cfg.preset.min(crate::wallpaper::PRESETS.len() - 1)];
                let dark = !th().light;
                // follow the theme: night version for dark themes, day version for light ones
                (crate::wallpaper::adapt(pr.colors, dark), dark, if dark { pr.alpha * 0.9 + 0.02 } else { pr.alpha + 0.01 })
            }
        };
        // animated 4-color gradient
        let q = (self.wp_phase * 400.0) as i32;
        if self.wp_grad.as_ref().map(|x| x.0) != Some((colors, q)) {
            let img = crate::wallpaper::gradient_image(colors, self.wp_phase, GRAD_N);
            match self.wp_grad.as_mut() {
                Some((k, tex)) => {
                    tex.set(img, egui::TextureOptions::LINEAR);
                    *k = (colors, q);
                }
                None => self.wp_grad = Some(((colors, q), ctx.load_texture("wp_grad", img, egui::TextureOptions::LINEAR))),
            }
        }
        let gtex = self.wp_grad.as_ref().unwrap().1.id();
        let inset = 0.5 / GRAD_N as f32;
        p.add(textured(gtex, Rect::from_min_max(egui::pos2(inset, inset), egui::pos2(1.0 - inset, 1.0 - inset)), Color32::WHITE));
        // doodle pattern on top
        let k = (alpha * self.cfg.pattern_k).clamp(0.0, 0.5);
        if k > 0.001 {
            let ptex = self.pattern_tex(&ctx);
            let uv = Rect::from_min_size(Pos2::ZERO, rect.size() / Self::TILE);
            let tint = if light { Color32::from_white_alpha((255.0 * k) as u8) } else { Color32::from_black_alpha((255.0 * k * 1.2).min(255.0) as u8) };
            p.add(textured(ptex, uv, tint));
        }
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
            MScreen::Settings => {
                if self.mic_test {
                    self.set_mic_test(false);
                }
                save_config(&self.cfg);
                MScreen::Root
            }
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
                        self.avatars.insert(m.id, m.avatar);
                    }
                    self.servers.insert(d.id, d);
                    self.sync_notify();
                }
                Ev::ServerGone(id) => self.drop_server(id),
                Ev::Search(v) => {
                    for u in &v {
                        self.avatars.insert(u.id, u.avatar);
                    }
                    self.fresults = v
                }
                Ev::UserProfile(p) => {
                    self.set_avatar(p.id, p.avatar);
                    if p.id == self.my_id() && self.bio_edit.is_none() {
                        self.bio_edit = Some(p.bio.clone());
                    }
                    self.profiles.insert(p.id, p);
                }
                Ev::Uploading(d) => self.uploading = (self.uploading + d).max(0),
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
                    for m in &msgs {
                        self.avatars.insert(m.user_id, m.avatar);
                    }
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
            self.avatars.insert(u.id, u.avatar);
        }
        self.avatars.insert(h.user.id, h.user.avatar);
        if self.profile_requested.insert(h.user.id) {
            let _ = self.net.send(Cmd::GetUser(h.user.id));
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
        self.sync_notify();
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
            MScreen::Root | MScreen::Settings => false,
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
                    self.avatars.insert(u.id, u.avatar);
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
                self.avatars.insert(message.user_id, message.avatar);
                let ch = message.channel_id;
                let mine = message.user_id == self.my_id();
                if self.current_chat() != Some(ch) && !mine {
                    *self.unread.entry(ch).or_default() += 1;
                }
                if self.current_chat() == Some(ch) {
                    self.wp_target += 0.125; // gradient flows on every new message, like Telegram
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
            ServerEv::Profile { user } => {
                self.names.insert(user.id, user.username.clone());
                self.set_avatar(user.id, user.avatar);
                self.profiles.insert(user.id, user);
            }
            ServerEv::CallDeclined { channel_id, user_id } => {
                if self.my_voice == Some(channel_id) {
                    self.leave_voice();
                    let n = self.name_of(user_id);
                    self.toast(format!("{n} отклонил звонок"), false);
                }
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
    fn paste_image(&self, _ch: i64) {}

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
            // soft colored blobs behind the card
            let r = ui.max_rect();
            let tt = self.started.elapsed().as_secs_f32();
            if tt < 20.0 && self.active {
                ctx.request_repaint_after(Duration::from_millis(40));
            }
            let p = ui.painter();
            for (i, col) in [th().accent, c(235, 69, 158), c(0, 168, 252)].iter().enumerate() {
                let fi = i as f32;
                let cx = r.center().x + (tt * 0.25 + fi * 2.1).sin() * r.width() * 0.3;
                let cy = r.center().y + (tt * 0.2 + fi * 1.3).cos() * r.height() * 0.3;
                for k in 0..24 {
                    let rad = 300.0 - k as f32 * 11.0;
                    p.circle_filled(Pos2::new(cx, cy), rad, col.gamma_multiply(0.012 * a));
                }
            }
            ui.multiply_opacity(a);
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    let top = if mobile() { 40.0 } else { (ui.available_height() / 2.0 - 220.0).max(30.0) };
                    ui.add_space(top + (1.0 - a) * 30.0);
                    let w = (ui.available_width() - 96.0).clamp(220.0, 380.0);
                    egui::Frame::default()
                        .fill(th().main.gamma_multiply(0.94))
                        .inner_margin(28.0)
                        .corner_radius(26.0)
                        .shadow(egui::Shadow { offset: [0, 12], blur: 40, spread: 0, color: Color32::from_black_alpha(120) })
                        .show(ui, |ui| {
                        ui.set_width(w);
                        ui.vertical_centered(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
                            ui.painter().rect_filled(r, 18.0, th().accent);
                            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "K", egui::FontId::proportional(36.0), Color32::WHITE);
                            ui.add_space(8.0);
                            ui.label(RichText::new("KENTCORD").size(24.0).family(bf()).color(th().text));
                            ui.label(RichText::new(if self.l_register { "Создай аккаунт" } else { "С возвращением!" }).color(th().muted));
                        });
                        ui.add_space(14.0);
                        let mut st = fstyle();
                        st.bg = th().dark;
                        let mut enter = false;
                        let ime = &mut self.ime;
                        let mut field = |ui: &mut egui::Ui, id: &str, label: &str, val: &mut String, pass: bool| {
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.label(RichText::new(label).small().family(bf()).color(th().muted));
                                enter |= ime.field(ui, id, val, "", pass, w, &st);
                            });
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
                                    spin(ui, 18.0);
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
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.outer_margin(egui::Margin { left: 0, right: 8, top: 8, bottom: 8 }))
                    .show(ctx, |ui| {
                        let card = ui.max_rect();
                        self.paint_bg(ui, card, 18.0);
                        egui::TopBottomPanel::top("friends_header")
                            .show_separator_line(false)
                            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(18, 12)))
                            .show_inside(ui, |ui| self.friends_tabs(ui));
                        egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 4))).show_inside(ui, |ui| {
                            ui.multiply_opacity(a);
                            ui.add_space((1.0 - a) * 12.0);
                            self.friends_body(ui);
                        });
                    });
            }
            _ => match self.current_chat() {
                Some(ch) => self.chat_ui(ctx, ch),
                None => {
                    egui::CentralPanel::default().frame(egui::Frame::default().fill(th().main)).show(ctx, |ui| {
                        ui.centered_and_justified(|ui| spin(ui, 24.0));
                    });
                }
            },
        }
    }

    fn rail(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("rail")
            .exact_width(72.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 10)))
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
            .exact_width(248.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::default().fill(th().side).corner_radius(18.0).outer_margin(egui::Margin { left: 0, right: 8, top: 8, bottom: 8 }))
            .show(ctx, |ui| {
                egui::TopBottomPanel::bottom("me_panel")
                    .show_separator_line(false)
                    .frame(egui::Frame::default().fill(th().dark.gamma_multiply(0.7)).corner_radius(14.0).outer_margin(6.0).inner_margin(8.0))
                    .show_inside(ui, |ui| self.me_panel(ui));
                match self.nav {
                    Nav::Server(s) => self.server_sidebar(ui, s),
                    _ => self.home_sidebar(ui),
                }
            });
    }

    fn home_sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Frame::default().inner_margin(egui::Margin::symmetric(14, 14)).show(ui, |ui| {
            ui.label(RichText::new("Личные сообщения").family(bf()).size(16.0).color(th().text));
        });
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
            paint_avatar(p, ac, r, d.user.id, &d.user.username, Some(self.online.contains(&d.user.id)), 0.0, if sel { th().selected } else { th().side });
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
                if self.active {
                    ui.ctx().request_repaint_after(Duration::from_millis(80));
                }
            }
            if resp.clicked() {
                self.open_dm_channel(d.channel_id);
            }
        }
    }

    fn server_sidebar(&mut self, ui: &mut egui::Ui, s: i64) {
        let Some(d) = self.servers.get(&s).cloned() else {
            ui.centered_and_justified(|ui| spin(ui, 24.0));
            return;
        };
        egui::Frame::default().inner_margin(egui::Margin::symmetric(14, 12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&d.name).family(bf()).size(16.0).color(th().text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ibutton(ui, "⚙", th().muted, 16.0).on_hover_text("настройки сервера").clicked() {
                        self.modal = Modal::ServerSettings(s);
                    }
                });
            });
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.channel_list(ui, &d, 32.0));
    }

    fn channel_list(&mut self, ui: &mut egui::Ui, d: &ServerDetail, h: f32) {
        let t = self.started.elapsed().as_secs_f32();
        let mut any_speaking = false;
        for kind in ["text", "voice"] {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(if kind == "text" { "ТЕКСТОВЫЕ КАНАЛЫ" } else { "ГОЛОСОВЫЕ КАНАЛЫ" }).small().family(bf()).color(th().muted));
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
                            let (r, vresp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), if mobile() { 34.0 } else { 26.0 }), Sense::click());
                            if vresp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                self.modal = Modal::Profile(u);
                            }
                            let silenced = self.cfg.muted_users.contains(&u);
                            let ac = r.left_center() + Vec2::new(42.0, 0.0);
                            let sp = if talking { 0.65 + 0.35 * (t * 7.0).sin() } else { 0.0 };
                            paint_avatar(ui.painter(), ac, 10.0, u, &name, None, sp, th().side);
                            ui.painter().text(
                                ac + Vec2::new(18.0, 0.0),
                                egui::Align2::LEFT_CENTER,
                                if silenced { format!("{name}  🔇") } else { name.clone() },
                                egui::FontId::proportional(if mobile() { 15.0 } else { 14.0 }),
                                if talking { th().text } else { th().muted },
                            );
                        }
                    }
                }
            }
        }
        if any_speaking && self.active {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
    }

    fn members_panel(&mut self, ctx: &egui::Context, s: i64) {
        let Some(d) = self.servers.get(&s).cloned() else { return };
        egui::SidePanel::right("members")
            .exact_width(230.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::default().fill(th().side).corner_radius(18.0).outer_margin(egui::Margin { left: 0, right: 8, top: 8, bottom: 8 }).inner_margin(egui::Margin::symmetric(8, 12)))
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
                            paint_avatar(ui.painter(), ac, 15.0, m.id, &m.username, Some(online), 0.0, th().side);
                            let label = if m.id == d.owner_id { format!("{}  · владелец", m.username) } else { m.username.clone() };
                            let col = if online { name_color(&m.username) } else { th().muted };
                            ui.painter().text(ac + Vec2::new(24.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(15.0), col);
                            if resp.clicked() {
                                self.open_profile(m.id);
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
                    ui.label(RichText::new("Голос подключён").color(GREEN).family(bf()).small());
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
            let (r, aresp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
            paint_avatar(ui.painter(), r.center(), 15.0, self.my_id(), &me, Some(self.ws_ok), 0.0, th().dark);
            if aresp.on_hover_text("мой профиль").clicked() {
                let id = self.my_id();
                self.open_profile(id);
            }
            ui.label(RichText::new(&me).family(bf()).color(th().text));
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
                ui.label(RichText::new("👥  Друзья").family(bf()).size(16.0).color(th().text));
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
            ui.centered_and_justified(|ui| spin(ui, 24.0));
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
                    self.user_line(ui, rect, u, if mobile() { "заявка" } else { "Хочет добавить тебя в друзья" });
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
                ui.label(RichText::new("ДОБАВИТЬ В ДРУЗЬЯ").family(bf()).color(th().text));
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
        paint_avatar(p, ac, 18.0, u.id, &u.username, Some(self.online.contains(&u.id)), 0.0, th().main);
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
        if ibutton(&mut ui2, "💬", th().text, 17.0).on_hover_text("написать").clicked() {
            let _ = self.net.send(Cmd::OpenDm { user_id: f.id, call: false });
        }
        if resp.clicked() {
            self.open_profile(f.id);
        }
    }

    // ================= CHAT =================
    fn chat_ui(&mut self, ctx: &egui::Context, ch: i64) {
        let now_ms = self.started.elapsed().as_millis() as u64;
        let a = self.anim_in(ctx);
        let mut animating = false;
        let mut gif_anim = false;
        if !self.messages.contains_key(&ch) && !self.loading.contains(&ch) && self.ws_ok {
            self.loading.insert(ch);
            let _ = self.net.send(Cmd::LoadMessages { channel_id: ch, before: None });
        }
        self.unread.remove(&ch);
        let meta = self.chat_meta(ch);
        let title = if meta.dm_user.is_some() { meta.title.clone() } else { format!("# {}", meta.title) };
        let hint = if meta.dm_user.is_some() { format!("Написать @{}", meta.title) } else { format!("Написать в #{}", meta.title) };

        if mobile() {
            self.mobile_voice_bar(ctx);
        }
        let mut open_full = None;
        let mut open_profile: Option<i64> = None;
        let mut open_file: Option<(i64, String, String)> = None;
        let mut load_older = None;
        let gap = if mobile() { 0 } else { 8 };
        let card_r = if mobile() { 0.0 } else { 18.0 };
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.outer_margin(egui::Margin { left: 0, right: gap, top: gap, bottom: gap }))
            .show(ctx, |ui| {
        let card = ui.max_rect();
        self.paint_bg(ui, card, card_r);
        // header
        egui::TopBottomPanel::top("chat_header")
            .exact_height(if mobile() { 58.0 } else { 54.0 })
            .show_separator_line(false)
            .frame(egui::Frame::default().fill(th().main.gamma_multiply(0.92)).corner_radius(egui::CornerRadius { nw: card_r as u8, ne: card_r as u8, sw: 0, se: 0 }).inner_margin(egui::Margin::symmetric(if mobile() { 6 } else { 18 }, 0)))
            .show_inside(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    if mobile() && ibutton(ui, "⬅", th().text, 22.0).clicked() {
                        self.mobile_back();
                    }
                    if let Some(u) = &meta.dm_user {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                        paint_avatar(ui.painter(), r.center(), 13.0, u.id, &u.username, Some(self.online.contains(&u.id)), 0.0, th().main);
                    }
                    ui.label(RichText::new(&title).family(bf()).size(if mobile() { 18.0 } else { 16.0 }).color(th().text));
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
                                if let Some((c, t)) = self.call_started {
                                    if c == ch {
                                        let secs = t.elapsed().as_secs();
                                        ui.label(RichText::new(format!("🔊 {:02}:{:02}", secs / 60, secs % 60)).color(GREEN).family(bf()));
                                        ui.ctx().request_repaint_after(Duration::from_millis(500));
                                    }
                                }
                            } else if ibutton(ui, "📞", GREEN, 20.0).on_hover_text("позвонить").clicked() {
                                self.join_voice(ch);
                            }
                        }
                        let muted = self.cfg.muted_channels.contains(&ch);
                        if ibutton(ui, if muted { "🔕" } else { "🔔" }, if muted { RED } else { th().muted }, 17.0)
                            .on_hover_text(if muted { "уведомления выключены" } else { "заглушить уведомления" })
                            .clicked()
                        {
                            if muted {
                                self.cfg.muted_channels.remove(&ch);
                            } else {
                                self.cfg.muted_channels.insert(ch);
                            }
                            save_config(&self.cfg);
                            self.sync_notify();
                            self.toast(if muted { "Уведомления включены" } else { "Уведомления заглушены" }, true);
                        }
                    });
                });
            });

        // input
        egui::TopBottomPanel::bottom("chat_input_panel")
            .show_separator_line(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 6, bottom: 12 }))
            .show_inside(ui, |ui| {
                if self.uploading > 0 {
                    ui.horizontal(|ui| {
                        spin(ui, 18.0);
                        ui.label(RichText::new("Загружаю файл…").small().color(th().muted));
                    });
                }
                if mobile() {
                    ui.horizontal(|ui| {
                        if ibutton(ui, "➕", th().text, 20.0).clicked() {
                            self.pick(Pick::Attach(ch));
                        }
                        let w = ui.available_width() - 100.0;
                        let mut st = fstyle();
                        st.bg = th().input;
                        let enter = self.ime.field(ui, "chat", &mut self.input, &hint, false, w, &st);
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
                egui::Frame::default()
                    .fill(th().input)
                    .corner_radius(24.0)
                    .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(60) })
                    .inner_margin(egui::Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ibutton(ui, "➕", th().muted, 16.0).on_hover_text("фото, видео или файл (до 10 МБ); скрин — Ctrl+V").clicked() {
                            self.pick(Pick::Attach(ch));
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
        let own_grad_tex = self.bubble_grad(&ctx);
        egui::CentralPanel::default().frame(egui::Frame::NONE).show_inside(ui, |ui| {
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
                        ui.vertical_centered(|ui| spin(ui, 24.0));
                        return;
                    };
                    if msgs.is_empty() {
                        ui.add_space(30.0);
                        ui.vertical_centered(|ui| {
                            if let Some(u) = &meta.dm_user {
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(80.0), Sense::hover());
                                paint_avatar(ui.painter(), r.center(), 38.0, u.id, &u.username, None, 0.0, th().main);
                                ui.label(RichText::new(&u.username).size(22.0).family(bf()).color(th().text));
                                ui.label(RichText::new(format!("Это начало вашей переписки с {}", u.username)).color(th().muted));
                            } else {
                                ui.label(RichText::new(format!("Добро пожаловать в #{}!", meta.title)).size(20.0).family(bf()).color(th().text));
                                ui.label(RichText::new("Это начало канала.").color(th().muted));
                            }
                        });
                    }
                    let mut prev: Option<&Msg> = None;
                    let me_id = self.my_id();
                    let own_grad = Some(own_grad_tex);
                    let pad = if mobile() { 8.0 } else { 18.0 };
                    let av = if mobile() { 34.0 } else { 38.0 };
                    let bubble_max = (ui.available_width() * if mobile() { 0.8 } else { 0.66 }).max(200.0);
                    let clip = ui.clip_rect().expand(300.0);
                    let wkey = ui.available_width().round() as i32;
                    for (idx, m) in msgs.iter().enumerate() {
                        let grouped = prev.is_some_and(|p| p.user_id == m.user_id && m.ts - p.ts < 300);
                        // off-screen: reserve the remembered height instead of laying the message out
                        let y0 = ui.cursor().top();
                        if let Some(&h) = self.msg_h.get(&(m.id, wkey)) {
                            if (y0 + h < clip.top() || y0 > clip.bottom()) && !self.arrived.contains_key(&m.id) {
                                ui.add_space(h);
                                prev = Some(m);
                                continue;
                            }
                        }
                        let last_in_group = msgs.get(idx + 1).is_none_or(|n| n.user_id != m.user_id || n.ts - m.ts >= 300);
                        let mine = m.user_id == me_id;
                        let appear = self.arrived.get(&m.id).map(|t| ease(t.elapsed().as_secs_f32() / 0.28)).unwrap_or(1.0);
                        if appear < 1.0 {
                            animating = true;
                        }
                        if !grouped {
                            ui.add_space(8.0);
                        }
                        ui.scope(|ui| {
                            ui.multiply_opacity(appear);
                            ui.add_space((1.0 - appear) * 12.0);
                            let layout = if mine { egui::Layout::right_to_left(egui::Align::Min) } else { egui::Layout::left_to_right(egui::Align::Min) };
                            ui.with_layout(layout, |ui| {
                                ui.add_space(pad);
                                // reserve a column for the avatar; it's drawn at the bubble's bottom afterwards
                                let av_x = if !mine {
                                    let (rect, _) = ui.allocate_exact_size(Vec2::new(av, 1.0), Sense::hover());
                                    ui.add_space(6.0);
                                    Some(rect.center().x)
                                } else {
                                    None
                                };
                                let r_big = 18u8;
                                let r_small = 6u8;
                                let radius = if mine {
                                    egui::CornerRadius { nw: r_big, ne: if grouped { r_small } else { r_big }, sw: r_big, se: if last_in_group { r_small } else { r_small } }
                                } else {
                                    egui::CornerRadius { nw: if grouped { r_small } else { r_big }, ne: r_big, sw: if last_in_group { r_small } else { r_small }, se: r_big }
                                };
                                let is_media = matches!(m.kind.as_str(), "gif" | "image");
                                let fill = if is_media {
                                    Color32::TRANSPARENT
                                } else if mine {
                                    th().accent
                                } else {
                                    th().side.gamma_multiply(0.96)
                                };
                                let text_col = if mine { Color32::WHITE } else { th().msg };
                                let time_col = if mine { Color32::from_white_alpha(170) } else { th().muted };
                                let margin = if is_media { egui::Margin::same(0) } else { egui::Margin::symmetric(12, 7) };
                                let show_name = !grouped && !mine && meta.dm_user.is_none();
                                let bubble_rect = if m.kind == "text" {
                                    text_bubble(ui, &m.content, &m.username, show_name, &short_time(m.ts), bubble_max, fill, radius, text_col, time_col, &mut open_profile, m.user_id, own_grad.filter(|_| mine))
                                } else {
                                egui::Frame::default().fill(fill).corner_radius(radius).inner_margin(margin).show(ui, |ui| {
                                    ui.set_max_width(bubble_max);
                                    ui.with_layout(egui::Layout::top_down(if mine { egui::Align::Max } else { egui::Align::Min }), |ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        if !grouped && !mine && meta.dm_user.is_none() {
                                            if ui
                                                .add(egui::Label::new(RichText::new(&m.username).family(bf()).size(13.5).color(name_color(&m.username))).sense(Sense::click()))
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                open_profile = Some(m.user_id);
                                            }
                                        }
                                        let max_w = bubble_max;
                                        match m.kind.as_str() {
                                            "gif" => {
                                                let key = format!("gif:{}", m.content);
                                                match self.images.get(&key, &m.content, false, FetchMode::Gif, &self.net, now_ms) {
                                                    Some((tex, size, anim)) => {
                                                        gif_anim |= anim;
                                                        let s = if size.x > max_w { size * (max_w / size.x) } else { size };
                                                        ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(tex, s)).corner_radius(14.0));
                                                    }
                                                    None if self.images.failed(&key) => {
                                                        ui.label(RichText::new("[гифка не загрузилась]").color(th().muted));
                                                    }
                                                    None => {
                                                        ui.allocate_ui(egui::vec2(200.0f32.min(max_w), 120.0), |ui| ui.centered_and_justified(|ui| spin(ui, 22.0)));
                                                    }
                                                }
                                            }
                                            "file" => match m.attachment_id {
                                                Some(aid) => {
                                                    let name = m.file_name.clone().unwrap_or_else(|| "файл".into());
                                                    let mime = m.mime.clone().unwrap_or_default();
                                                    let icon = if mime.starts_with("video/") {
                                                        "🎬"
                                                    } else if mime.starts_with("audio/") {
                                                        "🎵"
                                                    } else if mime.starts_with("image/") {
                                                        "🖼"
                                                    } else {
                                                        "📄"
                                                    };
                                                    let size = m.file_size.unwrap_or(0) as f64;
                                                    let size_s = if size > 1048576.0 { format!("{:.1} МБ", size / 1048576.0) } else { format!("{:.0} КБ", (size / 1024.0).max(1.0)) };
                                                    ui.horizontal(|ui| {
                                                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::click());
                                                        let hv = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
                                                        let bg = if mine { Color32::from_white_alpha((40.0 + 30.0 * hv) as u8) } else { mix(th().accent, Color32::WHITE, hv * 0.15) };
                                                        ui.painter().circle_filled(r.center(), 21.0, bg);
                                                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, icon, egui::FontId::proportional(19.0), Color32::WHITE);
                                                        if resp.on_hover_text("скачать и открыть").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                                            open_file = Some((aid, name.clone(), mime.clone()));
                                                        }
                                                        ui.vertical(|ui| {
                                                            ui.set_max_width((max_w - 70.0).max(80.0));
                                                            ui.add(egui::Label::new(RichText::new(&name).family(bf()).color(text_col)).truncate());
                                                            ui.label(RichText::new(size_s).small().color(time_col));
                                                        });
                                                    });
                                                }
                                                None => {
                                                    ui.label(RichText::new("[файл удалён — место на сервере кончилось]").color(time_col));
                                                }
                                            },
                                            "image" => {
                                                if let Some(aid) = m.attachment_id {
                                                    let key = format!("img:{aid}");
                                                    let url = format!("{}/api/attachments/{aid}", self.cfg.url);
                                                    match self.images.get(&key, &url, true, FetchMode::Thumb, &self.net, now_ms) {
                                                        Some((tex, size, _)) => {
                                                            let s = if size.x > max_w { size * (max_w / size.x) } else { size };
                                                            let r = ui
                                                                .add(egui::Image::from_texture(egui::load::SizedTexture::new(tex, s)).corner_radius(14.0).sense(Sense::click()))
                                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                                .on_hover_text("открыть оригинал");
                                                            if r.clicked() {
                                                                open_full = Some(aid);
                                                            }
                                                        }
                                                        None if self.images.failed(&key) => {
                                                            ui.label(RichText::new("[фото не загрузилось]").color(th().muted));
                                                        }
                                                        None => {
                                                            ui.allocate_ui(egui::vec2(260.0f32.min(max_w), 150.0), |ui| ui.centered_and_justified(|ui| spin(ui, 22.0)));
                                                        }
                                                    }
                                                }
                                            }
                                            _ => {
                                                // text + time on the same line when it fits (Telegram-style)
                                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Max).with_main_wrap(true), |ui| {
                                                    ui.spacing_mut().item_spacing.x = 8.0;
                                                    ui.add(egui::Label::new(RichText::new(&m.content).size(if mobile() { 16.5 } else { 15.0 }).color(text_col)).wrap().selectable(!mobile()));
                                                    ui.add(egui::Label::new(RichText::new(short_time(m.ts)).size(11.0).color(time_col)).selectable(false));
                                                });
                                            }
                                        }
                                        if m.kind != "text" && (!is_media || last_in_group) {
                                            ui.label(RichText::new(short_time(m.ts)).size(11.0).color(if is_media { th().muted } else { time_col }));
                                        }
                                    });
                                }).response.rect
                                };
                                if let (Some(x), true) = (av_x, last_in_group) {
                                    let c = Pos2::new(x, bubble_rect.bottom() - av / 2.0);
                                    paint_avatar(ui.painter(), c, av / 2.0 - 1.0, m.user_id, &m.username, None, 0.0, th().main);
                                    let r = ui.interact(Rect::from_center_size(c, Vec2::splat(av)), ui.id().with(("av", m.id)), Sense::click());
                                    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                        open_profile = Some(m.user_id);
                                    }
                                }
                            });
                        });
                        ui.add_space(3.0);
                        let h = ui.cursor().top() - y0;
                        if self.msg_h.len() > 4000 {
                            self.msg_h.clear();
                        }
                        self.msg_h.insert((m.id, wkey), h);
                        prev = Some(m);
                    }
                    ui.add_space(8.0);
                });
        });
            });
        if let Some(aid) = open_full {
            let _ = self.net.send(Cmd::OpenFile { attachment_id: aid, name: format!("kentcord_{aid}.jpg"), mime: "image/jpeg".into() });
        }
        if let Some(uid) = open_profile {
            self.open_profile(uid);
        }
        if let Some((aid, name, mime)) = open_file {
            let _ = self.net.send(Cmd::OpenFile { attachment_id: aid, name, mime });
        }
        if let Some(before) = load_older {
            if !self.loading.contains(&ch) {
                self.loading.insert(ch);
                let _ = self.net.send(Cmd::LoadMessages { channel_id: ch, before: Some(before) });
            }
        }
        if animating {
            ctx.request_repaint_after(Duration::from_millis(16)); // short message pop-in
        } else if gif_anim && self.active {
            ctx.request_repaint_after(Duration::from_millis(70)); // visible GIFs play at ~14 fps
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
                                    ui.allocate_ui(egui::vec2(100.0, 80.0), |ui| ui.centered_and_justified(|ui| spin(ui, 22.0)));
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
            MScreen::Settings => {
                self.mobile_top_bar(ctx, "Настроечки", true, None);
                self.mobile_voice_bar(ctx);
                let a = self.anim_in(ctx);
                egui::CentralPanel::default().frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin::symmetric(14, 8))).show(ctx, |ui| {
                    ui.multiply_opacity(a);
                    ui.add_space((1.0 - a) * 14.0);
                    if self.devices.0.is_empty() && self.devices.1.is_empty() {
                        self.devices = audio::list_devices();
                    }
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.settings_body(ui, ctx));
                });
            }
            MScreen::Root => self.mobile_root(ctx),
        }
    }

    fn mobile_top_bar(&mut self, ctx: &egui::Context, title: &str, back: bool, action: Option<&str>) -> bool {
        let mut act = false;
        egui::TopBottomPanel::top("m_top")
            .exact_height(60.0)
            .show_separator_line(false)
            .frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin::symmetric(10, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if back && ibutton(ui, "⬅", th().text, 22.0).clicked() {
                        self.mobile_back();
                    }
                    if !back {
                        ui.add_space(8.0);
                    }
                    ui.label(RichText::new(title).family(bf()).size(22.0).color(th().text));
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
            .exact_height(60.0)
            .show_separator_line(false)
            .frame(egui::Frame::default().fill(GREEN.gamma_multiply(0.16)).corner_radius(18.0).outer_margin(egui::Margin::symmetric(10, 4)).inner_margin(egui::Margin::symmetric(14, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("В голосе").color(GREEN).family(bf()).small());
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
            Tab::Me => ("Профиль", Some("⚙")),
        };
        if self.mobile_top_bar(ctx, title, false, action) {
            match self.tab {
                Tab::Servers => self.modal = Modal::CreateServer(String::new()),
                Tab::Me => {
                    self.mstack = MScreen::Settings;
                    self.touch_nav();
                }
                _ => {}
            }
        }
        // bottom navigation
        egui::TopBottomPanel::bottom("m_nav")
            .exact_height(84.0)
            .show_separator_line(false)
            .frame(egui::Frame::default().fill(th().main).inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 14 }))
            .show(ctx, |ui| {
                let bar = ui.max_rect();
                let sh = egui::Shadow { offset: [0, 6], blur: 22, spread: 0, color: Color32::from_black_alpha(90) };
                ui.painter().add(sh.as_shape(bar, egui::CornerRadius::same(26)));
                ui.painter().rect_filled(bar, 26.0, th().side);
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
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 66.0), Sense::click());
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
                        egui::Frame::default().inner_margin(egui::Margin::symmetric(12, 0)).show(ui, |ui| {
                            self.profile_editor(ui);
                            ui.add_space(14.0);
                            let (resp, rect) = row(ui, 56.0, false);
                            let p = ui.painter();
                            p.text(rect.left_center() + Vec2::new(20.0, 0.0), egui::Align2::LEFT_CENTER, "⚙", egui::FontId::proportional(22.0), th().text);
                            p.text(rect.left_center() + Vec2::new(56.0, 0.0), egui::Align2::LEFT_CENTER, "Настроечки", egui::FontId::proportional(17.0), th().text);
                            p.text(rect.right_center() - Vec2::new(20.0, 0.0), egui::Align2::RIGHT_CENTER, "›", egui::FontId::proportional(24.0), th().muted);
                            if resp.clicked() {
                                self.mstack = MScreen::Settings;
                                self.touch_nav();
                            }
                            let (resp, rect) = row(ui, 56.0, false);
                            ui.painter().text(rect.left_center() + Vec2::new(20.0, 0.0), egui::Align2::LEFT_CENTER, "🚪", egui::FontId::proportional(20.0), RED);
                            ui.painter().text(rect.left_center() + Vec2::new(56.0, 0.0), egui::Align2::LEFT_CENTER, "Выйти из аккаунта", egui::FontId::proportional(17.0), RED);
                            if resp.clicked() {
                                self.modal = Modal::Confirm { text: "Выйти из аккаунта?".into(), action: Confirm::Logout };
                            }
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
                ui.centered_and_justified(|ui| spin(ui, 24.0));
                return;
            };
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.channel_list(ui, &d, 50.0);
                ui.add_space(10.0);
                section(ui, &format!("УЧАСТНИКИ — {}/10", d.members.len()));
                for m in &d.members {
                    let (_, rect) = row(ui, 48.0, false);
                    let ac = rect.left_center() + Vec2::new(30.0, 0.0);
                    paint_avatar(ui.painter(), ac, 16.0, m.id, &m.username, Some(self.online.contains(&m.id)), 0.0, th().side);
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
            Modal::Profile(uid) => {
                let me = self.my_id();
                let name = self.profiles.get(&uid).map(|p| p.username.clone()).unwrap_or_else(|| self.name_of(uid));
                let bio = self.profiles.get(&uid).map(|p| p.bio.clone()).unwrap_or_default();
                let friend = self.home.as_ref().is_some_and(|h| h.friends.iter().any(|f| f.id == uid));
                let dm = self.home.as_ref().and_then(|h| h.dms.iter().find(|d| d.user.id == uid).map(|d| d.channel_id));
                let mut next = Modal::Profile(uid);
                let appear = ctx.animate_bool_with_time(egui::Id::new("prof").with(uid), true, 0.2);
                Self::modal_window(ctx, " ").open(&mut keep).show(ctx, |ui| {
                    ui.multiply_opacity(appear);
                    let w = ui.available_width();
                    // banner
                    let (banner, _) = ui.allocate_exact_size(Vec2::new(w, 70.0), Sense::hover());
                    ui.painter().rect_filled(banner, 10.0, name_color(&name).gamma_multiply(0.8));
                    let ac = Pos2::new(banner.left() + 56.0, banner.bottom());
                    ui.painter().circle_filled(ac, 46.0, th().side);
                    paint_avatar(ui.painter(), ac, 40.0, uid, &name, Some(self.online.contains(&uid)), 0.0, th().side);
                    ui.add_space(46.0);
                    ui.label(RichText::new(&name).size(22.0).family(bf()).color(th().text));
                    ui.label(RichText::new(if self.online.contains(&uid) { "В сети" } else { "Не в сети" }).small().color(th().muted));
                    ui.add_space(8.0);
                    egui::Frame::default().fill(th().dark).corner_radius(8.0).inner_margin(10.0).show(ui, |ui| {
                        ui.set_width(w - 20.0);
                        ui.label(RichText::new("ОБО МНЕ").small().family(bf()).color(th().muted));
                        ui.label(RichText::new(if bio.is_empty() { "Пока ничего не написал." } else { bio.as_str() }).color(th().msg));
                    });
                    ui.add_space(10.0);
                    if uid == me {
                        if abutton(ui, "Изменить профиль", th().accent, Vec2::new(w, 38.0)).clicked() {
                            next = Modal::None;
                            if mobile() {
                                self.tab = Tab::Me;
                                self.mstack = MScreen::Root;
                            } else {
                                self.settings_open = true;
                                self.devices = audio::list_devices();
                            }
                        }
                        return;
                    }
                    let half = (w - 8.0) / 2.0;
                    if friend {
                        ui.horizontal(|ui| {
                            if abutton(ui, "💬 Написать", th().accent, Vec2::new(half, 38.0)).clicked() {
                                let _ = self.net.send(Cmd::OpenDm { user_id: uid, call: false });
                                next = Modal::None;
                            }
                            if abutton(ui, "📞 Позвонить", GREEN, Vec2::new(half, 38.0)).clicked() {
                                let _ = self.net.send(Cmd::OpenDm { user_id: uid, call: true });
                                next = Modal::None;
                            }
                        });
                    } else if !self.home.as_ref().is_some_and(|h| h.outgoing.iter().any(|o| o.id == uid)) {
                        if abutton(ui, "Добавить в друзья", GREEN, Vec2::new(w, 38.0)).clicked() {
                            let _ = self.net.send(Cmd::FriendRequest { username: None, user_id: Some(uid) });
                        }
                    }
                    ui.add_space(6.0);
                    let silenced = self.cfg.muted_users.contains(&uid);
                    if abutton(ui, if silenced { "🔊 Снова слышать в войсе" } else { "🔇 Не слышать в войсе (только для меня)" }, th().hover, Vec2::new(w, 38.0)).clicked() {
                        if silenced {
                            self.cfg.muted_users.remove(&uid);
                        } else {
                            self.cfg.muted_users.insert(uid);
                        }
                        *self.audio.shared.muted_users.lock().unwrap() = self.cfg.muted_users.clone();
                        save_config(&self.cfg);
                    }
                    if let Some(ch) = dm {
                        ui.add_space(6.0);
                        let m = self.cfg.muted_channels.contains(&ch);
                        if abutton(ui, if m { "🔔 Включить уведомления ЛС" } else { "🔕 Заглушить уведомления ЛС" }, th().hover, Vec2::new(w, 38.0)).clicked() {
                            if m {
                                self.cfg.muted_channels.remove(&ch);
                            } else {
                                self.cfg.muted_channels.insert(ch);
                            }
                            save_config(&self.cfg);
                            self.sync_notify();
                        }
                    }
                });
                next
            }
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
                        let h = ctx.screen_rect().height() * 0.65;
                        egui::ScrollArea::vertical().max_height(h).min_scrolled_height(h.min(420.0)).show(ui, |ui| {
                            ui.label(RichText::new(format!("Участников: {}/{}", d.members.len(), d.max_members)).color(th().muted));
                            ui.add_space(6.0);
                            let sm = self.cfg.muted_servers.contains(&s);
                            let w0 = ui.available_width();
                            if abutton(ui, if sm { "🔔 Включить уведомления сервера" } else { "🔕 Заглушить уведомления сервера" }, th().hover, Vec2::new(w0, 36.0)).clicked() {
                                if sm {
                                    self.cfg.muted_servers.remove(&s);
                                } else {
                                    self.cfg.muted_servers.insert(s);
                                }
                                save_config(&self.cfg);
                                self.sync_notify();
                            }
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

    fn open_profile(&mut self, uid: i64) {
        if self.profile_requested.insert(uid) || !self.profiles.contains_key(&uid) {
            let _ = self.net.send(Cmd::GetUser(uid));
        }
        self.modal = Modal::Profile(uid);
    }

    /// Own avatar + description editor (Profile tab / desktop settings window).
    fn profile_editor(&mut self, ui: &mut egui::Ui) {
        let me = self.me.as_ref().map(|m| m.username.clone()).unwrap_or_else(|| self.cfg.username.clone());
        let id = self.my_id();
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(100.0), Sense::click());
            let h = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.15);
            paint_avatar(ui.painter(), r.center(), 46.0, id, &me, Some(self.ws_ok), 0.0, th().main);
            if h > 0.0 {
                ui.painter().circle_filled(r.center(), 46.0, Color32::from_black_alpha((140.0 * h) as u8));
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "📷", egui::FontId::proportional(24.0), Color32::WHITE.gamma_multiply(h));
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.pick(Pick::Avatar);
            }
            ui.label(RichText::new(&me).size(22.0).family(bf()).color(th().text));
            ui.horizontal(|ui| {
                let w = ui.available_width();
                ui.add_space((w - 250.0).max(0.0) / 2.0);
                if ui.button("Сменить аватарку").clicked() {
                    self.pick(Pick::Avatar);
                }
                if self.avatars.get(&id).copied().flatten().is_some() && ui.button("Убрать").clicked() {
                    let _ = self.net.send(Cmd::RemoveAvatar);
                }
            });
        });
        ui.add_space(10.0);
        ui.label(RichText::new("ОПИСАНИЕ").small().family(bf()).color(th().muted));
        let mut bio = self.bio_edit.clone().unwrap_or_default();
        let w = ui.available_width();
        let enter = self.ime.field(ui, "bio", &mut bio, "Расскажи о себе (до 190 символов)", false, w, &fstyle());
        if bio.chars().count() > 190 {
            bio = bio.chars().take(190).collect();
        }
        let saved = self.profiles.get(&id).map(|p| p.bio.clone()).unwrap_or_default();
        self.bio_edit = Some(bio.clone());
        if bio != saved {
            ui.add_space(4.0);
            if abutton(ui, "Сохранить описание", GREEN, Vec2::new(w, 36.0)).clicked() || enter {
                let _ = self.net.send(Cmd::SetBio(bio.clone()));
                self.ime.hide();
            }
        }
    }

    /// Incoming / outgoing call screens with animation.
    fn call_overlay(&mut self, ctx: &egui::Context) {
        let t = self.started.elapsed().as_secs_f32();
        let screen = ctx.screen_rect();
        // ---- incoming
        if let Some(ch) = crate::notify::ringing() {
            let Some(d) = self.home.as_ref().and_then(|h| h.dms.iter().find(|d| d.channel_id == ch)).cloned() else { return };
            let appear = ctx.animate_bool_with_time(egui::Id::new("ring_in"), true, 0.3);
            ctx.request_repaint();
            let mut accept = false;
            let mut decline = false;
            egui::Area::new(egui::Id::new("call_overlay"))
                .fixed_pos(screen.min)
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click()); // block clicks behind
                    let p = ui.painter();
                    p.rect_filled(rect, 0.0, Color32::from_black_alpha((190.0 * appear) as u8));
                    let c = rect.center() - Vec2::new(0.0, 60.0 + (1.0 - appear) * 40.0);
                    // expanding rings
                    for i in 0..3 {
                        let ph = (t * 0.7 + i as f32 / 3.0) % 1.0;
                        let r = 56.0 + ph * 80.0;
                        p.circle_stroke(c, r, egui::Stroke::new(3.0_f32, GREEN.gamma_multiply((1.0 - ph) * 0.8 * appear)));
                    }
                    let bob = (t * 3.0).sin() * 3.0;
                    paint_avatar(p, c + Vec2::new(0.0, bob), 54.0, d.user.id, &d.user.username, None, 0.0, Color32::BLACK);
                    p.text(c + Vec2::new(0.0, 100.0), egui::Align2::CENTER_CENTER, &d.user.username, egui::FontId::proportional(26.0), Color32::WHITE.gamma_multiply(appear));
                    let dots = ".".repeat(1 + (t * 2.0) as usize % 3);
                    p.text(c + Vec2::new(0.0, 130.0), egui::Align2::CENTER_CENTER, format!("Входящий звонок{dots}"), egui::FontId::proportional(16.0), GREEN.gamma_multiply(appear));
                    // buttons
                    let by = c.y + 220.0;
                    let round = |ui: &mut egui::Ui, center: Pos2, fill: Color32, label: &str, rot: bool| -> bool {
                        let r = Rect::from_center_size(center, Vec2::splat(76.0));
                        let resp = ui.interact(r, ui.id().with(label), Sense::click());
                        let hv = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
                        let wobble = if rot { (t * 14.0).sin() * 0.08 } else { 0.0 };
                        let rad = 34.0 + hv * 4.0;
                        ui.painter().circle_filled(center, rad, fill);
                        let txt = if rot { "📞" } else { "✖" };
                        let off = Vec2::new(wobble * 30.0, 0.0);
                        ui.painter().text(center + off, egui::Align2::CENTER_CENTER, txt, egui::FontId::proportional(28.0), Color32::WHITE);
                        ui.painter().text(center + Vec2::new(0.0, 52.0), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(14.0), Color32::WHITE);
                        resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    };
                    decline = round(ui, Pos2::new(c.x - 80.0, by), RED, "Отклонить", false);
                    accept = round(ui, Pos2::new(c.x + 80.0, by), GREEN, "Принять", true);
                });
            if accept {
                crate::notify::dismiss(ch);
                self.open_dm_channel(ch);
                self.join_voice(ch);
            } else if decline {
                crate::notify::dismiss(ch);
                let _ = self.net.send(Cmd::CallDecline(ch));
            }
            return;
        }
        ctx.animate_bool_with_time(egui::Id::new("ring_in"), false, 0.0);
        // ---- outgoing
        let Some((ch, since)) = crate::notify::outgoing() else { return };
        if self.my_voice != Some(ch) {
            return;
        }
        let Some(d) = self.home.as_ref().and_then(|h| h.dms.iter().find(|d| d.channel_id == ch)).cloned() else { return };
        if since.elapsed().as_secs() >= 40 {
            self.leave_voice();
            self.toast(format!("{} не отвечает", d.user.username), false);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(30));
        let mut cancel = false;
        egui::Area::new(egui::Id::new("outgoing_call"))
            .anchor(egui::Align2::CENTER_TOP, [0.0, if mobile() { 70.0 } else { 60.0 }])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::default()
                    .fill(th().dark)
                    .stroke(egui::Stroke::new(1.0_f32, th().hover))
                    .corner_radius(18.0)
                    .inner_margin(egui::Margin::symmetric(22, 16))
                    .show(ui, |ui| {
                        ui.set_width(240.0);
                        ui.vertical_centered(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(110.0), Sense::hover());
                            let p = ui.painter();
                            for i in 0..2 {
                                let ph = (t * 0.9 + i as f32 / 2.0) % 1.0;
                                p.circle_stroke(r.center(), 36.0 + ph * 18.0, egui::Stroke::new(2.0_f32, th().accent.gamma_multiply(1.0 - ph)));
                            }
                            paint_avatar(p, r.center(), 34.0, d.user.id, &d.user.username, None, 0.0, th().dark);
                            ui.label(RichText::new(&d.user.username).size(18.0).family(bf()).color(th().text));
                            let dots = ".".repeat(1 + (t * 2.0) as usize % 3);
                            ui.label(RichText::new(format!("Вызов{dots}")).color(th().muted));
                            ui.add_space(8.0);
                            cancel = abutton(ui, "Отменить", RED, Vec2::new(200.0, 38.0)).clicked();
                        });
                    });
            });
        if cancel {
            self.leave_voice();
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
        Self::modal_window(ctx, "Профиль и настроечки").open(&mut open).show(ctx, |ui| {
            let h = ctx.screen_rect().height() * 0.78;
            egui::ScrollArea::vertical().max_height(h).min_scrolled_height(h).show(ui, |ui| {
                self.profile_editor(ui);
                ui.separator();
                ui.add_space(6.0);
                self.settings_body(ui, ctx);
            });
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
        ui.label(RichText::new("ТЕМА").small().family(bf()).color(th().muted));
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
            // "own" theme tile with a rainbow
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(58.0, 58.0), Sense::click());
            let p = ui.painter();
            let mut mesh = egui::Mesh::default();
            let cols = [c(242, 63, 66), c(240, 178, 50), c(35, 165, 90), c(0, 168, 252), c(168, 85, 247)];
            let r = rect.shrink(2.0);
            for (i, col) in cols.iter().enumerate() {
                let x0 = r.left() + r.width() * i as f32 / 5.0;
                let x1 = r.left() + r.width() * (i + 1) as f32 / 5.0;
                mesh.add_colored_rect(Rect::from_min_max(Pos2::new(x0, r.top()), Pos2::new(x1, r.bottom())), *col);
            }
            p.add(mesh);
            p.text(r.center(), egui::Align2::CENTER_CENTER, "Своя", egui::FontId::proportional(12.0), Color32::WHITE);
            if self.cfg.theme == "Своя" {
                p.rect_stroke(r, 4.0, egui::Stroke::new(2.0_f32, th().text), egui::StrokeKind::Outside);
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                if self.cfg.custom.is_none() {
                    let t = th();
                    let rgb = |c: Color32| [c.r(), c.g(), c.b()];
                    self.cfg.custom = Some([rgb(t.main), rgb(t.side), rgb(t.accent), rgb(t.text)]);
                }
                self.cfg.theme = "Своя".into();
                theme_changed = true;
            }
        });
        if self.cfg.theme == "Своя" {
            let mut cc = self.cfg.custom.unwrap_or([[49, 51, 56], [43, 45, 49], [88, 101, 242], [242, 243, 245]]);
            ui.horizontal_wrapped(|ui| {
                for (i, label) in ["Фон", "Панели", "Акцент", "Текст"].iter().enumerate() {
                    ui.label(RichText::new(*label).color(th().muted));
                    let mut col = c(cc[i][0], cc[i][1], cc[i][2]);
                    if ui.color_edit_button_srgba(&mut col).changed() {
                        cc[i] = [col.r(), col.g(), col.b()];
                        theme_changed = true;
                    }
                    ui.add_space(8.0);
                }
            });
            self.cfg.custom = Some(cc);
        } else {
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
        }
        ui.add_space(10.0);
        ui.label(RichText::new("ОБОИ ЧАТА").small().family(bf()).color(th().muted));
        ui.add_space(2.0);
        let ptex = self.pattern_tex(ctx);
        let cur_bg = self.cfg.bg.clone();
        let tile = Vec2::new(66.0, 100.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(8.0);
            for (i, pr) in crate::wallpaper::PRESETS.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(tile, Sense::click());
                let hv = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
                let rect = rect.shrink(2.0 - 2.0 * hv);
                let dark = !th().light;
                let tex = self
                    .wp_previews
                    .entry(i * 2 + dark as usize)
                    .or_insert_with(|| ctx.load_texture(format!("wp_prev{i}_{dark}"), crate::wallpaper::gradient_image(crate::wallpaper::adapt(pr.colors, dark), 0.0, 48), egui::TextureOptions::LINEAR))
                    .id();
                let rr = egui::CornerRadius::same(14);
                let p = ui.painter();
                p.add(egui::Shape::Rect(egui::epaint::RectShape::filled(rect, rr, Color32::WHITE).with_texture(tex, Rect::from_min_max(egui::pos2(0.03, 0.03), egui::pos2(0.97, 0.97)))));
                let tint = if dark { Color32::from_white_alpha((255.0 * pr.alpha * 1.5) as u8) } else { Color32::from_black_alpha((255.0 * pr.alpha * 1.6) as u8) };
                p.add(egui::Shape::Rect(egui::epaint::RectShape::filled(rect, rr, tint).with_texture(ptex, Rect::from_min_size(Pos2::ZERO, rect.size() / 200.0))));
                // fake bubbles for the preview
                p.rect_filled(Rect::from_min_size(rect.left_top() + Vec2::new(8.0, 20.0), Vec2::new(34.0, 12.0)), 6.0, th().side.gamma_multiply(0.95));
                p.rect_filled(Rect::from_min_size(rect.right_top() + Vec2::new(-44.0, 40.0), Vec2::new(36.0, 12.0)), 6.0, th().accent);
                p.text(rect.center_bottom() - Vec2::new(0.0, 12.0), egui::Align2::CENTER_CENTER, pr.name, bold(11.0), if dark { Color32::WHITE } else { Color32::from_gray(30) });
                let sel = (cur_bg.is_empty() || cur_bg == "preset") && self.cfg.preset == i;
                if sel {
                    p.rect_stroke(rect, rr, egui::Stroke::new(2.5_f32, th().text), egui::StrokeKind::Outside);
                }
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.cfg.bg = "preset".into();
                    self.cfg.preset = i;
                    self.wp_target += 0.25;
                    save_config(&self.cfg);
                }
            }
            // own gradient / own picture / none
            for (key, label, icon) in [("gradient", "Свой\nградиент", "🎨"), ("wallpaper", "Своя\nкартинка", "🖼"), ("plain", "Без\nобоев", "⬜")] {
                let (rect, resp) = ui.allocate_exact_size(tile, Sense::click());
                let hv = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
                let rect = rect.shrink(2.0 - 2.0 * hv);
                let p = ui.painter();
                p.rect_filled(rect, 14.0, th().input);
                p.text(rect.center() - Vec2::new(0.0, 14.0), egui::Align2::CENTER_CENTER, icon, egui::FontId::proportional(24.0), th().text);
                p.text(rect.center() + Vec2::new(0.0, 22.0), egui::Align2::CENTER_CENTER, label, bold(11.0), th().muted);
                if cur_bg == key {
                    p.rect_stroke(rect, 14.0, egui::Stroke::new(2.5_f32, th().text), egui::StrokeKind::Outside);
                }
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    if key == "wallpaper" && (self.cfg.wallpaper.is_none() || cur_bg == "wallpaper") {
                        self.pick(Pick::Wallpaper);
                    } else {
                        self.cfg.bg = key.into();
                        save_config(&self.cfg);
                    }
                }
            }
        });
        match cur_bg.as_str() {
            "gradient" => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Цвета").color(th().muted));
                    for i in 0..4 {
                        let g = self.cfg.grad4[i];
                        let mut col = c(g[0], g[1], g[2]);
                        if ui.color_edit_button_srgba(&mut col).changed() {
                            self.cfg.grad4[i] = [col.r(), col.g(), col.b()];
                            save_config(&self.cfg);
                        }
                    }
                });
            }
            "wallpaper" => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Затемнение").color(th().muted));
                    if ui.add(egui::Slider::new(&mut self.cfg.dim, 0.0..=0.9).show_value(false)).drag_stopped() {
                        save_config(&self.cfg);
                    }
                });
            }
            _ => {}
        }
        if cur_bg != "plain" && cur_bg != "wallpaper" {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Узор").color(th().muted));
                if ui.add(egui::Slider::new(&mut self.cfg.pattern_k, 0.0..=2.5).show_value(false)).drag_stopped() {
                    save_config(&self.cfg);
                }
            });
        }
        ui.add_space(12.0);
        let combo_w = full_w.min(360.0);
        ui.label(RichText::new("МИКРОФОН").small().family(bf()).color(th().muted));
        let cur_in = self.cfg.input.clone().unwrap_or_else(|| "По умолчанию".into());
        egui::ComboBox::from_id_salt("in").selected_text(cur_in).width(combo_w).show_ui(ui, |ui| {
            restart |= ui.selectable_value(&mut self.cfg.input, None, "По умолчанию").changed();
            for d in &self.devices.0 {
                restart |= ui.selectable_value(&mut self.cfg.input, Some(d.clone()), d).changed();
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new("НАУШНИКИ / КОЛОНКИ").small().family(bf()).color(th().muted));
        let cur_out = self.cfg.output.clone().unwrap_or_else(|| "По умолчанию".into());
        egui::ComboBox::from_id_salt("out").selected_text(cur_out).width(combo_w).show_ui(ui, |ui| {
            restart |= ui.selectable_value(&mut self.cfg.output, None, "По умолчанию").changed();
            for d in &self.devices.1 {
                restart |= ui.selectable_value(&mut self.cfg.output, Some(d.clone()), d).changed();
            }
        });
        ui.add_space(12.0);
        ui.label(RichText::new("ЧУВСТВИТЕЛЬНОСТЬ МИКРОФОНА").small().family(bf()).color(th().muted));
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
        ui.label(RichText::new("ГРОМКОСТЬ").small().family(bf()).color(th().muted));
        let mut vol = self.cfg.volume.unwrap_or(1.0);
        if ui.add(egui::Slider::new(&mut vol, 0.0..=2.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed() {
            sh.set_volume(vol);
            self.cfg.volume = Some(vol);
        }
        ui.add_space(16.0);
        if !mobile() && abutton(ui, "Выйти из аккаунта", RED, Vec2::new(combo_w, 40.0)).clicked() {
            self.settings_open = false;
            self.modal = Modal::Confirm { text: "Выйти из аккаунта?".into(), action: Confirm::Logout };
        }
        ui.add_space(10.0);
        if theme_changed {
            apply_theme(ctx, &self.cfg);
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

/// Resolution of the 4-color gradient texture (smooth + dithered, cheap to regenerate while animating).
const GRAD_N: usize = 128;

fn short_time(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_opt(ts, 0).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

/// Semi-bold font family (Inter SemiBold).
fn bf() -> egui::FontFamily {
    egui::FontFamily::Name("b".into())
}

fn bold(size: f32) -> egui::FontId {
    egui::FontId::new(size, bf())
}

fn setup_fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    f.font_data.insert("inter".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/Inter-Regular.ttf"))));
    f.font_data.insert("inter_b".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/Inter-SemiBold.ttf"))));
    let prop = f.families.entry(egui::FontFamily::Proportional).or_default();
    prop.insert(0, "inter".into());
    let mut b = vec!["inter_b".to_string()];
    b.extend(prop.iter().skip(1).cloned()); // emoji & symbol fallbacks
    f.families.insert(bf(), b);
    ctx.set_fonts(f);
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
    let soft = egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(if t.light { 40 } else { 110 }) };
    v.override_text_color = Some(t.msg);
    v.panel_fill = t.dark; // window background behind the floating cards
    v.window_fill = t.side;
    v.window_stroke = egui::Stroke::NONE;
    v.window_corner_radius = egui::CornerRadius::same(20);
    v.window_shadow = soft;
    v.popup_shadow = egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(90) };
    v.menu_corner_radius = egui::CornerRadius::same(14);
    v.extreme_bg_color = t.input;
    v.faint_bg_color = t.hover;
    v.selection.bg_fill = t.accent.gamma_multiply(0.6);
    v.selection.stroke = egui::Stroke::new(1.0_f32, t.accent);
    v.hyperlink_color = Color32::from_rgb(0, 168, 252);
    let r = egui::CornerRadius::same(12);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = r;
        w.bg_stroke = egui::Stroke::NONE;
    }
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, t.hover.gamma_multiply(0.6));
    v.widgets.inactive.weak_bg_fill = t.input;
    v.widgets.inactive.bg_fill = t.input;
    v.widgets.hovered.weak_bg_fill = t.selected;
    v.widgets.hovered.bg_fill = t.selected;
    v.widgets.active.weak_bg_fill = t.selected;
    v.widgets.active.bg_fill = t.accent;
    v.widgets.hovered.expansion = 1.0;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    ctx.set_visuals(v);
    let body = if mobile() { 16.5 } else { 14.5 };
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, if mobile() { 7.0 } else { 5.0 });
        s.spacing.button_padding = if mobile() { Vec2::new(14.0, 9.0) } else { Vec2::new(12.0, 6.0) };
        s.spacing.interact_size.y = if mobile() { 42.0 } else { 26.0 };
        s.spacing.window_margin = egui::Margin::same(18);
        s.spacing.menu_margin = egui::Margin::same(8);
        s.spacing.scroll = egui::style::ScrollStyle::floating();
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.slider_rail_height = 6.0;
        s.animation_time = 0.18;
        s.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(body));
        s.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(body));
        s.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(if mobile() { 12.5 } else { 11.5 }));
        s.text_styles.insert(egui::TextStyle::Heading, bold(body + 6.0));
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Cap at ~70 fps even if the GPU driver ignores vsync (otherwise animations can spin the CPU).
        if !mobile() {
            let el = self.last_frame.elapsed();
            if el < Duration::from_millis(14) {
                std::thread::sleep(Duration::from_millis(14) - el);
            }
        }
        self.last_frame = Instant::now();
        let (focused, minimized) = ctx.input(|i| (i.focused, i.viewport().minimized.unwrap_or(false)));
        self.active = (focused || mobile()) && !minimized;
        if minimized {
            // nothing to draw: just keep network events flowing
            self.handle_events(ctx);
            return;
        }
        self.handle_events(ctx);
        self.poll_picks();
        if (self.wp_target - self.wp_phase).abs() > 0.0005 {
            let dt = ctx.input(|i| i.stable_dt).min(0.05);
            self.wp_phase += (self.wp_target - self.wp_phase) * (1.0 - (-dt * 4.0).exp());
            ctx.request_repaint();
        }
        #[cfg(target_os = "android")]
        if self.picking.is_some() {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        // call timer for DM calls
        let other_in = self.my_voice.and_then(|v| {
            let d = self.home.as_ref()?.dms.iter().find(|d| d.channel_id == v)?;
            Some((v, self.voice.get(&v).is_some_and(|l| l.contains(&d.user.id))))
        });
        match other_in {
            Some((v, true)) => {
                if self.call_started.map(|x| x.0) != Some(v) {
                    self.call_started = Some((v, Instant::now()));
                }
            }
            Some((v, false)) if self.call_started.map(|x| x.0) == Some(v) => {
                // the other person hung up
                self.call_started = None;
                self.leave_voice();
                self.toast("Звонок завершён", true);
            }
            _ => self.call_started = None,
        }
        let (me, focused, viewing, my_voice) = (self.my_id(), ctx.input(|i| i.focused), self.current_chat(), self.my_voice);
        crate::notify::update(|s| {
            s.my_id = me;
            s.focused = focused;
            s.viewing = viewing;
            s.my_voice = my_voice;
        });
        match self.screen {
            Screen::Login => self.login_ui(ctx),
            Screen::Main => {
                if mobile() {
                    self.mobile_ui(ctx);
                } else {
                    self.desktop_ui(ctx);
                    self.settings_window(ctx);
                }
                // dim everything behind open windows
                let open = !matches!(self.modal, Modal::None) || self.settings_open || self.gif_open;
                let dim = ctx.animate_bool_with_time(egui::Id::new("modal_dim"), open, 0.2);
                if dim > 0.0 {
                    let layer = egui::LayerId::new(egui::Order::Background, egui::Id::new("zz_dim"));
                    ctx.layer_painter(layer).rect_filled(ctx.screen_rect(), 0.0, Color32::from_black_alpha((120.0 * dim) as u8));
                }
                self.gif_window(ctx);
                self.modals(ctx);
                self.call_overlay(ctx);
            }
        }
        self.toast_ui(ctx);
        self.sync_avatars();
        // KENTCORD_FPS=1: print frames per second and our own CPU time per frame
        if std::env::var_os("KENTCORD_FPS").is_some() {
            let (n, t, since) = &mut self.fps;
            *n += 1;
            *t += self.last_frame.elapsed().as_secs_f32();
            if since.elapsed().as_secs_f32() >= 2.0 {
                eprintln!("fps {:.1}  ui {:.2} ms/frame", *n as f32 / since.elapsed().as_secs_f32(), *t * 1000.0 / *n as f32);
                *n = 0;
                *t = 0.0;
                *since = Instant::now();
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
