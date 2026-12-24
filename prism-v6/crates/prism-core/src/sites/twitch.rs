use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayResolution, PrismError,
    PrismResult, RoomSnapshot,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::{json, Value};

use crate::crypto::{md5_hex, percent_encode_component};
use crate::hls::parse_hls_master_variants;
use crate::{DomainClassifier, LiveSite};

pub const TWITCH_CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
pub const TWITCH_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/137.0.0.0 Safari/537.36";
pub const TWITCH_DANMAKU_URL: &str = "wss://irc-ws.chat.twitch.tv:443";
const ACCESS_TOKEN_HASH: &str = "ed230aa1e33e07eebb8928504583da78a5173989fadfb1ac94be06a04f3cdbe9";
const SEARCH_HASH: &str = "7f3580f6ac6cd8aa1424cff7c974a07143827d6fa36bba1b54318fe7f0b68dc5";
const PLAY_SESSION_ID: &str = "bdd22331a986c7f1073628f2fc5b19da";

const USER_QUERY: &str = "query($login: String!) { user(login: $login) { id login displayName description profileImageURL(width: 300) stream { id title type viewersCount createdAt previewImageURL(width: 640, height: 360) restriction { type } game { id name displayName slug } } lastBroadcast { title game { name displayName } } } }";
const STREAMS_QUERY: &str = "query($first: Int!, $after: Cursor, $languages: [Language!]) { streams(first: $first, after: $after, options: {broadcasterLanguages: $languages}) { edges { cursor node { id title type viewersCount createdAt previewImageURL(width: 440, height: 248) restriction { type } broadcaster { id login displayName profileImageURL(width: 70) } game { id name displayName slug } } } pageInfo { hasNextPage } } }";

fn generate_device_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    md5_hex(format!("prism-twitch-device-{nanos}").as_bytes())
}

fn random_usher_nonce() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    (nanos % 10_000_000) as u32
}

fn gql_headers(device_id: &str, cookie: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("user-agent".to_string(), TWITCH_USER_AGENT.to_string());
    headers.insert("client-id".to_string(), TWITCH_CLIENT_ID.to_string());
    headers.insert(
        "accept".to_string(),
        "application/vnd.twitchtv.v5+json".to_string(),
    );
    headers.insert("device-id".to_string(), device_id.to_string());
    headers.insert("origin".to_string(), "https://www.twitch.tv".to_string());
    headers.insert("referer".to_string(), "https://www.twitch.tv/".to_string());
    headers.insert(
        "content-type".to_string(),
        "text/plain;charset=UTF-8".to_string(),
    );
    headers.insert(
        "accept-language".to_string(),
        "zh-CN,zh;q=0.9,en;q=0.8".to_string(),
    );
    if !cookie.trim().is_empty() {
        headers.insert("cookie".to_string(), cookie.trim().to_string());
        if let Some(tok) = extract_cookie_field(cookie, "auth-token") {
            headers.insert("authorization".to_string(), format!("OAuth {tok}"));
        }
    }
    headers
}

