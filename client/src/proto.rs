//! Shared data types between server JSON and the UI.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct UserInfo {
    pub id: i64,
    pub username: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Channel {
    pub id: i64,
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub server_id: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Msg {
    pub id: i64,
    pub channel_id: i64,
    pub user_id: i64,
    pub username: String,
    pub kind: String,
    pub content: String,
    pub attachment_id: Option<i64>,
    pub ts: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GifItem {
    pub preview: String,
    pub url: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ServerInfo {
    pub id: i64,
    pub name: String,
    pub owner_id: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DmInfo {
    pub channel_id: i64,
    pub user: UserInfo,
    pub last: Option<i64>,
}

/// Everything the home screen needs.
#[derive(Clone, Debug, Deserialize)]
pub struct HomeState {
    pub user: UserInfo,
    pub servers: Vec<ServerInfo>,
    pub friends: Vec<UserInfo>,
    pub incoming: Vec<UserInfo>,
    pub outgoing: Vec<UserInfo>,
    pub dms: Vec<DmInfo>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ServerDetail {
    pub id: i64,
    pub name: String,
    pub owner_id: i64,
    pub channels: Vec<Channel>,
    pub members: Vec<UserInfo>,
    pub max_members: i64,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerEv {
    Ready {
        user: UserInfo,
        online: Vec<UserInfo>,
        voice: HashMap<String, Vec<i64>>,
    },
    Presence {
        user: UserInfo,
        online: bool,
    },
    Message {
        message: Msg,
    },
    VoiceState {
        voice: HashMap<String, Vec<i64>>,
    },
    Speaking {
        user_id: i64,
        on: bool,
    },
    Refresh,
    ServerChanged {
        server_id: i64,
    },
    Pong,
}

/// JSON object keys are strings; convert to channel ids.
pub fn voice_map(m: HashMap<String, Vec<i64>>) -> HashMap<i64, Vec<i64>> {
    m.into_iter().filter_map(|(k, v)| k.parse().ok().map(|k| (k, v))).collect()
}
