//! Discord Desktop RPC: presence activities over the local IPC socket.
//! Rust port of src/runtime/discord_rpc.cc. The worker thread owns all
//! socket work; lifecycle calls only replace an in-memory snapshot.
//! Place-metadata lookup arrives via callback (the C++ implementation
//! is HTTPS-backed); everything else is local.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const PHASE_BROWSING: i32 = 0;
pub const PHASE_JOINING: i32 = 1;
pub const PHASE_PLAYING: i32 = 2;

pub const JOIN_PAGE: &str = "https://dissering.github.io/melon/join.html";
const ROBLOX_APPLICATION_ID: &str = "363445589247131668";

const MAX_FRAME_BYTES: usize = 1024 * 1024;
const WORKER_STACK_BYTES: usize = 16 * 1024 * 1024;
const RECONNECT_DELAY: Duration = Duration::from_secs(5);
const RATE_WINDOW: Duration = Duration::from_secs(20);
const RATE_LIMIT: usize = 5;

fn phase_name(phase: i32) -> &'static str {
    match phase {
        PHASE_BROWSING => "browsing",
        PHASE_JOINING => "joining",
        PHASE_PLAYING => "playing",
        _ => "unknown",
    }
}

fn truncate_utf8(value: &str, maximum: usize) -> String {
    if value.len() <= maximum {
        return value.to_string();
    }
    let mut boundary = maximum;
    let bytes = value.as_bytes();
    while boundary != 0 && (bytes[boundary] & 0xc0) == 0x80 {
        boundary -= 1;
    }
    value[..boundary].to_string()
}

fn is_safe_external_image_url(url: &str) -> bool {
    url.len() <= 512
        && url.starts_with("https://")
        && url.bytes().all(|b| b >= 0x20 && b != 0x7f)
}

fn render_presence_template(
    text: &str,
    place_name: &str,
    place_icon: &str,
    creator_name: &str,
) -> String {
    const PLACE_NAME: &str = "{place_name}";
    const PLACE_ICON: &str = "{place_icon}";
    const CREATOR_NAME: &str = "{creator_name}";
    let mut rendered = String::with_capacity(text.len());
    let mut offset = 0usize;
    while offset < text.len() {
        let rest = &text[offset..];
        if rest.starts_with(PLACE_NAME) {
            if place_name.is_empty() {
                return String::new();
            }
            rendered.push_str(place_name);
            offset += PLACE_NAME.len();
        } else if rest.starts_with(PLACE_ICON) {
            if place_icon.is_empty() {
                return String::new();
            }
            rendered.push_str(place_icon);
            offset += PLACE_ICON.len();
        } else if rest.starts_with(CREATOR_NAME) {
            if creator_name.is_empty() {
                return String::new();
            }
            rendered.push_str(creator_name);
            offset += CREATOR_NAME.len();
        } else {
            let ch = rest.chars().next().unwrap();
            rendered.push(ch);
            offset += ch.len_utf8();
        }
    }
    rendered
}

fn is_discord_asset_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 32
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len() * 3);
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0xf) as usize] as char);
        }
    }
    encoded
}

#[derive(Clone, Debug, Default)]
pub struct LaunchRequest {
    pub place_id: i64,
    pub game_instance_id: String,
    pub reserved_server_access_code: String,
    pub access_code: String,
    pub link_code: String,
}

fn has_join_target(request: &LaunchRequest) -> bool {
    request.place_id > 0
        && (request.game_instance_id.is_empty()
            || (request.game_instance_id.len() <= 128
                && request
                    .game_instance_id
                    .bytes()
                    .all(|b| b >= 0x20 && b != 0x7f)))
}

pub fn is_public_discord_join(request: &LaunchRequest) -> bool {
    has_join_target(request)
        && request.reserved_server_access_code.is_empty()
        && request.access_code.is_empty()
        && request.link_code.is_empty()
}

pub fn build_join_url(request: &LaunchRequest) -> String {
    if !has_join_target(request) {
        return String::new();
    }
    let mut url = format!("{JOIN_PAGE}#placeId={}", request.place_id);
    if !request.game_instance_id.is_empty() {
        url.push_str("&gameInstanceId=");
        url.push_str(&percent_encode(&request.game_instance_id));
    }
    if url.len() <= 512 {
        url
    } else {
        String::new()
    }
}

#[derive(Clone, Debug, Default)]
pub struct TextConfig {
    pub title: String,
    pub browsing: String,
    pub joining: String,
    pub playing: String,
    pub state: String,
    pub unknown_place: String,
}

#[derive(Clone, Debug, Default)]
pub struct ImagesConfig {
    pub large: String,
    pub large_text: String,
    pub small: String,
    pub small_text: String,
}

#[derive(Clone, Debug)]
pub struct RpcConfig {
    pub enabled: bool,
    pub show_place_name: bool,
    pub show_elapsed_time: bool,
    pub join_enabled: bool,
    pub public_servers_only: bool,
    pub join_button_label: String,
    pub application_id: String,
    pub text: TextConfig,
    pub images: ImagesConfig,
}

impl Default for RpcConfig {
    fn default() -> Self {
        RpcConfig {
            enabled: true,
            show_place_name: true,
            show_elapsed_time: true,
            join_enabled: true,
            public_servers_only: true,
            join_button_label: "Join Server".to_string(),
            application_id: String::new(),
            text: TextConfig {
                title: "Roblox".to_string(),
                browsing: "Browsing experiences".to_string(),
                joining: "Joining an experience".to_string(),
                playing: "Playing {place_name}".to_string(),
                state: "by {creator_name}".to_string(),
                unknown_place: "Unknown experience".to_string(),
            },
            images: ImagesConfig {
                large: "{place_icon}".to_string(),
                large_text: "{place_name}".to_string(),
                small: "roblox_small".to_string(),
                small_text: "Roblox".to_string(),
            },
        }
    }
}

