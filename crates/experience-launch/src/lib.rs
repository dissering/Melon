//! Roblox experience launch parsing: the ExperienceProtocol launch
//! JSON contract, the roblox:// and roblox-player:// URI protocols,
//! and the WebView launchGame command. Rust port of
//! src/runtime/roblox_launch_uri.cc and the parsing half of
//! roblox_experience_launch_bridge.cc. PlaceLauncher URLs are parsed
//! with libcurl's URL API (FFI) exactly as the C++ does; follow-user
//! place resolution arrives via callback.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

pub const MAX_LAUNCH_JSON_BYTES: usize = 64 * 1024;
pub const MAX_LAUNCH_URI_BYTES: usize = 64 * 1024;

const MAX_PARAMETER_COUNT: usize = 64;
const MAX_PARAMETER_KEY_BYTES: usize = 128;
const MAX_PARAMETER_VALUE_BYTES: usize = 16 * 1024;
const MAX_LAUNCH_STRING_BYTES: usize = 16 * 1024;
const MODERN_EXPERIENCE_PREFIX: &str = "//experiences/start?";
const MODERN_DIRECT_PREFIX: &str = "//placeid=";
const PLACE_LAUNCHER_PATH: &str = "/game/placelauncher.ashx";

pub const STATUS_OK: i32 = 0;
pub const STATUS_INVALID: i32 = 1;
pub const STATUS_UNSUPPORTED: i32 = 4;

#[derive(Clone, Debug, Default)]
pub struct LaunchRequest {
    pub place_id: i64,
    pub user_id: i64,
    pub conversation_id: i64,
    pub referred_by_player_id: i64,
    pub game_instance_id: String,
    pub reserved_server_access_code: String,
    pub call_id: String,
    pub referral_page: String,
    pub access_code: String,
    pub link_code: String,
    pub launch_data: String,
    pub event_id: String,
    pub game_join_context: String,
    pub join_attempt_id: String,
    pub join_attempt_origin: String,
    pub iso_context: String,
    pub game_id_to_exclude: String,
    pub canonical_json: String,
}

