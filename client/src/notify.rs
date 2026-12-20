//! Notifications + call ringing. Runs from the network thread, so it works even when the
//! app is minimized/in background and the UI isn't drawing.
use crate::platform;
use crate::proto::*;
use crate::sound::{Ring, Sound};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

#[derive(Default)]
pub struct NState {
    pub my_id: i64,
    pub focused: bool,
    pub viewing: Option<i64>,
    pub muted_channels: HashSet<i64>,
    pub muted_servers: HashSet<i64>,
    /// channel -> (server id, channel name, server name)
    pub channel_server: HashMap<i64, (i64, String, String)>,
    /// dm channel -> (other user id, name)
    pub dms: HashMap<i64, (i64, String)>,
    pub voice: HashMap<i64, Vec<i64>>,
    pub my_voice: Option<i64>,
    pub ringing: Option<i64>,
    pub dismissed: HashSet<i64>,
    pub outgoing_since: Option<(i64, Instant)>,
    ring_state: Option<Ring>,
}

static STATE: OnceLock<Mutex<NState>> = OnceLock::new();
static SOUND: OnceLock<Sound> = OnceLock::new();

fn st() -> std::sync::MutexGuard<'static, NState> {
    STATE.get_or_init(|| Mutex::new(NState::default())).lock().unwrap()
}

pub fn sound() -> &'static Sound {
    SOUND.get_or_init(Sound::new)
}

/// UI pushes its view of the world here.
pub fn update(f: impl FnOnce(&mut NState)) {
    let mut s = st();
    f(&mut s);
    recompute(&mut s);
}

pub fn ringing() -> Option<i64> {
    st().ringing
}

pub fn outgoing() -> Option<(i64, Instant)> {
    st().outgoing_since
}

pub fn dismiss(ch: i64) {
    update(|s| {
        s.dismissed.insert(ch);
    });
}

pub fn ding() {
    sound().ding();
}

fn muted(s: &NState, ch: i64) -> bool {
    s.muted_channels.contains(&ch) || s.channel_server.get(&ch).is_some_and(|(sid, _, _)| s.muted_servers.contains(sid))
}

pub fn on_server_event(ev: &ServerEv) {
    match ev {
        ServerEv::Message { message: m } => {
            let s = st();
            if m.user_id == s.my_id || muted(&s, m.channel_id) {
                return;
            }
            let looking = s.focused && s.viewing == Some(m.channel_id);
            if looking {
                return;
            }
            let body = match m.kind.as_str() {
                "gif" => "GIF".to_string(),
                "image" => "📷 Фото".to_string(),
                "file" => format!("📎 {}", m.file_name.clone().unwrap_or_else(|| "файл".into())),
                _ => m.content.chars().take(140).collect(),
            };
            let title = match s.channel_server.get(&m.channel_id) {
                Some((_, ch, srv)) => format!("{} • #{ch} ({srv})", m.username),
                None => m.username.clone(),
            };
            let focused = s.focused;
            drop(s);
            if focused {
                sound().ding();
            } else {
                platform::notify(&title, &body, (m.channel_id % 100_000) as i32, false);
                #[cfg(not(target_os = "android"))]
                sound().ding();
            }
        }
        ServerEv::VoiceState { voice } | ServerEv::Ready { voice, .. } => {
            let map = voice_map(voice.clone());
            update(|s| s.voice = map);
        }
        ServerEv::CallDeclined { channel_id, .. } => {
            update(|s| {
                if s.outgoing_since.map(|x| x.0) == Some(*channel_id) {
                    s.outgoing_since = None;
                }
            });
        }
        _ => {}
    }
}

fn recompute(s: &mut NState) {
    let me = s.my_id;
    // forget dismissals for calls that ended
    let voice = &s.voice;
    s.dismissed.retain(|c| voice.get(c).is_some_and(|v| !v.is_empty()));

    let ringing = s
        .dms
        .iter()
        .find(|(ch, (other, _))| {
            s.my_voice != Some(**ch)
                && !s.dismissed.contains(ch)
                && s.voice.get(ch).is_some_and(|v| v.contains(other) && !v.contains(&me))
        })
        .map(|(ch, _)| *ch);

    // outgoing: I'm in a DM call and the other person hasn't joined yet
    let out = s.my_voice.filter(|ch| {
        s.dms.get(ch).is_some_and(|(other, _)| !s.voice.get(ch).is_some_and(|v| v.contains(other)))
    });
    match (out, s.outgoing_since) {
        (Some(ch), Some((c, _))) if c == ch => {}
        (Some(ch), _) => s.outgoing_since = Some((ch, Instant::now())),
        (None, _) => s.outgoing_since = None,
    }

    if ringing != s.ringing {
        if let Some(old) = s.ringing {
            platform::cancel(900_000 + (old % 1000) as i32);
        }
        if let Some(ch) = ringing {
            let name = s.dms.get(&ch).map(|x| x.1.clone()).unwrap_or_default();
            platform::notify(&format!("📞 {name}"), "Входящий звонок в Kentcord", 900_000 + (ch % 1000) as i32, true);
        }
        s.ringing = ringing;
    }

    let want = if s.ringing.is_some() {
        Ring::Incoming
    } else if s.outgoing_since.is_some() {
        Ring::Outgoing
    } else {
        Ring::Off
    };
    if s.ring_state != Some(want) {
        s.ring_state = Some(want);
        sound().ring(want);
    }
}