fn config_from_json(value: &Value) -> RpcConfig {
    let get_str = |obj: &Value, key: &str| -> String {
        obj.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let get_bool = |obj: &Value, key: &str, default: bool| -> bool {
        obj.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
    };
    let defaults = RpcConfig::default();
    let text = value.get("text").cloned().unwrap_or(Value::Null);
    let images = value.get("images").cloned().unwrap_or(Value::Null);
    let text_or = |key: &str, fallback: &str| -> String {
        let v = get_str(&text, key);
        if v.is_empty() && text.get(key).is_none() {
            fallback.to_string()
        } else {
            v
        }
    };
    let images_or = |key: &str, fallback: &str| -> String {
        let v = get_str(&images, key);
        if v.is_empty() && images.get(key).is_none() {
            fallback.to_string()
        } else {
            v
        }
    };
    let string_or = |key: &str, fallback: &str| -> String {
        match value.get(key) {
            Some(v) => v.as_str().unwrap_or("").to_string(),
            None => fallback.to_string(),
        }
    };
    RpcConfig {
        enabled: get_bool(value, "enabled", defaults.enabled),
        show_place_name: get_bool(value, "show_place_name", defaults.show_place_name),
        show_elapsed_time: get_bool(value, "show_elapsed_time", defaults.show_elapsed_time),
        join_enabled: get_bool(value, "join_enabled", defaults.join_enabled),
        public_servers_only: get_bool(value, "public_servers_only", defaults.public_servers_only),
        join_button_label: string_or("join_button_label", &defaults.join_button_label),
        application_id: get_str(value, "application_id"),
        text: TextConfig {
            title: text_or("title", &defaults.text.title),
            browsing: text_or("browsing", &defaults.text.browsing),
            joining: text_or("joining", &defaults.text.joining),
            playing: text_or("playing", &defaults.text.playing),
            state: text_or("state", &defaults.text.state),
            unknown_place: text_or("unknown_place", &defaults.text.unknown_place),
        },
        images: ImagesConfig {
            large: images_or("large", &defaults.images.large),
            large_text: images_or("large_text", &defaults.images.large_text),
            small: images_or("small", &defaults.images.small),
            small_text: images_or("small_text", &defaults.images.small_text),
        },
    }
}

fn request_from_json(value: &Value) -> LaunchRequest {
    let get_str = |key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    LaunchRequest {
        place_id: value.get("place_id").and_then(|v| v.as_i64()).unwrap_or(0),
        game_instance_id: get_str("game_instance_id"),
        reserved_server_access_code: get_str("reserved_server_access_code"),
        access_code: get_str("access_code"),
        link_code: get_str("link_code"),
    }
}

#[derive(Clone, Debug, Default)]
pub struct Activity {
    pub name: String,
    pub details: String,
    pub state: String,
    pub start_timestamp: Option<i64>,
    pub large_image: String,
    pub large_text: String,
    pub small_image: String,
    pub small_text: String,
    pub button_label: String,
    pub button_url: String,
}

impl Activity {
    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "details": self.details,
            "state": self.state,
            "start_timestamp": self.start_timestamp,
            "large_image": self.large_image,
            "large_text": self.large_text,
            "small_image": self.small_image,
            "small_text": self.small_text,
            "button_label": self.button_label,
            "button_url": self.button_url,
        })
    }
}

pub fn build_activity(
    config: &RpcConfig,
    phase: i32,
    request: Option<&LaunchRequest>,
    place_name_in: &str,
    session_started_at: i64,
    place_icon_url: &str,
    creator_name: &str,
) -> Activity {
    let browsing = phase == PHASE_BROWSING;
    let joining_without_place = phase == PHASE_JOINING && place_name_in.is_empty();
    let place_name_owned;
    let place_name: &str = if !browsing && place_name_in.is_empty() {
        place_name_owned = config.text.unknown_place.clone();
        &place_name_owned
    } else {
        place_name_in
    };
    // Hidden or absent places expose nothing to any template, icons included.
    let show_place = !browsing && !joining_without_place && config.show_place_name;
    let shown_name: &str = if show_place { place_name } else { "" };
    let shown_icon: &str = if show_place && is_safe_external_image_url(place_icon_url) {
        place_icon_url
    } else {
        ""
    };
    let shown_creator = if show_place { creator_name } else { "" };
    let render = |text: &str| render_presence_template(text, shown_name, shown_icon, shown_creator);
    let render_text = |text: &str| truncate_utf8(&render(text), 128);
    // Asset keys belong to the app they were uploaded to.
    let keys = config.application_id != ROBLOX_APPLICATION_ID;
    let is_image = |image: &str| {
        is_safe_external_image_url(image) || (keys && is_discord_asset_key(image))
    };

    let mut activity = Activity::default();
    activity.name = render_text(&config.text.title);
    activity.state = render_text(&config.text.state);
    if browsing {
        activity.details = render_text(&config.text.browsing);
    } else if joining_without_place {
        activity.details = render_text(&config.text.joining);
    } else {
        if config.show_place_name {
            activity.details = render_text(&config.text.playing);
        } else {
            activity.details = std::mem::take(&mut activity.state);
            activity.state.clear();
        }
        if phase == PHASE_PLAYING && config.show_elapsed_time && session_started_at > 0 {
            activity.start_timestamp = Some(session_started_at);
        }
        if phase == PHASE_PLAYING
            && config.join_enabled
            && request.is_some()
            && (!config.public_servers_only || is_public_discord_join(request.unwrap()))
        {
            activity.button_url = build_join_url(request.unwrap());
            if !activity.button_url.is_empty() {
                activity.button_label = config.join_button_label.clone();
            }
        }
    }
    activity.large_image = render(&config.images.large);
    if !is_image(&activity.large_image) {
        activity.large_image.clear();
        return activity;
    }
    activity.large_text = render_text(&config.images.large_text);
    activity.small_image = render(&config.images.small);
    if is_image(&activity.small_image) {
        activity.small_text = render_text(&config.images.small_text);
    } else {
        activity.small_image.clear();
    }
    activity
}