impl LaunchRequest {
    fn to_json(&self) -> Value {
        json!({
            "place_id": self.place_id,
            "user_id": self.user_id,
            "conversation_id": self.conversation_id,
            "referred_by_player_id": self.referred_by_player_id,
            "game_instance_id": self.game_instance_id,
            "reserved_server_access_code": self.reserved_server_access_code,
            "call_id": self.call_id,
            "referral_page": self.referral_page,
            "access_code": self.access_code,
            "link_code": self.link_code,
            "launch_data": self.launch_data,
            "event_id": self.event_id,
            "game_join_context": self.game_join_context,
            "join_attempt_id": self.join_attempt_id,
            "join_attempt_origin": self.join_attempt_origin,
            "iso_context": self.iso_context,
            "game_id_to_exclude": self.game_id_to_exclude,
            "canonical_json": self.canonical_json,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ParseError {
    pub code: i32,
    pub message: String,
}

impl ParseError {
    fn invalid(message: &str) -> ParseError {
        ParseError {
            code: STATUS_INVALID,
            message: message.to_string(),
        }
    }
    fn invalid_owned(message: String) -> ParseError {
        ParseError {
            code: STATUS_INVALID,
            message,
        }
    }
}

type Result<T> = std::result::Result<T, ParseError>;

fn read_optional_integer(
    object: &Value,
    name: &str,
    value: &mut i64,
) -> Result<()> {
    let Some(found) = object.get(name).filter(|v| !v.is_null()) else {
        return Ok(());
    };
    if let Some(signed) = found.as_i64() {
        *value = signed;
        return Ok(());
    }
    if let Some(unsigned) = found.as_u64() {
        if unsigned > i64::MAX as u64 {
            return Err(ParseError::invalid_owned(format!(
                "experience launch integer is out of range: {name}"
            )));
        }
        *value = unsigned as i64;
        return Ok(());
    }
    Err(ParseError::invalid_owned(format!(
        "experience launch field is not an integer: {name}"
    )))
}

fn read_optional_string(object: &Value, name: &str, value: &mut String) -> Result<()> {
    let Some(found) = object.get(name).filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let Some(text) = found.as_str() else {
        return Err(ParseError::invalid_owned(format!(
            "experience launch field is not a string: {name}"
        )));
    };
    if text.len() > MAX_LAUNCH_STRING_BYTES {
        return Err(ParseError::invalid_owned(format!(
            "experience launch field is too large: {name}"
        )));
    }
    *value = text.to_string();
    Ok(())
}

pub fn parse_launch_json(text: &str) -> Result<LaunchRequest> {
    if text.is_empty() || text.len() > MAX_LAUNCH_JSON_BYTES {
        return Err(ParseError::invalid(
            "experience launch JSON size is invalid",
        ));
    }
    let document: Value =
        serde_json::from_str(text).unwrap_or(Value::Null);
    if !document.is_object() {
        return Err(ParseError::invalid(
            "experience launch payload is not a JSON object",
        ));
    }
    let mut parsed = LaunchRequest::default();
    read_optional_integer(&document, "placeId", &mut parsed.place_id)?;
    read_optional_integer(&document, "userId", &mut parsed.user_id)?;
    read_optional_integer(&document, "conversationId", &mut parsed.conversation_id)?;
    read_optional_integer(
        &document,
        "referredByPlayerId",
        &mut parsed.referred_by_player_id,
    )?;
    const STRING_FIELDS: [(&str, fn(&mut LaunchRequest) -> &mut String); 13] = [
        ("gameInstanceId", |r| &mut r.game_instance_id),
        ("reservedServerAccessCode", |r| {
            &mut r.reserved_server_access_code
        }),
        ("callId", |r| &mut r.call_id),
        ("referralPage", |r| &mut r.referral_page),
        ("accessCode", |r| &mut r.access_code),
        ("linkCode", |r| &mut r.link_code),
        ("launchData", |r| &mut r.launch_data),
        ("eventId", |r| &mut r.event_id),
        ("gameJoinContext", |r| &mut r.game_join_context),
        ("joinAttemptId", |r| &mut r.join_attempt_id),
        ("joinAttemptOrigin", |r| &mut r.join_attempt_origin),
        ("isoContext", |r| &mut r.iso_context),
        ("gameIdToExclude", |r| &mut r.game_id_to_exclude),
    ];
    for (name, member) in STRING_FIELDS {
        read_optional_string(&document, name, member(&mut parsed))?;
    }
    // This matches APK ug.l: a launch must identify a place or a user.
    // Melon currently supports place joins only, so reject follow-user
    // requests at the boundary rather than silently launching place 0.
    if parsed.place_id <= 0 {
        return Err(ParseError::invalid(
            "experience launch requires a positive placeId",
        ));
    }
    if parsed.user_id < 0 || parsed.conversation_id < 0 || parsed.referred_by_player_id < 0 {
        return Err(ParseError::invalid(
            "experience launch identifiers cannot be negative",
        ));
    }
    parsed.canonical_json = document.to_string();
    if parsed.canonical_json.len() > MAX_LAUNCH_JSON_BYTES {
        return Err(ParseError::invalid(
            "canonical experience launch JSON is too large",
        ));
    }
    Ok(parsed)
}

pub fn make_game_join_request(request_id: u64, request: &LaunchRequest) -> Value {
    json!({
        "request_id": request_id,
        "place_id": request.place_id,
        "canonical_json": request.canonical_json,
    })
}

// ------------------------------------------------------------- URI parsing --

#[derive(Default)]
struct LaunchFields {
    place_id: i64,
    user_id: i64,
    conversation_id: i64,
    referred_by_player_id: i64,
    request_type: String,
    game_instance_id: String,
    reserved_server_access_code: String,
    call_id: String,
    referral_page: String,
    access_code: String,
    link_code: String,
    launch_data: String,
    event_id: String,
    game_join_context: String,
    join_attempt_id: String,
    join_attempt_origin: String,
    iso_context: String,
    seen_fields: BTreeSet<String>,
}

fn ascii_lower(value: &str) -> String {
    value.to_ascii_lowercase()
}

fn contains_control_bytes(value: &[u8]) -> bool {
    value.iter().any(|b| *b < 0x20 || *b == 0x7f)
}

fn is_valid_utf8(value: &[u8]) -> bool {
    let mut index = 0usize;
    while index < value.len() {
        let first = value[index];
        if first <= 0x7f {
            index += 1;
            continue;
        }
        let (continuation_count, mut code_point) = if (0xc2..=0xdf).contains(&first) {
            (1usize, (first & 0x1f) as u32)
        } else if (0xe0..=0xef).contains(&first) {
            (2usize, (first & 0x0f) as u32)
        } else if (0xf0..=0xf4).contains(&first) {
            (3usize, (first & 0x07) as u32)
        } else {
            return false;
        };
        if index + continuation_count >= value.len() {
            return false;
        }
        for offset in 1..=continuation_count {
            let continuation = value[index + offset];
            if continuation & 0xc0 != 0x80 {
                return false;
            }
            code_point = (code_point << 6) | (continuation & 0x3f) as u32;
        }
        if (continuation_count == 2 && code_point < 0x800)
            || (continuation_count == 3 && code_point < 0x10000)
            || (0xd800..=0xdfff).contains(&code_point)
            || code_point > 0x10ffff
        {
            return false;
        }
        index += continuation_count + 1;
    }
    true
}

fn hex_digit_value(character: u8) -> Option<u8> {
    match character {
        b'0'..=b'9' => Some(character - b'0'),
        b'a'..=b'f' => Some(character - b'a' + 10),
        b'A'..=b'F' => Some(character - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(encoded: &[u8], plus_as_space: bool) -> Result<String> {
    if encoded.len() > MAX_PARAMETER_VALUE_BYTES {
        return Err(ParseError::invalid(
            "Roblox launch parameter size is invalid",
        ));
    }
    let mut decoded: Vec<u8> = Vec::with_capacity(encoded.len());
    let mut index = 0usize;
    while index < encoded.len() {
        let mut value = encoded[index];
        if encoded[index] == b'%' {
            if index + 2 >= encoded.len() {
                return Err(ParseError::invalid(
                    "Roblox launch URI contains invalid percent encoding",
                ));
            }
            let high = hex_digit_value(encoded[index + 1]);
            let low = hex_digit_value(encoded[index + 2]);
            let (Some(high), Some(low)) = (high, low) else {
                return Err(ParseError::invalid(
                    "Roblox launch URI contains invalid percent encoding",
                ));
            };
            value = (high << 4) | low;
            index += 2;
        } else if encoded[index] == b'+' && plus_as_space {
            value = b' ';
        }
        if value < 0x20 || value == 0x7f {
            return Err(ParseError::invalid(
                "Roblox launch URI contains a control byte",
            ));
        }
        decoded.push(value);
        index += 1;
    }
    if decoded.len() > MAX_PARAMETER_VALUE_BYTES || !is_valid_utf8(&decoded) {
        return Err(ParseError::invalid(
            "Roblox launch parameter is not bounded UTF-8",
        ));
    }
    Ok(String::from_utf8_lossy(&decoded).to_string())
}

fn read_decimal_integer(
    value: &str,
    field_name: &str,
    allow_zero: bool,
) -> Result<i64> {
    let invalid = || {
        ParseError::invalid_owned(format!(
            "Roblox launch integer is invalid: {field_name}"
        ))
    };
    if value.is_empty() || value.starts_with('+') || value.starts_with('-') {
        return Err(invalid());
    }
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let parsed: i64 = value.parse().map_err(|_| invalid())?;
    if parsed < 0 || (!allow_zero && parsed == 0) {
        return Err(invalid());
    }
    Ok(parsed)
}

fn remember_field(canonical_name: &str, fields: &mut LaunchFields) -> Result<()> {
    if !fields.seen_fields.insert(canonical_name.to_string()) {
        return Err(ParseError::invalid(
            "Roblox launch URI repeats a singleton field",
        ));
    }
    Ok(())
}

fn assign_field(
    raw_key: &str,
    mut value: String,
    decode_modern_launch_data: bool,
    fields: &mut LaunchFields,
) -> Result<()> {
    if raw_key.is_empty() || raw_key.len() > MAX_PARAMETER_KEY_BYTES {
        return Err(ParseError::invalid(
            "Roblox launch parameter key is invalid",
        ));
    }
    let key = ascii_lower(raw_key);
    let canonical_key: &str = match key.as_str() {
        "request" => "request",
        "placeid" => "placeId",
        "userid" => "userId",
        "conversationid" => "conversationId",
        "referredbyplayerid" => "referredByPlayerId",
        "gameid" | "gameinstanceid" | "instanceid" => "gameInstanceId",
        "reservedserveraccesscode" => "reservedServerAccessCode",
        "callid" => "callId",
        "referralpage" => "referralPage",
        "accesscode" => "accessCode",
        "linkcode" | "privateserverlinkcode" => "linkCode",
        "launchdata" => "launchData",
        "eventid" => "eventId",
        "gamejoincontext" => "gameJoinContext",
        "joinattemptid" => "joinAttemptId",
        "joinattemptorigin" => "joinAttemptOrigin",
        "isocontext" => "isoContext",
        _ => return Ok(()),
    };
    remember_field(canonical_key, fields)?;
    if canonical_key == "launchData"
        && decode_modern_launch_data
        && value.contains('%')
    {
        value = percent_decode(value.as_bytes(), false)?;
    }
    match canonical_key {
        "request" => fields.request_type = value,
        "placeId" => fields.place_id = read_decimal_integer(&value, "placeId", false)?,
        "userId" => fields.user_id = read_decimal_integer(&value, "userId", true)?,
        "conversationId" => {
            fields.conversation_id =
                read_decimal_integer(&value, "conversationId", true)?;
        }
        "referredByPlayerId" => {
            fields.referred_by_player_id =
                read_decimal_integer(&value, "referredByPlayerId", true)?;
        }
        "gameInstanceId" => fields.game_instance_id = value,
        "reservedServerAccessCode" => fields.reserved_server_access_code = value,
        "callId" => fields.call_id = value,
        "referralPage" => fields.referral_page = value,
        "accessCode" => fields.access_code = value,
        "linkCode" => fields.link_code = value,
        "launchData" => fields.launch_data = value,
        "eventId" => fields.event_id = value,
        "gameJoinContext" => fields.game_join_context = value,
        "joinAttemptId" => fields.join_attempt_id = value,
        "joinAttemptOrigin" => fields.join_attempt_origin = value,
        "isoContext" => fields.iso_context = value,
        _ => unreachable!(),
    }
    Ok(())
}

fn parse_query(
    query: &str,
    decode_modern_launch_data: bool,
    fields: &mut LaunchFields,
) -> Result<()> {
    if query.is_empty() {
        return Err(ParseError::invalid("Roblox launch URI query is missing"));
    }
    let mut count = 0usize;
    let mut begin = 0usize;
    loop {
        count += 1;
        if count > MAX_PARAMETER_COUNT {
            return Err(ParseError::invalid(
                "Roblox launch URI has too many parameters",
            ));
        }
        let end = query[begin..].find('&').map(|p| begin + p);
        let pair = &query[begin..end.unwrap_or(query.len())];
        if pair.is_empty() {
            return Err(ParseError::invalid(
                "Roblox launch URI contains an empty parameter",
            ));
        }
        let Some(equals) = pair.find('=') else {
            return Err(ParseError::invalid(
                "Roblox launch URI parameter has no value",
            ));
        };
        if equals == 0 {
            return Err(ParseError::invalid(
                "Roblox launch URI parameter has no value",
            ));
        }
        let key = percent_decode(&pair.as_bytes()[..equals], true)?;
        let value = percent_decode(&pair.as_bytes()[equals + 1..], true)?;
        assign_field(&key, value, decode_modern_launch_data, fields)?;
        match end {
            None => break,
            Some(at) => begin = at + 1,
        }
        if begin > query.len() {
            break;
        }
    }
    Ok(())
}

// ---------------------------------------------------------- libcurl URLs --

extern "C" {
    fn curl_url() -> *mut std::ffi::c_void;
    fn curl_url_cleanup(handle: *mut std::ffi::c_void);
    fn curl_url_set(
        handle: *mut std::ffi::c_void,
        part: i32,
        url: *const c_char,
        flags: u32,
    ) -> i32;
    fn curl_url_get(
        handle: *mut std::ffi::c_void,
        part: i32,
        out: *mut *mut c_char,
        flags: u32,
    ) -> i32;
    fn curl_free(p: *mut std::ffi::c_void);
}

const CURLUE_OK: i32 = 0;
const CURLUPART_URL: i32 = 0;
const CURLUPART_SCHEME: i32 = 1;
const CURLUPART_USER: i32 = 2;
const CURLUPART_PASSWORD: i32 = 3;
const CURLUPART_HOST: i32 = 5;
const CURLUPART_PORT: i32 = 6;
const CURLUPART_PATH: i32 = 7;
const CURLUPART_QUERY: i32 = 8;
const CURLUPART_FRAGMENT: i32 = 9;
const CURLU_NON_SUPPORT_SCHEME: u32 = 1 << 3;
const CURLU_PATH_AS_IS: u32 = 1 << 4;

struct CurlUrl(*mut std::ffi::c_void);

impl Drop for CurlUrl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { curl_url_cleanup(self.0) };
        }
    }
}

fn curl_url_get_string(handle: *mut std::ffi::c_void, part: i32) -> Option<String> {
    let mut value: *mut c_char = std::ptr::null_mut();
    let rc = unsafe { curl_url_get(handle, part, &mut value, 0) };
    if rc != CURLUE_OK || value.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(value) }.to_string_lossy().to_string();
    unsafe { curl_free(value as *mut _) };
    Some(text)
}

fn get_required_url_part(
    handle: *mut std::ffi::c_void,
    part: i32,
    label: &str,
) -> Result<String> {
    match curl_url_get_string(handle, part) {
        Some(text) => Ok(text),
        None => Err(ParseError::invalid_owned(format!(
            "Roblox PlaceLauncher URL has no {label}"
        ))),
    }
}

fn has_url_part(handle: *mut std::ffi::c_void, part: i32) -> bool {
    curl_url_get_string(handle, part)
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}

fn is_valid_locale_segment(locale: &str) -> bool {
    let lower_alpha = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase());
    match locale.find('-') {
        None => {
            (2..=3).contains(&locale.len())
                && locale.bytes().all(|b| b.is_ascii_lowercase())
        }
        Some(dash) => {
            let primary = &locale[..dash];
            let subtag = &locale[dash + 1..];
            (2..=3).contains(&primary.len())
                && (2..=4).contains(&subtag.len())
                && lower_alpha(primary)
                && lower_alpha(subtag)
        }
    }
}

fn is_allowed_place_launcher_path(path: &str) -> bool {
    let normalized = ascii_lower(path);
    if normalized == PLACE_LAUNCHER_PATH {
        return true;
    }
    if normalized.len() <= PLACE_LAUNCHER_PATH.len() + 1 || !normalized.starts_with('/') {
        return false;
    }
    if !normalized.ends_with(PLACE_LAUNCHER_PATH) {
        return false;
    }
    let locale = &normalized[1..normalized.len() - PLACE_LAUNCHER_PATH.len()];
    is_valid_locale_segment(locale)
}

fn parse_place_launcher_url(launcher_url: &str, fields: &mut LaunchFields) -> Result<()> {
    if launcher_url.is_empty()
        || launcher_url.len() > MAX_LAUNCH_URI_BYTES
        || contains_control_bytes(launcher_url.as_bytes())
        || !is_valid_utf8(launcher_url.as_bytes())
    {
        return Err(ParseError::invalid(
            "Roblox PlaceLauncher URL is invalid",
        ));
    }
    let parsed = CurlUrl(unsafe { curl_url() });
    let owned = CString::new(launcher_url).unwrap_or_default();
    if parsed.0.is_null()
        || unsafe {
            curl_url_set(
                parsed.0,
                CURLUPART_URL,
                owned.as_ptr(),
                CURLU_NON_SUPPORT_SCHEME | CURLU_PATH_AS_IS,
            )
        } != CURLUE_OK
    {
        return Err(ParseError::invalid(
            "Roblox PlaceLauncher URL cannot be parsed",
        ));
    }
    let scheme = get_required_url_part(parsed.0, CURLUPART_SCHEME, "scheme")?;
    let host = get_required_url_part(parsed.0, CURLUPART_HOST, "host")?;
    let path = get_required_url_part(parsed.0, CURLUPART_PATH, "path")?;
    let query = get_required_url_part(parsed.0, CURLUPART_QUERY, "query")?;
    let normalized_host = ascii_lower(&host);
    if ascii_lower(&scheme) != "https"
        || !matches!(
            normalized_host.as_str(),
            "www.roblox.com" | "roblox.com" | "assetgame.roblox.com"
        )
        || !is_allowed_place_launcher_path(&path)
        || has_url_part(parsed.0, CURLUPART_USER)
        || has_url_part(parsed.0, CURLUPART_PASSWORD)
        || has_url_part(parsed.0, CURLUPART_FRAGMENT)
    {
        return Err(ParseError::invalid(
            "Roblox PlaceLauncher URL origin or path is not allowed",
        ));
    }
    if let Some(port) = curl_url_get_string(parsed.0, CURLUPART_PORT) {
        if port != "443" {
            return Err(ParseError::invalid(
                "Roblox PlaceLauncher URL port is not allowed",
            ));
        }
    }
    parse_query(&query, false, fields)
}

fn parse_classic(payload: &str, fields: &mut LaunchFields) -> Result<()> {
    if payload.is_empty() {
        return Err(ParseError::invalid(
            "Roblox player launch payload is missing",
        ));
    }
    let mut begin = 0usize;
    let mut count = 0usize;
    let mut version_seen = false;
    let mut launch_mode_seen = false;
    let mut launcher_url_seen = false;
    let mut launcher_url = String::new();
    loop {
        count += 1;
        if count > MAX_PARAMETER_COUNT {
            return Err(ParseError::invalid(
                "Roblox player launch payload has too many fields",
            ));
        }
        let end = payload[begin..].find('+').map(|p| begin + p);
        let field = &payload[begin..end.unwrap_or(payload.len())];
        if field.len() > MAX_PARAMETER_KEY_BYTES + 1 + MAX_PARAMETER_VALUE_BYTES {
            return Err(ParseError::invalid(
                "Roblox player launch field is too large",
            ));
        }
        if !version_seen {
            if field != "1" {
                return Err(ParseError::invalid(
                    "Roblox player launch version is unsupported",
                ));
            }
            version_seen = true;
        } else {
            let Some(colon) = field.find(':').filter(|c| *c != 0) else {
                return Err(ParseError::invalid(
                    "Roblox player launch field is malformed",
                ));
            };
            let key = ascii_lower(&field[..colon]);
            let encoded_value = &field[colon + 1..];
            if key == "launchmode" {
                if launch_mode_seen {
                    return Err(ParseError::invalid(
                        "Roblox player launch repeats launchmode",
                    ));
                }
                launch_mode_seen = true;
                let launch_mode = percent_decode(encoded_value.as_bytes(), false)?;
                if ascii_lower(&launch_mode) != "play" {
                    return Err(ParseError::invalid(
                        "Roblox player launch mode is unsupported",
                    ));
                }
            } else if key == "placelauncherurl" {
                if launcher_url_seen {
                    return Err(ParseError::invalid(
                        "Roblox player launch repeats PlaceLauncher URL",
                    ));
                }
                launcher_url_seen = true;
                launcher_url = percent_decode(encoded_value.as_bytes(), false)?;
            }
            // gameinfo is an authentication ticket. Unknown outer
            // metadata, including gameinfo and browsertrackerid, is
            // never decoded or retained.
        }
        match end {
            None => break,
            Some(at) => begin = at + 1,
        }
        if begin > payload.len() {
            break;
        }
    }
    if !version_seen || !launch_mode_seen || !launcher_url_seen {
        return Err(ParseError::invalid(
            "Roblox player launch contract is incomplete",
        ));
    }
    parse_place_launcher_url(&launcher_url, fields)?;
    if fields.request_type.is_empty() {
        return Err(ParseError::invalid(
            "Roblox PlaceLauncher request type is missing",
        ));
    }
    Ok(())
}

fn validate_selector(fields: &LaunchFields) -> Result<()> {
    let private_join = !fields.access_code.is_empty() || !fields.link_code.is_empty();
    let selectors = [
        fields.user_id > 0,
        fields.conversation_id > 0,
        private_join,
        !fields.game_instance_id.is_empty(),
        !fields.reserved_server_access_code.is_empty(),
    ];
    let selector_count = selectors.iter().filter(|s| **s).count();
    if selector_count > 1 {
        return Err(ParseError::invalid(
            "Roblox launch URI contains conflicting join selectors",
        ));
    }
    if fields.request_type.is_empty() {
        return Ok(());
    }
    let request = ascii_lower(&fields.request_type);
    match request.as_str() {
        "requestgame" => {
            if selector_count == 0 {
                Ok(())
            } else {
                Err(ParseError::invalid(
                    "RequestGame contains a non-public join selector",
                ))
            }
        }
        "requestgamejob" => {
            if selector_count == 0 || !fields.game_instance_id.is_empty() {
                Ok(())
            } else {
                Err(ParseError::invalid(
                    "RequestGameJob contains a non-public join selector",
                ))
            }
        }
        "requestprivategame" => {
            if private_join || !fields.reserved_server_access_code.is_empty() {
                Ok(())
            } else {
                Err(ParseError::invalid(
                    "RequestPrivateGame requires an access code",
                ))
            }
        }
        "requestplaytogethergame" => {
            if fields.conversation_id > 0 {
                Ok(())
            } else {
                Err(ParseError::invalid(
                    "RequestPlayTogetherGame requires a conversation",
                ))
            }
        }
        // RequestFollowUser support: MakeRequest has already resolved
        // user_id -> place_id and cleared user_id, so check the
        // resolved place_id here rather than the now-zeroed user_id.
        "requestfollowuser" => {
            if fields.place_id > 0 {
                Ok(())
            } else {
                Err(ParseError::invalid(
                    "RequestFollowUser could not resolve a place",
                ))
            }
        }
        _ => Err(ParseError::invalid(
            "Roblox PlaceLauncher request type is unsupported",
        )),
    }
}

pub type ResolveFollowUserFn =
    unsafe extern "C" fn(i64, *mut std::ffi::c_void) -> *mut c_char;

#[derive(Clone, Debug, Default)]
pub struct ResolvedFollowUser {
    pub place_id: i64,
    pub game_instance_id: String,
}

fn make_request(
    fields_in: &LaunchFields,
    resolve: Option<ResolveFollowUserFn>,
    resolve_ctx: *mut std::ffi::c_void,
) -> Result<LaunchRequest> {
    let mut fields = LaunchFields {
        place_id: fields_in.place_id,
        user_id: fields_in.user_id,
        conversation_id: fields_in.conversation_id,
        referred_by_player_id: fields_in.referred_by_player_id,
        request_type: fields_in.request_type.clone(),
        game_instance_id: fields_in.game_instance_id.clone(),
        reserved_server_access_code: fields_in.reserved_server_access_code.clone(),
        call_id: fields_in.call_id.clone(),
        referral_page: fields_in.referral_page.clone(),
        access_code: fields_in.access_code.clone(),
        link_code: fields_in.link_code.clone(),
        launch_data: fields_in.launch_data.clone(),
        event_id: fields_in.event_id.clone(),
        game_join_context: fields_in.game_join_context.clone(),
        join_attempt_id: fields_in.join_attempt_id.clone(),
        join_attempt_origin: fields_in.join_attempt_origin.clone(),
        iso_context: fields_in.iso_context.clone(),
        seen_fields: fields_in.seen_fields.clone(),
    };
    let is_follow_user = ascii_lower(&fields.request_type) == "requestfollowuser";
    if fields.place_id <= 0 && !is_follow_user {
        return Err(ParseError::invalid(
            "Roblox launch URI requires a positive placeId",
        ));
    }
    if fields.place_id <= 0 && is_follow_user {
        let Some(resolve_fn) = resolve else {
            return Err(ParseError {
                code: STATUS_INVALID,
                message: "RequestFollowUser could not resolve a place".to_string(),
            });
        };
        let raw = unsafe { resolve_fn(fields.user_id, resolve_ctx) };
        if raw.is_null() {
            return Err(ParseError {
                code: STATUS_INVALID,
                message: "RequestFollowUser could not resolve a place".to_string(),
            });
        }
        let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
        unsafe {
            let _ = CString::from_raw(raw);
        }
        let doc: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let code = doc.get("code").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
        let error = doc
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if code != 0 {
            return Err(ParseError {
                code,
                message: error,
            });
        }
        fields.place_id = doc
            .get("place_id")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let resolved_instance = doc
            .get("game_instance_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !resolved_instance.is_empty() {
            fields.game_instance_id = resolved_instance;
        }
        // user_id was only needed to resolve which place to join;
        // clear it so ValidateSelector does not see two conflicting
        // selectors.
        fields.user_id = 0;
    }
    validate_selector(&fields)?;
    let mut document = json!({"placeId": fields.place_id});
    let add_integer = |document: &mut Value, name: &str, value: i64| {
        if value > 0 {
            document[name] = json!(value);
        }
    };
    let add_string = |document: &mut Value, name: &str, value: &str| {
        if !value.is_empty() {
            document[name] = Value::String(value.to_string());
        }
    };
    add_integer(&mut document, "userId", fields.user_id);
    add_integer(&mut document, "conversationId", fields.conversation_id);
    add_integer(
        &mut document,
        "referredByPlayerId",
        fields.referred_by_player_id,
    );
    add_string(&mut document, "gameInstanceId", &fields.game_instance_id);
    add_string(
        &mut document,
        "reservedServerAccessCode",
        &fields.reserved_server_access_code,
    );
    add_string(&mut document, "callId", &fields.call_id);
    add_string(&mut document, "referralPage", &fields.referral_page);
    add_string(&mut document, "accessCode", &fields.access_code);
    add_string(&mut document, "linkCode", &fields.link_code);
    add_string(&mut document, "launchData", &fields.launch_data);
    add_string(&mut document, "eventId", &fields.event_id);
    add_string(&mut document, "gameJoinContext", &fields.game_join_context);
    add_string(&mut document, "joinAttemptId", &fields.join_attempt_id);
    add_string(
        &mut document,
        "joinAttemptOrigin",
        &fields.join_attempt_origin,
    );
    add_string(&mut document, "isoContext", &fields.iso_context);
    parse_launch_json(&document.to_string())
}

fn parse_modern(payload: &str, fields: &mut LaunchFields) -> Result<()> {
    let lowered_prefix_len = MODERN_EXPERIENCE_PREFIX.len();
    let (query, decode_launch_data_twice) =
        if payload.len() > lowered_prefix_len
            && ascii_lower(&payload[..lowered_prefix_len]) == MODERN_EXPERIENCE_PREFIX
        {
            (&payload[lowered_prefix_len..], true)
        } else if payload.len() >= MODERN_DIRECT_PREFIX.len()
            && ascii_lower(&payload[..MODERN_DIRECT_PREFIX.len()]) == MODERN_DIRECT_PREFIX
        {
            // Roblox's documented direct-app form is
            // roblox://placeId=<id>&..., without a '?' separator.
            (&payload[2..], false)
        } else {
            return Err(ParseError::invalid("Roblox launch path is unsupported"));
        };
    if query.contains('#') {
        return Err(ParseError::invalid(
            "Roblox launch URI contains an unsupported fragment",
        ));
    }
    parse_query(query, decode_launch_data_twice, fields)
}

pub fn parse_launch_uri(
    uri: &str,
    resolve: Option<ResolveFollowUserFn>,
    resolve_ctx: *mut std::ffi::c_void,
) -> Result<LaunchRequest> {
    if uri.is_empty()
        || uri.len() > MAX_LAUNCH_URI_BYTES
        || contains_control_bytes(uri.as_bytes())
        || !is_valid_utf8(uri.as_bytes())
    {
        return Err(ParseError::invalid(
            "Roblox launch URI size or encoding is invalid",
        ));
    }
    let Some(colon) = uri.find(':').filter(|c| *c != 0) else {
        return Err(ParseError::invalid(
            "Roblox launch URI has no supported scheme",
        ));
    };
    let scheme = ascii_lower(&uri[..colon]);
    let payload = &uri[colon + 1..];
    let mut fields = LaunchFields::default();
    if scheme == "roblox-player" {
        parse_classic(payload, &mut fields)?;
    } else if scheme == "roblox" {
        parse_modern(payload, &mut fields)?;
    } else {
        return Err(ParseError::invalid(
            "Roblox launch URI scheme is unsupported",
        ));
    }
    make_request(&fields, resolve, resolve_ctx)
}

pub fn parse_webview_launch_game(
    command: &str,
    resolve: Option<ResolveFollowUserFn>,
    resolve_ctx: *mut std::ffi::c_void,
) -> Result<LaunchRequest> {
    let document: Value = if command.len() <= MAX_LAUNCH_URI_BYTES {
        serde_json::from_str(command).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let is_launch_game = document.is_object()
        && document
            .get("functionName")
            .and_then(|v| v.as_str())
            == Some("launchGame");
    if !is_launch_game {
        return Err(ParseError {
            code: STATUS_UNSUPPORTED,
            message: "WebView command is not launchGame".to_string(),
        });
    }
    let Some(params) = document.get("params").filter(|v| v.is_object()) else {
        return Err(ParseError::invalid("Roblox launchGame has no params"));
    };
    let Some(launch) = params.get("request").filter(|v| v.is_object()) else {
        return Err(ParseError::invalid("Roblox launchGame has no request"));
    };
    if launch.as_object().map(|o| o.len()).unwrap_or(0) > MAX_PARAMETER_COUNT {
        return Err(ParseError::invalid(
            "Roblox launchGame request has too many fields",
        ));
    }
    let mut fields = LaunchFields::default();
    // nlohmann::json object iteration is key-sorted; serde_json's
    // default map is sorted too, so duplicate-detection order matches.
    for (key, value) in launch.as_object().unwrap() {
        let text = if let Some(s) = value.as_str() {
            s.to_string()
        } else if let Some(unsigned) = value.as_u64() {
            unsigned.to_string()
        } else {
            continue;
        };
        if text.len() > MAX_PARAMETER_VALUE_BYTES || contains_control_bytes(text.as_bytes()) {
            return Err(ParseError::invalid(
                "Roblox launchGame field is invalid",
            ));
        }
        let assign_key = if key == "requestType" { "request" } else { key.as_str() };
        assign_field(assign_key, text, false, &mut fields)?;
    }
    if fields.request_type.is_empty() {
        return Err(ParseError::invalid(
            "Roblox launchGame request type is missing",
        ));
    }
    make_request(&fields, resolve, resolve_ctx)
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

fn outcome_json(result: Result<LaunchRequest>) -> String {
    match result {
        Ok(request) => json!({
            "code": STATUS_OK,
            "error": "",
            "request": request.to_json(),
        }),
        Err(error) => json!({
            "code": error.code,
            "error": error.message,
            "request": Value::Null,
        }),
    }
    .to_string()
}

#[no_mangle]
pub extern "C" fn melon_exp_parse_launch_json(text: *const c_char) -> *mut c_char {
    if text.is_null() {
        return out_string(
            &json!({
                "code": STATUS_INVALID,
                "error": "experience launch payload is not a JSON object",
                "request": Value::Null,
            })
            .to_string(),
        );
    }
    out_string(&outcome_json(parse_launch_json(&cstr(text))))
}

#[no_mangle]
pub extern "C" fn melon_exp_parse_launch_uri(
    uri: *const c_char,
    resolve_addr: usize,
    resolve_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if uri.is_null() {
        return std::ptr::null_mut();
    }
    out_string(&outcome_json(parse_launch_uri(
        &cstr(uri),
        fn_from_addr(resolve_addr),
        resolve_ctx,
    )))
}

#[no_mangle]
pub extern "C" fn melon_exp_parse_webview_launch_game(
    command: *const c_char,
    resolve_addr: usize,
    resolve_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if command.is_null() {
        return std::ptr::null_mut();
    }
    out_string(&outcome_json(parse_webview_launch_game(
        &cstr(command),
        fn_from_addr(resolve_addr),
        resolve_ctx,
    )))
}

#[no_mangle]
pub extern "C" fn melon_exp_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_uri(uri: &str) -> std::result::Result<LaunchRequest, ParseError> {
        parse_launch_uri(uri, None, std::ptr::null_mut())
    }

    #[test]
    fn modern_placeid_form() {
        let request = parse_uri("roblox://placeId=920587237&launchData=%7B%22a%22%3A1%7D").unwrap();
        assert_eq!(request.place_id, 920587237);
        // Direct form: launchData is decoded once by ParseQuery (no second pass).
        assert_eq!(request.launch_data, "{\"a\":1}");
        assert!(request.canonical_json.contains("\"placeId\":920587237"));
    }

    #[test]
    fn modern_experience_form_decodes_launch_data() {
        let request = parse_uri(
            "roblox://experiences/start?placeId=1818&requestType=RequestGame&launchData=%257B%2522x%2522%257D",
        )
        .unwrap();
        assert_eq!(request.place_id, 1818);
        assert_eq!(request.launch_data, "{\"x\"}");
    }

    #[test]
    fn classic_player_form() {
        let launcher = "https%3A%2F%2Fwww.roblox.com%2Fgame%2Fplacelauncher.ashx%3Frequest%3DRequestGame%26placeId%3D2753915626";
        let uri = format!(
            "roblox-player:1+launchmode:play+placelauncherurl:{launcher}+gameinfo:ticket"
        );
        let request = parse_uri(&uri).unwrap();
        assert_eq!(request.place_id, 2753915626);
    }

    #[test]
    fn classic_rejects_bad_launcher_origin() {
        let launcher = "https%3A%2F%2Fevil.example.com%2Fgame%2Fplacelauncher.ashx%3Frequest%3DRequestGame%26placeId%3D1";
        let uri = format!(
            "roblox-player:1+launchmode:play+placelauncherurl:{launcher}"
        );
        let error = parse_uri(&uri).unwrap_err();
        assert_eq!(error.message, "Roblox PlaceLauncher URL origin or path is not allowed");
    }

    #[test]
    fn selector_conflicts() {
        let error = parse_uri(
            "roblox://placeId=5&userId=9&gameInstanceId=abc&request=RequestGameJob",
        )
        .unwrap_err();
        assert_eq!(error.message, "Roblox launch URI contains conflicting join selectors");
        // The query canonical key for the request type is "request";
        // "requestType" is ignored by AssignField (as in C++).
        let error = parse_uri("roblox://placeId=5&accessCode=x&request=RequestGame").unwrap_err();
        assert_eq!(error.message, "RequestGame contains a non-public join selector");
        let ok = parse_uri("roblox://placeId=5&accessCode=x&request=RequestPrivateGame").unwrap();
        assert_eq!(ok.access_code, "x");
        let error = parse_uri("roblox://placeId=5&request=RequestPrivateGame").unwrap_err();
        assert_eq!(error.message, "RequestPrivateGame requires an access code");
    }

    #[test]
    fn duplicate_and_bad_fields() {
        let error = parse_uri("roblox://placeId=5&placeid=6").unwrap_err();
        assert_eq!(error.message, "Roblox launch URI repeats a singleton field");
        let error = parse_uri("roblox://placeId=abc").unwrap_err();
        assert_eq!(error.message, "Roblox launch integer is invalid: placeId");
        let error = parse_uri("roblox://placeId=0").unwrap_err();
        assert_eq!(error.message, "Roblox launch integer is invalid: placeId");
        let error = parse_uri("roblox://placeId=%zz").unwrap_err();
        assert_eq!(error.message, "Roblox launch URI contains invalid percent encoding");
        let error = parse_uri("https://placeId=5").unwrap_err();
        assert_eq!(error.message, "Roblox launch URI scheme is unsupported");
        let error = parse_uri("roblox://experiences/start?placeId=5#frag").unwrap_err();
        assert_eq!(error.message, "Roblox launch URI contains an unsupported fragment");
    }

    #[test]
    fn launch_json_contract() {
        let request = parse_launch_json(
            r#"{"placeId":42,"userId":7,"gameInstanceId":"abc","unknownField":[1,2]}"#,
        )
        .unwrap();
        assert_eq!(request.place_id, 42);
        assert_eq!(request.user_id, 7);
        // Canonical JSON keeps unknown fields, sorted by key.
        assert!(request.canonical_json.contains("\"placeId\":42"));
        assert!(request.canonical_json.contains("\"unknownField\""));
        let error = parse_launch_json(r#"{"placeId":0}"#).unwrap_err();
        assert_eq!(error.message, "experience launch requires a positive placeId");
        let error = parse_launch_json(r#"{"placeId":1.5}"#).unwrap_err();
        assert_eq!(error.message, "experience launch field is not an integer: placeId");
        let error = parse_launch_json(r#"{"placeId":18446744073709551615}"#).unwrap_err();
        assert_eq!(error.message, "experience launch integer is out of range: placeId");
        let error = parse_launch_json("not json").unwrap_err();
        assert_eq!(error.message, "experience launch payload is not a JSON object");
        let error = parse_launch_json(r#"{"placeId":5,"userId":-2}"#).unwrap_err();
        assert_eq!(error.message, "experience launch identifiers cannot be negative");
    }

    #[test]
    fn webview_launch_game() {
        let command = r#"{"functionName":"launchGame","params":{"request":{"requestType":"RequestGameJob","placeId":99,"gameInstanceId":"srv1"}}}"#;
        let request =
            parse_webview_launch_game(command, None, std::ptr::null_mut()).unwrap();
        assert_eq!(request.place_id, 99);
        assert_eq!(request.game_instance_id, "srv1");

        let error = parse_webview_launch_game(
            r#"{"functionName":"other"}"#,
            None,
            std::ptr::null_mut(),
        )
        .unwrap_err();
        assert_eq!(error.code, STATUS_UNSUPPORTED);
        assert_eq!(error.message, "WebView command is not launchGame");

        let error = parse_webview_launch_game(
            r#"{"functionName":"launchGame","params":{"request":{"placeId":99}}}"#,
            None,
            std::ptr::null_mut(),
        )
        .unwrap_err();
        assert_eq!(error.message, "Roblox launchGame request type is missing");
    }

    unsafe extern "C" fn fake_resolve(
        user_id: i64,
        _ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        assert_eq!(user_id, 777);
        out_string(
            &json!({
                "code": 0,
                "error": "",
                "place_id": 555,
                "game_instance_id": "job-1",
            })
            .to_string(),
        )
    }

    #[test]
    fn follow_user_resolution() {
        let request = parse_launch_uri(
            "roblox://experiences/start?userId=777&request=RequestFollowUser",
            Some(fake_resolve),
            std::ptr::null_mut(),
        )
        .unwrap();
        assert_eq!(request.place_id, 555);
        assert_eq!(request.game_instance_id, "job-1");
        assert_eq!(request.user_id, 0);
    }
}