fn extract_cookie_field(cookie: &str, name: &str) -> Option<String> {
    for part in cookie.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case(name) {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn media_headers(login: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("user-agent".to_string(), TWITCH_USER_AGENT.to_string());
    headers.insert("origin".to_string(), "https://www.twitch.tv".to_string());
    headers.insert(
        "referer".to_string(),
        format!("https://www.twitch.tv/{login}"),
    );
    headers
}

fn parse_user_gql_room(body: &str, login: &str) -> PrismResult<RoomSnapshot> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "twitch".to_string(),
        message: format!("user gql: invalid json: {e}"),
    })?;
    let user = root
        .get("data")
        .and_then(|d| d.get("user"))
        .filter(|u| !u.is_null())
        .ok_or_else(|| PrismError::Parse {
            platform: "twitch".to_string(),
            message: format!("channel `{login}` not found"),
        })?;
    let stream = user.get("stream").filter(|s| !s.is_null());
    let is_live = stream
        .and_then(|s| s.get("type"))
        .and_then(Value::as_str)
        .map(|t| t.eq_ignore_ascii_case("live"))
        .unwrap_or(false);
    let creator_name = user
        .get("displayName")
        .and_then(Value::as_str)
        .unwrap_or(login)
        .to_string();
    let title = stream
        .and_then(|s| s.get("title"))
        .or_else(|| user.get("lastBroadcast").and_then(|b| b.get("title")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let game_name = stream
        .and_then(|s| s.get("game"))
        .and_then(|g| g.get("displayName").or_else(|| g.get("name")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let cover_url = stream
        .and_then(|s| s.get("previewImageURL"))
        .or_else(|| user.get("profileImageURL"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let domain = DomainClassifier::classify(game_name, std::slice::from_ref(&title));
    Ok(RoomSnapshot {
        platform_id: "twitch".to_string(),
        room_id: login.to_string(),
        title,
        creator_name,
        cover_url,
        is_live,
        domain,
        aspect: AspectProfile::Landscape16x9,
        language: None,
        content_rating: ContentRating::General,
        tags: if game_name.is_empty() {
            vec![]
        } else {
            vec![game_name.to_string()]
        },
        metadata: BTreeMap::new(),
    })
}

/// Async live adapter for Twitch (GraphQL + Usher HLS master).
pub struct TwitchAdapter {
    client: Arc<StealthTlsClient>,
    gql_url: String,
    usher_base: String,
    device_id: String,
}

impl TwitchAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_urls(
            client,
            "https://gql.twitch.tv/gql",
            "https://usher.ttvnw.net",
        )
    }

    pub fn with_base_urls(
        client: Arc<StealthTlsClient>,
        gql_url: impl Into<String>,
        usher_base: impl Into<String>,
    ) -> Self {
        Self {
            client,
            gql_url: gql_url.into(),
            usher_base: usher_base.into().trim_end_matches('/').to_string(),
            device_id: generate_device_id(),
        }
    }

    async fn post_gql(&self, payload: &Value, cookie: &str) -> PrismResult<String> {
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &self.gql_url,
                &gql_headers(&self.device_id, cookie),
                Some(Bytes::from(payload.to_string())),
                "twitch",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "twitch".to_string(),
            message: format!("gql: invalid UTF-8: {e}"),
        })
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let login = TwitchSite.parse_room_id(room_id)?;
        let payload = json!({
            "query": USER_QUERY,
            "variables": { "login": login }
        });
        let text = self.post_gql(&payload, cookie.unwrap_or("")).await?;
        parse_user_gql_room(&text, &login)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let login = TwitchSite.parse_room_id(room_id)?;
        let payload = json!({
            "operationName": "PlaybackAccessToken",
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": ACCESS_TOKEN_HASH
                }
            },
            "variables": {
                "isLive": true,
                "login": login,
                "isVod": false,
                "vodID": "",
                "playerType": "site",
                "isClip": false,
                "clipID": "",
                "platform": "site"
            }
        });
        let token_text = self.post_gql(&payload, cookie.unwrap_or("")).await?;
        let token_root: Value =
            serde_json::from_str(&token_text).map_err(|e| PrismError::Parse {
                platform: "twitch".to_string(),
                message: format!("PlaybackAccessToken: invalid json: {e}"),
            })?;
        let tok_obj = token_root
            .get("data")
            .and_then(|d| d.get("streamPlaybackAccessToken"))
            .filter(|v| !v.is_null())
            .ok_or_else(|| {
                let err_msg = token_root
                    .get("errors")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|e| e.get("message").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default();
                let detail = if err_msg.is_empty() {
                    format!("no access token for `{login}`")
                } else {
                    format!("no access token for `{login}` ({err_msg})")
                };
                PrismError::Parse {
                    platform: "twitch".to_string(),
                    message: detail,
                }
            })?;
        let value = tok_obj
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| PrismError::Parse {
                platform: "twitch".to_string(),
                message: "PlaybackAccessToken: missing value".to_string(),
            })?;
        let sig = tok_obj
            .get("signature")
            .and_then(Value::as_str)
            .ok_or_else(|| PrismError::Parse {
                platform: "twitch".to_string(),
                message: "PlaybackAccessToken: missing signature".to_string(),
            })?;

        let usher_url = format!(
            "{}/api/channel/hls/{login}.m3u8?acmb=e30%3D&allow_source=true&cdm=wv&fast_bread=true&p={}&platform=web&play_session_id={PLAY_SESSION_ID}&player_backend=mediaplayer&player_version=1.28.0-rc.1&playlist_include_framerate=true&reassignments_supported=true&sig={}&supported_codecs=av1,h265,h264&token={}&transcode_mode=cbr_v1",
            self.usher_base,
            random_usher_nonce(),
            percent_encode_component(sig),
            percent_encode_component(value),
        );
        let mut req_headers = HashMap::new();
        req_headers.insert("user-agent".to_string(), TWITCH_USER_AGENT.to_string());
        req_headers.insert(
            "accept".to_string(),
            "application/vnd.twitchtv.v5+json".to_string(),
        );
        req_headers.insert("client-id".to_string(), TWITCH_CLIENT_ID.to_string());
        req_headers.insert("device-id".to_string(), self.device_id.clone());
        req_headers.insert("origin".to_string(), "https://www.twitch.tv".to_string());
        req_headers.insert(
            "referer".to_string(),
            format!("https://www.twitch.tv/{login}"),
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &usher_url,
                &req_headers,
                None,
                "twitch",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        if resp.status >= 400 {
            return Err(PrismError::Parse {
                platform: "twitch".to_string(),
                message: format!("usher returned HTTP {}", resp.status),
            });
        }
        let playlist = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "twitch".to_string(),
            message: format!("usher: invalid UTF-8: {e}"),
        })?;
        let m_headers = media_headers(&login);
        let variants = parse_hls_master_variants(&playlist, &usher_url, &m_headers)?;
        let qualities: Vec<_> = variants.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| variants.iter().find(|(q, _)| q.id == qid))
            .or_else(|| variants.first());
        let (applied_id, lines) = match selected {
            Some((q, l)) => (q.id.clone(), vec![l.clone()]),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "twitch".to_string(),
            room_id: login,
            applied_quality_id: applied_id,
            qualities,
            lines,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let login = TwitchSite.parse_room_id(room_id)?;
        let ck = cookie.unwrap_or("");
        let token = extract_cookie_field(ck, "auth-token").unwrap_or_default();
        let nick = extract_cookie_field(ck, "login").unwrap_or_default();
        let mut headers = media_headers(&login);
        if !nick.is_empty() {
            headers.insert("x-twitch-login".to_string(), nick);
        }
        Ok(DanmakuEndpoint {
            platform_id: "twitch".to_string(),
            room_id: login,
            urls: vec![TWITCH_DANMAKU_URL.to_string()],
            token,
            uid: 0,
            buvid: String::new(),
            headers,
        })
    }

    pub async fn fetch_popular(&self, page_size: u32) -> PrismResult<LiveRoomPage> {
        let first = page_size.clamp(1, 30);
        let payload = json!({
            "query": STREAMS_QUERY,
            "variables": { "first": first }
        });
        let text = self.post_gql(&payload, "").await?;
        let root: Value = serde_json::from_str(&text).map_err(|e| PrismError::Parse {
            platform: "twitch".to_string(),
            message: format!("streams gql: invalid json: {e}"),
        })?;
        let streams = root
            .get("data")
            .and_then(|d| d.get("streams"))
            .ok_or_else(|| PrismError::Parse {
                platform: "twitch".to_string(),
                message: "streams gql: missing data.streams".to_string(),
            })?;
        let has_more = streams
            .get("pageInfo")
            .and_then(|p| p.get("hasNextPage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut rooms = Vec::new();
        if let Some(edges) = streams.get("edges").and_then(Value::as_array) {
            for edge in edges {
                let Some(node) = edge.get("node") else {
                    continue;
                };
                let Some(broadcaster) = node.get("broadcaster") else {
                    continue;
                };
                let Some(login) = broadcaster.get("login").and_then(Value::as_str) else {
                    continue;
                };
                let creator_name = broadcaster
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or(login)
                    .to_string();
                let title = node
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let game = node
                    .get("game")
                    .and_then(|g| g.get("displayName").or_else(|| g.get("name")))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cover_url = node
                    .get("previewImageURL")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                rooms.push(RoomSnapshot {
                    platform_id: "twitch".to_string(),
                    room_id: login.to_ascii_lowercase(),
                    title: title.clone(),
                    creator_name,
                    cover_url,
                    is_live: true,
                    domain: DomainClassifier::classify(game, std::slice::from_ref(&title)),
                    aspect: AspectProfile::Landscape16x9,
                    language: None,
                    content_rating: ContentRating::General,
                    tags: if game.is_empty() {
                        vec![]
                    } else {
                        vec![game.to_string()]
                    },
                    metadata: BTreeMap::new(),
                });
            }
        }
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str, _page: u32) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let payload = json!({
            "operationName": "SearchResultsPage_SearchResults",
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": SEARCH_HASH
                }
            },
            "variables": {
                "platform": "web",
                "query": trimmed,
                "options": {
                    "targets": Value::Null,
                    "shouldSkipDiscoveryControl": false
                },
                "requestID": "808c9f2e-f52e-431c-8dc7-d2e3c1831d77",
                "includeIsDJ": true
            }
        });
        let text = self.post_gql(&payload, "").await?;
        parse_search_gql_json(&text)
    }
}