fn activity_json(activity: &Activity) -> Value {
    // Discord rejects the whole activity when a text field is empty.
    let mut result = json!({"type": 0, "instance": true});
    if !activity.details.is_empty() {
        result["details"] = Value::String(activity.details.clone());
    }
    if !activity.name.is_empty() {
        result["name"] = Value::String(activity.name.clone());
    }
    if !activity.state.is_empty() {
        result["state"] = Value::String(activity.state.clone());
    }
    if let Some(start) = activity.start_timestamp {
        result["timestamps"] = json!({"start": start});
    }
    if !activity.large_image.is_empty() {
        result["assets"] = json!({"large_image": activity.large_image});
        if !activity.large_text.is_empty() {
            result["assets"]["large_text"] = Value::String(activity.large_text.clone());
        }
        if !activity.small_image.is_empty() {
            result["assets"]["small_image"] = Value::String(activity.small_image.clone());
            if !activity.small_text.is_empty() {
                result["assets"]["small_text"] = Value::String(activity.small_text.clone());
            }
        }
    }
    if !activity.button_label.is_empty() && !activity.button_url.is_empty() {
        result["buttons"] = json!([{
            "label": activity.button_label,
            "url": activity.button_url,
        }]);
    }
    result
}

fn place_metadata_retry_delay(failures: u32) -> Duration {
    let shift = failures.min(5);
    Duration::from_secs((10u64 << shift).min(300))
}

// --------------------------------------------------------------- sockets --

#[repr(C)]
struct SockaddrUn {
    sun_family: u16,
    sun_path: [c_char; 108],
}

#[repr(C)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

extern "C" {
    fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
    fn connect(fd: i32, addr: *const SockaddrUn, len: u32) -> i32;
    fn setsockopt(fd: i32, level: i32, optname: i32, optval: *const Timeval, optlen: u32) -> i32;
    fn send(fd: i32, buf: *const u8, len: usize, flags: i32) -> isize;
    fn recv(fd: i32, buf: *mut u8, len: usize, flags: i32) -> isize;
    fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn getuid() -> u32;
    fn getpid() -> i32;
}

const AF_UNIX: i32 = 1;
const SOCK_STREAM: i32 = 1;
const SOCK_CLOEXEC: i32 = 0o2000000;
const SOL_SOCKET: i32 = 1;
const SO_RCVTIMEO: i32 = 20;
const SO_SNDTIMEO: i32 = 21;
const MSG_NOSIGNAL: i32 = 0x4000;
const MSG_DONTWAIT: i32 = 0x40;
const POLLIN: i16 = 0x1;
const POLLOUT: i16 = 0x4;
const POLLERR: i16 = 0x8;
const POLLHUP: i16 = 0x10;
const POLLNVAL: i16 = 0x20;

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

fn write_all(fd: i32, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        let written = unsafe {
            send(
                fd,
                data.as_ptr(),
                data.len(),
                MSG_NOSIGNAL | MSG_DONTWAIT,
            )
        };
        if written > 0 {
            data = &data[written as usize..];
            continue;
        }
        let errno = std::io::Error::last_os_error();
        if written < 0 && errno.raw_os_error() == Some(4) {
            continue; // EINTR
        }
        if written < 0 && matches!(errno.raw_os_error(), Some(11) | Some(35)) {
            let mut event = PollFd {
                fd,
                events: POLLOUT,
                revents: 0,
            };
            let ready = unsafe { poll(&mut event, 1, 1500) };
            if ready > 0 && (event.revents & POLLOUT) != 0 {
                continue;
            }
        }
        return false;
    }
    true
}

fn read_all(fd: i32, buffer: &mut [u8]) -> bool {
    let mut filled = 0usize;
    while filled < buffer.len() {
        let received = unsafe {
            recv(
                fd,
                buffer[filled..].as_mut_ptr(),
                buffer.len() - filled,
                0,
            )
        };
        if received > 0 {
            filled += received as usize;
            continue;
        }
        if received < 0 {
            let errno = std::io::Error::last_os_error();
            if errno.raw_os_error() == Some(4) {
                continue;
            }
        }
        return false;
    }
    true
}