/// Parses Twitch `SearchResultsPage_SearchResults` GQL payload.
pub fn parse_search_gql_json(body: &str) -> PrismResult<LiveRoomPage> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "twitch".to_string(),
        message: format!("search gql: invalid json: {e}"),
    })?;
    let channels = root
        .get("data")
        .and_then(|d| d.get("searchFor"))
        .and_then(|s| s.get("channels"));
    let Some(channels) = channels else {
        if let Some(err_msg) = root
            .get("errors")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| e.get("message").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|s| !s.is_empty())
        {
            if err_msg.to_ascii_lowercase().contains("integrity") {
                return Err(PrismError::SecurityPolicy(format!(
                    "twitch search: {err_msg}"
                )));
            }
            return Err(PrismError::Parse {
                platform: "twitch".to_string(),
                message: format!("search gql: {err_msg}"),
            });
        }
        return Ok(LiveRoomPage {
            rooms: vec![],
            has_more: false,
        });
    };
    let mut rooms = Vec::new();
    if let Some(edges) = channels.get("edges").and_then(Value::as_array) {
        for edge in edges {
            let Some(item) = edge.get("item") else {
                continue;
            };
            let Some(login) = item.get("login").and_then(Value::as_str) else {
                continue;
            };
            let stream = item.get("stream").filter(|s| !s.is_null());
            let is_live = stream.is_some();
            let creator_name = item
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or(login)
                .to_string();
            let title = item
                .get("broadcastSettings")
                .and_then(|b| b.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let game = stream
                .and_then(|s| s.get("game"))
                .and_then(|g| g.get("displayName").or_else(|| g.get("name")))
                .and_then(Value::as_str)
                .unwrap_or("");
            let cover_url = stream
                .and_then(|s| s.get("previewImageURL"))
                .or_else(|| item.get("profileImageURL"))
                .and_then(Value::as_str)
                .map(ToString::to_string);
            rooms.push(RoomSnapshot {
                platform_id: "twitch".to_string(),
                room_id: login.to_ascii_lowercase(),
                title: title.clone(),
                creator_name,
                cover_url,
                is_live,
                domain: DomainClassifier::classify(game, &[title]),
                aspect: AspectProfile::Landscape16x9,
                language: None,
                content_rating: ContentRating::General,
                tags: if game.is_empty() {
                    vec![]
                } else {
                    vec![game.to_string()]
                },
                metadata: BTreeMap::new(),
            });
        }
    }
    let has_more = channels
        .get("cursor")
        .and_then(Value::as_str)
        .is_some_and(|c| !c.is_empty())
        && !rooms.is_empty();
    Ok(LiveRoomPage { rooms, has_more })
}