fn write_frame(fd: i32, opcode: u32, payload: &[u8]) -> bool {
    if payload.len() > MAX_FRAME_BYTES || payload.len() > u32::MAX as usize {
        return false;
    }
    let mut header = [0u8; 8];
    header[0..4].copy_from_slice(&opcode.to_le_bytes());
    header[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    write_all(fd, &header) && write_all(fd, payload)
}

struct DiscordFrame {
    opcode: u32,
    payload: Vec<u8>,
}

fn read_frame(fd: i32) -> Option<DiscordFrame> {
    let mut header = [0u8; 8];
    if !read_all(fd, &mut header) {
        return None;
    }
    let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if length > MAX_FRAME_BYTES {
        return None;
    }
    let mut payload = vec![0u8; length];
    if length == 0 || read_all(fd, &mut payload) {
        Some(DiscordFrame {
            opcode: u32::from_le_bytes([header[0], header[1], header[2], header[3]]),
            payload,
        })
    } else {
        None
    }
}

fn log_rpc_error(frame: &DiscordFrame) {
    if frame.opcode != OP_FRAME {
        return;
    }
    let response: Value =
        serde_json::from_slice(&frame.payload).unwrap_or(Value::Null);
    if !response.is_object() {
        return;
    }
    if response.get("evt").and_then(|v| v.as_str()) != Some("ERROR") {
        return;
    }
    let mut code: i64 = 0;
    let mut message = "Discord rejected an RPC request".to_string();
    if let Some(data) = response.get("data").filter(|v| v.is_object()) {
        if let Some(value) = data.get("code").filter(|v| v.is_i64()) {
            code = value.as_i64().unwrap_or(0);
        }
        if let Some(value) = data.get("message").and_then(|v| v.as_str()) {
            let mut bytes = truncate_utf8(value, 256).into_bytes();
            for byte in &mut bytes {
                if *byte < 0x20 || *byte == 0x7f {
                    *byte = b' ';
                }
            }
            message = String::from_utf8_lossy(&bytes).to_string();
        }
    }
    eprint!("  [discord-rpc] request rejected code={code}: {message}\n");
}

fn socket_directories() -> Vec<String> {
    let mut directories: Vec<String> = Vec::new();
    macro_rules! append {
        ($path:expr) => {
            if let Some(p) = $path {
                if !p.is_empty() {
                    directories.push(p);
                }
            }
        };
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    append!(runtime.clone());
    if let Some(runtime) = &runtime {
        if !runtime.is_empty() {
            directories.push(format!("{runtime}/app/com.discordapp.Discord"));
            directories
                .push(format!("{runtime}/.flatpak/com.discordapp.Discord/xdg-run"));
            directories.push(format!("{runtime}/snap.discord"));
        }
    }
    append!(std::env::var("TMPDIR").ok());
    directories.push("/tmp".to_string());
    let uid = unsafe { getuid() };
    directories.push(format!("/run/user/{uid}"));
    let mut seen = std::collections::HashSet::new();
    directories.retain(|d| seen.insert(d.clone()));
    directories
}

fn connect_discord() -> i32 {
    for directory in socket_directories() {
        for index in 0..10 {
            let path = format!("{directory}/discord-ipc-{index}");
            if path.len() >= 108 {
                continue;
            }
            let descriptor = unsafe { socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0) };
            if descriptor < 0 {
                continue;
            }
            let timeout = Timeval {
                tv_sec: 2,
                tv_usec: 0,
            };
            unsafe {
                setsockopt(
                    descriptor,
                    SOL_SOCKET,
                    SO_RCVTIMEO,
                    &timeout,
                    std::mem::size_of::<Timeval>() as u32,
                );
                setsockopt(
                    descriptor,
                    SOL_SOCKET,
                    SO_SNDTIMEO,
                    &timeout,
                    std::mem::size_of::<Timeval>() as u32,
                );
            }
            let mut address = SockaddrUn {
                sun_family: AF_UNIX as u16,
                sun_path: [0; 108],
            };
            let bytes = path.as_bytes();
            address.sun_path[..bytes.len()].copy_from_slice(
                &bytes.iter().map(|b| *b as c_char).collect::<Vec<_>>(),
            );
            let connected = unsafe {
                connect(
                    descriptor,
                    &address,
                    std::mem::size_of::<SockaddrUn>() as u32,
                )
            };
            if connected == 0 {
                return descriptor;
            }
            unsafe { close(descriptor) };
        }
    }
    -1
}

fn handshake_discord(fd: i32, application_id: &str) -> bool {
    let handshake = json!({"v": 1, "client_id": application_id});
    if !write_frame(fd, OP_HANDSHAKE, handshake.to_string().as_bytes()) {
        return false;
    }
    for _attempt in 0..3 {
        let Some(frame) = read_frame(fd) else {
            return false;
        };
        if frame.opcode == OP_PING {
            if !write_frame(fd, OP_PONG, &frame.payload) {
                return false;
            }
            continue;
        }
        if frame.opcode != OP_FRAME {
            return false;
        }
        let response: Value =
            serde_json::from_slice(&frame.payload).unwrap_or(Value::Null);
        return response.get("evt").and_then(|v| v.as_str()) == Some("READY");
    }
    false
}

fn set_activity(fd: i32, activity: Option<&Activity>, nonce: u64) -> bool {
    let mut args = json!({"pid": unsafe { getpid() }});
    args["activity"] = match activity {
        Some(activity) => activity_json(activity),
        None => Value::Null,
    };
    let request = json!({
        "cmd": "SET_ACTIVITY",
        "args": args,
        "nonce": nonce.to_string(),
    });
    write_frame(fd, OP_FRAME, request.to_string().as_bytes())
}

// ---------------------------------------------------------------- session --

pub type ResolveMetadataFn = unsafe extern "C" fn(
    i64,
    *const AtomicBool,
    *mut std::ffi::c_void,
) -> *mut c_char;

#[derive(Clone, Debug, Default)]
struct PlaceMetadata {
    name: String,
    creator_name: String,
    icon_url: String,
    next_attempt: Option<Instant>,
    failures: u32,
}

struct State {
    phase: i32,
    request: LaunchRequest,
    session_started_at: i64,
    revision: u64,
    started: bool,
    stopping: bool,
    shown: RpcConfig,
}

struct Shared {
    state: Mutex<State>,
    condition: Condvar,
}

#[derive(Clone)]
struct Desired {
    phase: i32,
    request: LaunchRequest,
    started_at: i64,
    revision: u64,
    config: RpcConfig,
}

pub struct Session {
    config: RpcConfig,
    shared: Arc<Shared>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    cancel: Arc<AtomicBool>,
    resolve_fn: Option<ResolveMetadataFn>,
    resolve_ctx: usize,
}

struct WorkerCtx {
    shared: Arc<Shared>,
    cancel: Arc<AtomicBool>,
    resolve_fn: Option<ResolveMetadataFn>,
    resolve_ctx: usize,
}

impl Session {
    pub fn new(
        config: RpcConfig,
        resolve_fn: Option<ResolveMetadataFn>,
        resolve_ctx: usize,
    ) -> Session {
        Session {
            config,
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    phase: PHASE_BROWSING,
                    request: LaunchRequest::default(),
                    session_started_at: 0,
                    revision: 0,
                    started: false,
                    stopping: false,
                    shown: RpcConfig::default(),
                }),
                condition: Condvar::new(),
            }),
            worker: Mutex::new(None),
            cancel: Arc::new(AtomicBool::new(false)),
            resolve_fn,
            resolve_ctx,
        }
    }

    pub fn start(&self, detail: &mut String) -> bool {
        if !self.config.enabled {
            *detail = "disabled by runtime policy".to_string();
            return true;
        }
        if self.config.application_id.is_empty() {
            *detail = "no Discord application ID is bundled".to_string();
            return false;
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.started {
                return true;
            }
            state.phase = PHASE_BROWSING;
            state.request = LaunchRequest::default();
            state.revision = 1;
        }
        self.start_worker(detail)
    }

    fn start_worker(&self, detail: &mut String) -> bool {
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.started {
                return true;
            }
            state.stopping = false;
        }
        self.cancel.store(false, Ordering::Relaxed);
        let ctx = WorkerCtx {
            shared: self.shared.clone(),
            cancel: self.cancel.clone(),
            resolve_fn: self.resolve_fn,
            resolve_ctx: self.resolve_ctx,
        };
        let spawned = std::thread::Builder::new()
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || run_worker(ctx));
        match spawned {
            Ok(handle) => {
                *self.worker.lock().unwrap() = Some(handle);
                let mut state = self.shared.state.lock().unwrap();
                state.started = true;
                true
            }
            Err(error) => {
                let code = error.raw_os_error().unwrap_or(-1);
                *detail = format!("could not start Discord RPC worker: {code}");
                false
            }
        }
    }

    pub fn stop(&self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            let joinable = self.worker.lock().unwrap().is_some();
            if !state.started && !joinable {
                return;
            }
            state.stopping = true;
            self.cancel.store(true, Ordering::Relaxed);
            self.shared.condition.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap().take() {
            let _ = handle.join();
        }
        let mut state = self.shared.state.lock().unwrap();
        state.started = false;
    }

    pub fn reconfigure(&self, next: RpcConfig) {
        let mut state = self.shared.state.lock().unwrap();
        let mut shown = next;
        shown.enabled = self.config.enabled;
        if shown.application_id.is_empty() {
            shown.application_id = self.config.application_id.clone();
        }
        state.shown = shown;
        state.revision += 1;
        self.shared.condition.notify_all();
    }

    pub fn notify(&self, phase: i32, request: Option<&LaunchRequest>) {
        let mut state = self.shared.state.lock().unwrap();
        if !state.started || state.stopping {
            return;
        }
        state.phase = phase;
        state.request = LaunchRequest::default();
        if let Some(request) = request {
            // Never pass access codes or canonical launch JSON to the worker.
            state.request.place_id = request.place_id;
            state.request.game_instance_id = request.game_instance_id.clone();
            if !request.reserved_server_access_code.is_empty() {
                state.request.reserved_server_access_code = "present".to_string();
            }
            if !request.access_code.is_empty() {
                state.request.access_code = "present".to_string();
            }
            if !request.link_code.is_empty() {
                state.request.link_code = "present".to_string();
            }
        }
        state.session_started_at = if phase == PHASE_PLAYING {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        } else {
            0
        };
        state.revision += 1;
        eprint!(
            "  [discord-rpc] queued phase={} revision={} place_id={}\n",
            phase_name(state.phase),
            state.revision,
            state.request.place_id
        );
        self.shared.condition.notify_all();
    }
}