pub struct TwitchSite;

impl TwitchSite {
    /// Normalizes a Twitch Helix/GQL stream JSON payload, mapping maturity/private-mode labels
    /// cleanly onto `ContentRating` so user opt-in and TV-safe lock policies apply uniformly.
    pub fn parse_room_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "twitch".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let stream = root
            .get("data")
            .and_then(|d| d.get(0))
            .or_else(|| root.get("stream"))
            .unwrap_or(&root);

        let room_id = stream
            .get("user_login")
            .or_else(|| stream.get("login"))
            .and_then(Value::as_str)
            .ok_or_else(|| PrismError::Parse {
                platform: "twitch".to_string(),
                message: "missing `user_login`/`login`".to_string(),
            })?
            .to_ascii_lowercase();

        let creator_name = stream
            .get("user_name")
            .or_else(|| stream.get("displayName"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();

        let title = stream
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let is_live = stream
            .get("type")
            .and_then(Value::as_str)
            .map(|t| t.eq_ignore_ascii_case("live"))
            .or_else(|| stream.get("isLive").and_then(Value::as_bool))
            .unwrap_or(false);

        let category = stream
            .get("game_name")
            .or_else(|| stream.get("game").and_then(|g| g.get("name")))
            .and_then(Value::as_str)
            .unwrap_or("");

        let mut tags: Vec<String> = stream
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !title.is_empty() {
            tags.push(title.clone());
        }

        let domain = DomainClassifier::classify(category, &tags);

        // Map Twitch content classification labels & is_mature onto ContentRating
        let labels: Vec<String> = stream
            .get("content_classification_labels")
            .or_else(|| stream.get("contentClassificationLabels"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().or_else(|| v.get("id").and_then(Value::as_str)))
                    .map(|s| s.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();

        let is_mature = stream
            .get("is_mature")
            .or_else(|| stream.get("isMature"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let content_rating = if labels
            .iter()
            .any(|l| l.contains("sexual") || l.contains("explicit") || l.contains("nsfw"))
        {
            ContentRating::Nsfw
        } else if is_mature || !labels.is_empty() {
            ContentRating::Mature
        } else {
            ContentRating::General
        };

        let language = stream
            .get("language")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase());

        Ok(RoomSnapshot {
            platform_id: "twitch".to_string(),
            room_id,
            title,
            creator_name,
            cover_url: stream
                .get("thumbnail_url")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            is_live,
            domain,
            aspect: AspectProfile::Landscape16x9,
            language,
            content_rating,
            tags: if category.is_empty() {
                vec![]
            } else {
                vec![category.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for TwitchSite {
    fn platform_id(&self) -> &'static str {
        "twitch"
    }

    fn display_name(&self) -> &'static str {
        "Twitch"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "twitch.tv" && !host.ends_with(".twitch.tv") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        let lower = seg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "directory" | "downloads" | "jobs" | "settings" | "videos" | "p" | "search"
        ) {
            return None;
        }
        if lower.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            Some(lower)
        } else {
            None
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim().trim_start_matches('@').to_ascii_lowercase();
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Ok(trimmed);
        }
        Err(PrismError::Parse {
            platform: "twitch".to_string(),
            message: format!("invalid twitch channel login: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_twitch_music_and_nsfw_classification() {
        let fixture = r#"{
            "data": [{
                "user_login": "tokyo_dj_live",
                "user_name": "TokyoDJ",
                "title": "Late Night Vinyl Set in Shibuya",
                "type": "live",
                "game_name": "Music",
                "language": "en",
                "is_mature": true,
                "content_classification_labels": ["SexualThemes"],
                "tags": ["Vinyl", "DJ"]
            }]
        }"#;
        let snap = TwitchSite::parse_room_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.room_id, "tokyo_dj_live");
        assert_eq!(snap.domain, ContentDomain::MusicPerformance);
        assert_eq!(snap.content_rating, ContentRating::Nsfw);
    }
}