fn snapshot(shared: &Shared) -> Desired {
    let state = shared.state.lock().unwrap();
    Desired {
        phase: state.phase,
        request: state.request.clone(),
        started_at: state.session_started_at,
        revision: state.revision,
        config: state.shown.clone(),
    }
}

fn is_stopping(shared: &Shared) -> bool {
    shared.state.lock().unwrap().stopping
}

fn wait_for_change(shared: &Shared, revision: u64, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    let mut state = shared.state.lock().unwrap();
    loop {
        if state.stopping || state.revision != revision {
            return !state.stopping;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return !state.stopping;
        }
        let (next, _) = shared
            .condition
            .wait_timeout(state, remaining)
            .unwrap();
        state = next;
    }
}

fn resolve_place_metadata(
    ctx: &WorkerCtx,
    place_id: i64,
) -> PlaceMetadata {
    let Some(f) = ctx.resolve_fn else {
        return PlaceMetadata::default();
    };
    let raw = unsafe {
        f(
            place_id,
            Arc::as_ptr(&ctx.cancel),
            ctx.resolve_ctx as *mut std::ffi::c_void,
        )
    };
    if raw.is_null() {
        return PlaceMetadata::default();
    }
    let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
    unsafe {
        let _ = CString::from_raw(raw);
    }
    let doc: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let get = |key: &str| {
        doc.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    PlaceMetadata {
        name: get("name"),
        creator_name: get("creator_name"),
        icon_url: get("icon_url"),
        ..Default::default()
    }
}

fn run_worker(ctx: WorkerCtx) {
    let mut descriptor: i32 = -1;
    let mut connected_application = String::new();
    let mut published_revision: u64 = 0;
    let mut nonce: u64 = 1;
    let mut activity_updates: VecDeque<Instant> = VecDeque::new();
    let mut place_metadata: HashMap<i64, PlaceMetadata> = HashMap::new();
    while !is_stopping(&ctx.shared) {
        let desired = snapshot(&ctx.shared);
        let mut place_name = String::new();
        let mut place_icon_url = String::new();
        let mut creator_name = String::new();
        let mut resolve_metadata_after_publish = false;
        if (desired.phase == PHASE_JOINING || desired.phase == PHASE_PLAYING)
            && desired.request.place_id > 0
        {
            let cached = place_metadata
                .entry(desired.request.place_id)
                .or_default();
            place_name = cached.name.clone();
            place_icon_url = cached.icon_url.clone();
            creator_name = cached.creator_name.clone();
            if (cached.name.is_empty() || cached.icon_url.is_empty())
                && cached
                    .next_attempt
                    .map(|when| Instant::now() >= when)
                    .unwrap_or(true)
            {
                resolve_metadata_after_publish = true;
            }
        }
        // Discord fixes the application at the handshake.
        if descriptor >= 0 && connected_application != desired.config.application_id {
            set_activity(descriptor, None, nonce);
            nonce += 1;
            unsafe { close(descriptor) };
            descriptor = -1;
        }
        if descriptor < 0 {
            descriptor = connect_discord();
            if descriptor < 0
                || !handshake_discord(descriptor, &desired.config.application_id)
            {
                if descriptor >= 0 {
                    unsafe { close(descriptor) };
                    descriptor = -1;
                }
                if !wait_for_change(&ctx.shared, desired.revision, RECONNECT_DELAY) {
                    break;
                }
                continue;
            }
            eprint!("  [discord-rpc] connected to Discord Desktop\n");
            connected_application = desired.config.application_id.clone();
            published_revision = 0;
        }
        let wait_for_place_metadata = (desired.phase == PHASE_JOINING
            || desired.phase == PHASE_PLAYING)
            && desired.request.place_id > 0
            && place_name.is_empty();
        if published_revision != desired.revision && !wait_for_place_metadata {
            let now = Instant::now();
            while let Some(front) = activity_updates.front() {
                if now.duration_since(*front) >= RATE_WINDOW {
                    activity_updates.pop_front();
                } else {
                    break;
                }
            }
            if activity_updates.len() >= RATE_LIMIT {
                let delay = activity_updates
                    .front()
                    .map(|front| (*front + RATE_WINDOW).saturating_duration_since(now))
                    .unwrap_or_default();
                wait_for_change(&ctx.shared, desired.revision, delay);
                continue;
            }
            let activity = build_activity(
                &desired.config,
                desired.phase,
                if desired.phase == PHASE_BROWSING {
                    None
                } else {
                    Some(&desired.request)
                },
                &place_name,
                desired.started_at,
                &place_icon_url,
                &creator_name,
            );
            let sent_nonce = nonce;
            nonce += 1;
            if !set_activity(descriptor, Some(&activity), sent_nonce) {
                unsafe { close(descriptor) };
                descriptor = -1;
                continue;
            }
            eprint!(
                "  [discord-rpc] sent phase={} revision={}\n",
                phase_name(desired.phase),
                desired.revision
            );
            activity_updates.push_back(Instant::now());
            published_revision = desired.revision;
        }

        if resolve_metadata_after_publish {
            let resolved = resolve_place_metadata(&ctx, desired.request.place_id);
            if ctx.cancel.load(Ordering::Relaxed) {
                continue;
            }
            let cached = place_metadata
                .entry(desired.request.place_id)
                .or_default();
            let mut changed = false;
            if !resolved.name.is_empty() && resolved.name != cached.name {
                cached.name = resolved.name;
                changed = true;
            }
            if !resolved.creator_name.is_empty()
                && resolved.creator_name != cached.creator_name
            {
                cached.creator_name = resolved.creator_name;
                changed = true;
            }
            if !resolved.icon_url.is_empty() && resolved.icon_url != cached.icon_url {
                cached.icon_url = resolved.icon_url;
                changed = true;
            }
            if cached.name.is_empty() || cached.icon_url.is_empty() {
                let delay = place_metadata_retry_delay(cached.failures);
                cached.failures += 1;
                cached.next_attempt = Some(Instant::now() + delay);
                eprint!(
                    "  [discord-rpc] place metadata incomplete; retry in {}s place_id={}\n",
                    delay.as_secs(),
                    desired.request.place_id
                );
            } else {
                cached.failures = 0;
                cached.next_attempt = None;
            }
            if snapshot(&ctx.shared).revision != desired.revision {
                continue;
            }
            if changed
                && (desired.phase == PHASE_JOINING || desired.phase == PHASE_PLAYING)
            {
                // Publish cached metadata through the normal rate limiter.
                published_revision = 0;
                continue;
            }
        }

        let mut event = PollFd {
            fd: descriptor,
            events: POLLIN,
            revents: 0,
        };
        let ready = unsafe { poll(&mut event, 1, 500) };
        if ready < 0 {
            let errno = std::io::Error::last_os_error();
            if errno.raw_os_error() == Some(4) {
                continue;
            }
            unsafe { close(descriptor) };
            descriptor = -1;
            continue;
        }
        if ready > 0 && (event.revents & (POLLERR | POLLHUP | POLLNVAL)) != 0 {
            unsafe { close(descriptor) };
            descriptor = -1;
            continue;
        }
        if ready > 0 && (event.revents & POLLIN) != 0 {
            match read_frame(descriptor) {
                None => {
                    unsafe { close(descriptor) };
                    descriptor = -1;
                }
                Some(frame) if frame.opcode == OP_PING => {
                    if !write_frame(descriptor, OP_PONG, &frame.payload) {
                        unsafe { close(descriptor) };
                        descriptor = -1;
                    }
                }
                Some(frame) if frame.opcode == OP_CLOSE => {
                    unsafe { close(descriptor) };
                    descriptor = -1;
                }
                Some(frame) => log_rpc_error(&frame),
            }
        }
    }
    if descriptor >= 0 {
        set_activity(descriptor, None, nonce);
        unsafe { close(descriptor) };
    }
}

// ------------------------------------------------------------------- FFI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn out_string(text: &str) -> *mut c_char {
    CString::new(text).unwrap_or_default().into_raw()
}

fn fn_from_addr<T>(addr: usize) -> Option<T>
where
    T: Copy,
{
    if addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&addr) })
    }
}

#[no_mangle]
pub extern "C" fn melon_drpc_create(
    config_json: *const c_char,
    resolve_addr: usize,
    resolve_ctx: *mut std::ffi::c_void,
) -> *mut Session {
    if config_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(config_json)).unwrap_or(Value::Null);
    let config = config_from_json(&input);
    let session = Session::new(
        config,
        fn_from_addr(resolve_addr),
        resolve_ctx as usize,
    );
    Box::into_raw(Box::new(session))
}

#[no_mangle]
pub extern "C" fn melon_drpc_start(handle: *mut Session) -> *mut c_char {
    if handle.is_null() {
        return out_string("{\"ok\":false,\"detail\":\"null session\"}");
    }
    let session = unsafe { &*handle };
    let mut detail = String::new();
    let ok = session.start(&mut detail);
    out_string(
        &json!({"ok": ok, "detail": detail}).to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_drpc_stop(handle: *mut Session) {
    if !handle.is_null() {
        unsafe { &*handle }.stop();
    }
}

#[no_mangle]
pub extern "C" fn melon_drpc_destroy(handle: *mut Session) {
    if !handle.is_null() {
        let session = unsafe { Box::from_raw(handle) };
        session.stop();
        drop(session);
    }
}

#[no_mangle]
pub extern "C" fn melon_drpc_reconfigure(
    handle: *mut Session,
    config_json: *const c_char,
) {
    if handle.is_null() || config_json.is_null() {
        return;
    }
    let input: Value =
        serde_json::from_str(&cstr(config_json)).unwrap_or(Value::Null);
    unsafe { &*handle }.reconfigure(config_from_json(&input));
}

#[no_mangle]
pub extern "C" fn melon_drpc_notify(
    handle: *mut Session,
    phase: i32,
    request_json: *const c_char,
) {
    if handle.is_null() {
        return;
    }
    let request = if request_json.is_null() {
        None
    } else {
        let doc: Value =
            serde_json::from_str(&cstr(request_json)).unwrap_or(Value::Null);
        if doc.is_object() {
            // The wrapper sends sanitized markers for the code fields.
            let mut request = request_from_json(&doc);
            let marker = |key: &str| -> bool {
                doc.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
            };
            if marker("reserved_present") {
                request.reserved_server_access_code = "present".to_string();
            }
            if marker("access_present") {
                request.access_code = "present".to_string();
            }
            if marker("link_present") {
                request.link_code = "present".to_string();
            }
            Some(request)
        } else {
            None
        }
    };
    unsafe { &*handle }.notify(phase, request.as_ref());
}

#[no_mangle]
pub extern "C" fn melon_drpc_build_activity(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let config = config_from_json(
        input.get("config").unwrap_or(&Value::Null),
    );
    let phase = input
        .get("phase")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let request = input
        .get("request")
        .filter(|v| v.is_object())
        .map(request_from_json);
    let get_str = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let activity = build_activity(
        &config,
        phase,
        request.as_ref(),
        &get_str("place_name"),
        input
            .get("session_started_at")
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
        &get_str("place_icon_url"),
        &get_str("creator_name"),
    );
    out_string(&activity.to_json().to_string())
}

#[no_mangle]
pub extern "C" fn melon_drpc_is_public_join(request_json: *const c_char) -> i32 {
    if request_json.is_null() {
        return 0;
    }
    let doc: Value =
        serde_json::from_str(&cstr(request_json)).unwrap_or(Value::Null);
    if is_public_discord_join(&request_from_json(&doc)) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn melon_drpc_build_join_url(request_json: *const c_char) -> *mut c_char {
    if request_json.is_null() {
        return out_string("");
    }
    let doc: Value =
        serde_json::from_str(&cstr(request_json)).unwrap_or(Value::Null);
    out_string(&build_join_url(&request_from_json(&doc)))
}

#[no_mangle]
pub extern "C" fn melon_drpc_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::io::IntoRawFd;

    fn request(place_id: i64, instance: &str) -> LaunchRequest {
        LaunchRequest {
            place_id,
            game_instance_id: instance.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn template_rendering() {
        assert_eq!(
            render_presence_template("Playing {place_name}", "Obby", "", ""),
            "Playing Obby"
        );
        // Empty placeholder empties the whole template.
        assert_eq!(
            render_presence_template("by {creator_name}", "Obby", "", ""),
            ""
        );
        // Placeholder text inside a value stays literal (single pass).
        assert_eq!(
            render_presence_template("{place_name}", "{creator_name}", "", "Maker"),
            "{creator_name}"
        );
        assert_eq!(
            render_presence_template("{place_icon}", "", "https://i/x.png", ""),
            "https://i/x.png"
        );
    }

    #[test]
    fn join_url_rules() {
        assert_eq!(
            build_join_url(&request(123, "abc def&x")),
            "https://dissering.github.io/melon/join.html#placeId=123&gameInstanceId=abc%20def%26x"
        );
        assert_eq!(build_join_url(&request(0, "")), "");
        assert_eq!(build_join_url(&request(5, "bad\x01id")), "");
        assert_eq!(build_join_url(&request(5, &"x".repeat(200))), "");
        let mut private = request(5, "inst");
        private.access_code = "secret".to_string();
        assert!(!is_public_discord_join(&private));
        assert!(is_public_discord_join(&request(5, "inst")));
    }

    #[test]
    fn activity_building() {
        let config = RpcConfig::default();
        // Browsing: no place rendering, no timestamp.
        let activity = build_activity(&config, PHASE_BROWSING, None, "Obby", 100, "https://i/x.png", "Maker");
        assert_eq!(activity.details, "Browsing experiences");
        assert_eq!(activity.start_timestamp, None);
        // Playing with metadata.
        let req = request(42, "inst-1");
        let activity = build_activity(
            &config,
            PHASE_PLAYING,
            Some(&req),
            "Mega Obby",
            1_700_000_000,
            "https://i/x.png",
            "Maker",
        );
        assert_eq!(activity.details, "Playing Mega Obby");
        assert_eq!(activity.state, "by Maker");
        assert_eq!(activity.start_timestamp, Some(1_700_000_000));
        assert_eq!(activity.large_image, "https://i/x.png");
        assert_eq!(activity.large_text, "Mega Obby");
        assert_eq!(activity.button_label, "Join Server");
        assert!(activity.button_url.contains("placeId=42"));
        // Hidden place: details fall back to state, no template fields.
        let mut hidden = config.clone();
        hidden.show_place_name = false;
        let activity = build_activity(
            &hidden,
            PHASE_PLAYING,
            Some(&req),
            "Mega Obby",
            1_700_000_000,
            "https://i/x.png",
            "Maker",
        );
        assert_eq!(activity.details, "");
        assert_eq!(activity.state, "");
        assert_eq!(activity.large_image, "");
        // Unsafe large image rejects the whole asset block.
        let activity = build_activity(
            &config,
            PHASE_PLAYING,
            Some(&req),
            "Mega Obby",
            0,
            "http://insecure/x.png",
            "Maker",
        );
        assert_eq!(activity.large_image, "");
        assert_eq!(activity.small_image, "");
        // Roblox's own application id has none of Melon's asset keys.
        let mut roblox_app = config.clone();
        roblox_app.application_id = ROBLOX_APPLICATION_ID.to_string();
        let activity = build_activity(&roblox_app, PHASE_BROWSING, None, "", 0, "", "");
        assert_eq!(activity.small_image, "");
    }

    #[test]
    fn activity_json_omits_empty() {
        let activity = Activity {
            name: "Roblox".to_string(),
            ..Default::default()
        };
        let doc = activity_json(&activity);
        assert_eq!(doc["name"], "Roblox");
        assert!(doc.get("details").is_none());
        assert!(doc.get("assets").is_none());
        assert!(doc.get("buttons").is_none());
    }

    #[test]
    fn retry_delays() {
        assert_eq!(place_metadata_retry_delay(0), Duration::from_secs(10));
        assert_eq!(place_metadata_retry_delay(1), Duration::from_secs(20));
        assert_eq!(place_metadata_retry_delay(4), Duration::from_secs(160));
        assert_eq!(place_metadata_retry_delay(5), Duration::from_secs(300));
        assert_eq!(place_metadata_retry_delay(99), Duration::from_secs(300));
    }

    #[test]
    fn frame_roundtrip_over_socketpair() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let fd_a = a.into_raw_fd();
        let fd_b = b.into_raw_fd();
        assert!(write_frame(fd_a, OP_PING, b"hello"));
        let frame = read_frame(fd_b).unwrap();
        assert_eq!(frame.opcode, OP_PING);
        assert_eq!(frame.payload, b"hello");
        assert!(write_frame(fd_a, OP_CLOSE, b""));
        let frame = read_frame(fd_b).unwrap();
        assert_eq!(frame.opcode, OP_CLOSE);
        assert!(frame.payload.is_empty());
        unsafe {
            close(fd_a);
            close(fd_b);
        }
    }

    #[test]
    fn session_lifecycle_without_discord() {
        // Disabled by policy: start succeeds without a worker.
        let mut config = RpcConfig::default();
        config.enabled = false;
        let session = Session::new(config, None, 0);
        let mut detail = String::new();
        assert!(session.start(&mut detail));
        assert_eq!(detail, "disabled by runtime policy");
        session.stop();

        // No application ID bundled.
        let session = Session::new(RpcConfig::default(), None, 0);
        let mut detail = String::new();
        assert!(!session.start(&mut detail));
        assert_eq!(detail, "no Discord application ID is bundled");

        // With an ID but no Discord socket: worker starts, notify is
        // accepted, and stop joins promptly.
        let mut config = RpcConfig::default();
        config.application_id = "test-app-id".to_string();
        let session = Session::new(config, None, 0);
        let mut detail = String::new();
        assert!(session.start(&mut detail), "{detail}");
        let req = request(42, "inst");
        session.notify(PHASE_PLAYING, Some(&req));
        session.reconfigure(RpcConfig {
            application_id: "other-app".to_string(),
            ..RpcConfig::default()
        });
        let started = Instant::now();
        session.stop();
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
